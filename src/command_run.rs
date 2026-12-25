//! Runs a typed command: in the user's terminal, which stays open afterwards, or without one,
//! reporting only a failure.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::ipc::{log, now_us};
use crate::notify;
use crate::providers::programs::table::COMMAND_UNIT;

/// Takes the command from the environment into the user's shell, so that no process list
/// shows it: these shells have no `eval` for it.
const BY_ARGUMENT: &[&str] = &["nu", "elvish", "xonsh"];
const VARIABLE: &str = "SEXTANT_COMMAND";
const FILE_NAME: &str = "cosmic-ext-sextant-command-";

/// Run the command from the environment after taking it out, so that nothing the command
/// starts carries it.
macro_rules! eval_sh {
    () => {
        r#"__sextant=$SEXTANT_COMMAND; unset SEXTANT_COMMAND; eval "$__sextant""#
    };
}
macro_rules! eval_fish {
    () => {
        "set -l __sextant $SEXTANT_COMMAND; set -e SEXTANT_COMMAND; eval $__sextant"
    };
}

/// Keeps the terminal open after the command, whose exit code it shows. Arguments: the
/// user's shell, then the file that holds the command, which is removed.
const HOLD: &str = concat!(
    r#"trap : INT
unset SEXTANT_COMMAND
__sextant=$(cat "$2")
rm -f "$2"
case ${1##*/} in
nu | elvish | xonsh) "$1" -ic "$__sextant" ;;
fish) SEXTANT_COMMAND=$__sextant "$1" -ic '"#,
    eval_fish!(),
    r#"' ;;
*) SEXTANT_COMMAND=$__sextant "$1" -ic '"#,
    eval_sh!(),
    r#"' ;;
esac
status=$?
[ "$status" -eq 0 ] || printf '\nExit %s' "$status"
printf '\nPress Enter to close '
read -r _"#
);
/// How long a terminal has to take up its command before it counts as not opened.
const TERMINAL_WAIT: Duration = Duration::from_secs(10);

/// The words that start the terminal, without the command: the one set in COSMIC, then
/// `xdg-terminal-exec`, then `$TERMINAL`, then `cosmic-term`.
pub fn terminal(set: Option<&str>, xdg: bool, variable: Option<&str>) -> Vec<String> {
    let words = |s: Option<&str>| {
        s.and_then(shlex::split)
            .filter(|w: &Vec<String>| !w.is_empty())
    };
    words(set)
        .or_else(|| xdg.then(|| vec!["xdg-terminal-exec".to_string()]))
        .or_else(|| words(variable))
        .unwrap_or_else(|| vec!["cosmic-term".to_string()])
}

/// The whole command line that runs, in the terminal `term`, the command held in `file`.
pub fn in_terminal(mut term: Vec<String>, shell: &str, file: &str) -> Vec<String> {
    let program = term
        .first()
        .and_then(|p| Path::new(p).file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // How each takes the program to run.
    let lead: &[&str] = match program.as_str() {
        "xdg-terminal-exec" => &[],
        "gnome-terminal" | "ptyxis" | "kgx" => &["--"],
        "wezterm" => &["start", "--"],
        _ => &["-e"],
    };
    term.extend(lead.iter().map(|s| s.to_string()));
    term.extend(["sh", "-c", HOLD, "sh", shell, file].map(str::to_string));
    term
}

pub fn shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".to_string())
}

/// The terminal chosen in COSMIC's shortcuts, when the user set one.
fn cosmic_terminal(config_home: &Path) -> Option<String> {
    let text = std::fs::read_to_string(
        config_home.join("cosmic/com.system76.CosmicSettings.Shortcuts/v1/system_actions"),
    )
    .ok()?;
    crate::superkey::parse(&text)?
        .into_iter()
        .find(|(name, _)| name == "Terminal")
        .map(|(_, command)| command)
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

/// Writes `command` to a new file in `dir`, readable by this user only.
fn hand_over(dir: &Path, command: &str) -> std::io::Result<PathBuf> {
    let file = dir.join(format!("{FILE_NAME}{}", now_us()));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&file)?
        .write_all(command.as_bytes())?;
    Ok(file)
}

/// Reports a terminal that has not taken `file` within `limit`, and removes it.
fn watch(file: PathBuf, limit: Duration, report: fn(&str, &str)) {
    let started = Instant::now();
    while file.exists() {
        if started.elapsed() >= limit {
            let _ = std::fs::remove_file(&file);
            log("the terminal did not run the command");
            report("Could not open a terminal", "");
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, PathBuf::from)
}

/// Opens the terminal and runs `command` in it, in its own systemd unit.
pub async fn open(command: String) {
    let term = terminal(
        cosmic_terminal(&crate::superkey::config_home()).as_deref(),
        on_path("xdg-terminal-exec"),
        std::env::var("TERMINAL").ok().as_deref(),
    );
    let file = match hand_over(&runtime_dir(), &command) {
        Ok(file) => file,
        Err(e) => {
            log(&format!("cannot hand a command to a terminal: {e}"));
            notify::say("Could not open a terminal", "");
            return;
        }
    };
    let argv = in_terminal(term, &shell(), &file.to_string_lossy());
    let Ok(exec) = shlex::try_join(argv.iter().map(String::as_str)) else {
        log("cannot run a command holding a NUL byte");
        return;
    };
    let env: [(&str, &str); 0] = [];
    cosmic::desktop::spawn_desktop_exec(exec, env, Some(COMMAND_UNIT), false).await;
    if let Err(e) = std::thread::Builder::new()
        .name("terminal".into())
        .spawn(move || watch(file, TERMINAL_WAIT, notify::say))
    {
        log(&format!("cannot watch the terminal: {e}"));
    }
}

/// Removes command files a service that stopped left behind.
pub fn sweep(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(FILE_NAME)
            && let Err(e) = std::fs::remove_file(entry.path())
        {
            log(&format!("cannot remove a left-over command: {e}"));
        }
    }
}

/// What a failed command's notification says about how it ended.
pub fn ending(code: Option<i32>, signal: Option<i32>) -> Option<String> {
    match (code, signal) {
        (Some(0), _) => None,
        (Some(code), _) => Some(format!("exit {code}")),
        (None, Some(signal)) => Some(format!("signal {signal}")),
        (None, None) => Some("no exit code".to_string()),
    }
}

fn by_argument(shell: &str) -> bool {
    BY_ARGUMENT.contains(&shell.rsplit('/').next().unwrap_or(shell))
}

/// The command line that runs a quiet command, which reads it from the environment; in the
/// scope `unit` of its own when there is one.
fn quiet_argv(shell: &str, command: &str, unit: Option<&str>) -> Vec<String> {
    let mut argv: Vec<String> = Vec::new();
    if let Some(unit) = unit {
        argv.extend(
            [
                "systemd-run",
                "--user",
                "--scope",
                "--quiet",
                "--collect",
                // The command's `$` belongs to the shell.
                "--expand-environment=no",
                // Without one, systemd logs the command line as the unit's description.
                "--description=Sextant command",
            ]
            .map(str::to_string),
        );
        argv.push(format!("--unit={unit}"));
        argv.push("--".to_string());
    }
    let name = shell.rsplit('/').next().unwrap_or(shell);
    let script = if by_argument(shell) {
        command
    } else if name == "fish" {
        eval_fish!()
    } else {
        eval_sh!()
    }
    .to_string();
    argv.extend([shell.to_string(), "-ic".to_string(), script]);
    argv
}

/// A name for a command's own scope, when the user's systemd can be reached: the command
/// then outlives Sextant's service and can be stopped on its own.
fn own_scope() -> Option<String> {
    runtime_dir()
        .join("systemd/private")
        .exists()
        .then(|| format!("app-{COMMAND_UNIT}-{}.scope", now_us()))
}

/// Runs `command` through the user's shell with no terminal, on a thread of its own.
/// `shown` is what a notification may call it.
pub fn quiet(
    shell: String,
    command: String,
    shown: String,
    unit: Option<String>,
    report: fn(&str, &str),
) {
    let run = move || {
        let argv = quiet_argv(&shell, &command, unit.as_deref());
        let mut run = Command::new(&argv[0]);
        run.args(&argv[1..]);
        if by_argument(&shell) {
            run.env_remove(VARIABLE);
        } else {
            run.env(VARIABLE, &command);
        }
        let status = run
            .current_dir(std::env::var_os("HOME").unwrap_or_else(|| "/".into()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .status();
        let failed = match status {
            Ok(s) => ending(s.code(), s.signal()),
            Err(e) => Some(e.to_string()),
        };
        if let Some(how) = failed {
            report(&format!("Command failed, {how}"), &shown);
        }
    };
    if let Err(e) = std::thread::Builder::new()
        .name("command".into())
        .spawn(run)
    {
        log(&format!("cannot run a command: {e}"));
    }
}

pub fn run_quiet(command: String, private: bool) {
    let shown = if private {
        String::new()
    } else {
        command.clone()
    };
    quiet(shell(), command, shown, own_scope(), notify::say);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(w: &[&str]) -> Vec<String> {
        w.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_terminal_set_in_cosmic_comes_first() {
        let set = Some("/snap/bin/ghostty --gtk-single-instance=true");
        assert_eq!(
            terminal(set, true, Some("foot")),
            words(&["/snap/bin/ghostty", "--gtk-single-instance=true"])
        );
        assert_eq!(
            terminal(None, true, Some("foot")),
            words(&["xdg-terminal-exec"])
        );
        assert_eq!(
            terminal(None, false, Some("foot -W 80x24")),
            words(&["foot", "-W", "80x24"])
        );
        assert_eq!(terminal(Some(""), false, Some("")), words(&["cosmic-term"]));
    }

    #[test]
    fn each_terminal_is_given_the_command_its_own_way() {
        let lead = |term: &str| {
            let argv = in_terminal(words(&[term]), "/bin/zsh", "/run/cmd");
            let sh = argv.iter().position(|a| a == "sh").unwrap();
            assert_eq!(argv[sh + 1], "-c");
            assert_eq!(
                &argv[sh + 3..],
                words(&["sh", "/bin/zsh", "/run/cmd"]).as_slice()
            );
            argv[1..sh].to_vec()
        };
        assert_eq!(lead("cosmic-term"), words(&["-e"]));
        assert_eq!(lead("/usr/bin/gnome-terminal"), words(&["--"]));
        assert_eq!(lead("wezterm"), words(&["start", "--"]));
        assert!(lead("xdg-terminal-exec").is_empty());
    }

    /// The wrapper itself: the command runs, its exit code shows, and Enter is waited for.
    #[test]
    fn the_terminal_stays_until_enter_and_shows_a_failure() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        // A command that starts with `%`, which the launcher would drop as an argument.
        let file = hand_over(dir.path(), "%nothing 2>/dev/null; echo out; exit 3").unwrap();
        let argv = in_terminal(
            words(&["xdg-terminal-exec"]),
            "/bin/sh",
            file.to_str().unwrap(),
        );
        assert!(argv.iter().skip(1).all(|a| !a.contains("echo out")));
        let mut child = Command::new(&argv[1])
            .args(&argv[2..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(400));
        assert!(child.try_wait().unwrap().is_none(), "it closed by itself");
        child.stdin.take().unwrap().write_all(b"\n").unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "out\n\nExit 3\nPress Enter to close "
        );
        assert!(!file.exists(), "the command's file stayed");
    }

    #[test]
    fn the_command_waits_in_a_private_file_and_a_terminal_that_never_takes_it_is_reported() {
        use std::os::unix::fs::PermissionsExt;
        static REPORTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
        fn report(a: &str, _: &str) {
            REPORTS.lock().unwrap().push(a.into());
        }
        let dir = tempfile::tempdir().unwrap();
        let file = hand_over(dir.path(), "secret").unwrap();
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        watch(file.clone(), Duration::from_millis(200), report);
        assert!(!file.exists());
        assert_eq!(*REPORTS.lock().unwrap(), ["Could not open a terminal"]);
        // Taken up: nothing to say.
        watch(file, Duration::from_millis(200), report);
        assert_eq!(REPORTS.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_quiet_command_runs_in_its_own_scope_and_is_not_on_the_command_line() {
        assert_eq!(
            quiet_argv("/bin/zsh", "firefox", Some("app-sextant-command-7.scope")),
            words(&[
                "systemd-run",
                "--user",
                "--scope",
                "--quiet",
                "--collect",
                "--expand-environment=no",
                // Without one, systemd logs the command line as the unit's description.
                "--description=Sextant command",
                "--unit=app-sextant-command-7.scope",
                "--",
                "/bin/zsh",
                "-ic",
                "__sextant=$SEXTANT_COMMAND; unset SEXTANT_COMMAND; eval \"$__sextant\"",
            ])
        );
        assert_eq!(
            quiet_argv("/usr/bin/nu", "ls", None),
            words(&["/usr/bin/nu", "-ic", "ls"])
        );
    }

    #[test]
    fn a_quiet_run_reports_only_a_failure_with_its_code() {
        static REPORTS: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());
        fn report(a: &str, b: &str) {
            REPORTS.lock().unwrap().push((a.into(), b.into()));
        }
        quiet("/bin/sh".into(), "true".into(), "true".into(), None, report);
        quiet(
            "/bin/sh".into(),
            "exit 7".into(),
            "exit 7".into(),
            None,
            report,
        );
        for _ in 0..200 {
            if !REPORTS.lock().unwrap().is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(
            *REPORTS.lock().unwrap(),
            [("Command failed, exit 7".to_string(), "exit 7".to_string())]
        );
    }

    #[test]
    fn the_command_s_children_do_not_carry_it_in_their_environment() {
        let command =
            "echo here:${SEXTANT_COMMAND-none}; sh -c 'echo child:${SEXTANT_COMMAND-none}'";
        let seen = "here:none\nchild:none\n";
        for shell in ["/bin/sh", "/bin/bash", "/usr/bin/zsh"] {
            if !Path::new(shell).exists() {
                continue;
            }
            let argv = quiet_argv(shell, command, None);
            let out = Command::new(&argv[0])
                .args(&argv[1..])
                .env_clear()
                .env("HOME", "/nonexistent")
                .env(VARIABLE, command)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout), seen, "{shell}");
            // The same in the terminal.
            let dir = tempfile::tempdir().unwrap();
            let file = hand_over(dir.path(), command).unwrap();
            let argv = in_terminal(words(&["xdg-terminal-exec"]), shell, file.to_str().unwrap());
            let out = Command::new(&argv[1])
                .args(&argv[2..])
                .env_clear()
                .env("HOME", "/nonexistent")
                .env("PATH", "/usr/bin:/bin")
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .unwrap();
            let out = String::from_utf8_lossy(&out.stdout).into_owned();
            assert!(out.starts_with(seen), "{shell}: {out}");
        }
    }

    #[test]
    fn a_command_file_left_behind_is_removed_at_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let left = hand_over(dir.path(), "secret").unwrap();
        let socket = dir.path().join("cosmic-ext-sextant.sock");
        std::fs::write(&socket, "").unwrap();
        sweep(dir.path());
        assert!(!left.exists());
        assert!(socket.exists());
    }
}
