//! Runs a typed command: in the user's terminal, which stays open afterwards, or without one,
//! reporting only a failure.

use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Command, Stdio};

use crate::ipc::log;
use crate::notify;

/// Keeps the terminal open after the command, whose exit code it shows. Arguments: the
/// user's shell, then the command.
const HOLD: &str = r#"trap : INT
"$1" -ic "$2"
status=$?
[ "$status" -eq 0 ] || printf '\nExit %s' "$status"
printf '\nPress Enter to close '
read -r _"#;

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

/// The whole command line that runs `command` in the terminal `term`.
pub fn in_terminal(mut term: Vec<String>, shell: &str, command: &str) -> Vec<String> {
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
    term.extend(["sh", "-c", HOLD, "sh", shell, command].map(str::to_string));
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

/// Opens the terminal and runs `command` in it, in its own systemd unit.
pub async fn open(command: String) {
    let term = terminal(
        cosmic_terminal(&crate::superkey::config_home()).as_deref(),
        on_path("xdg-terminal-exec"),
        std::env::var("TERMINAL").ok().as_deref(),
    );
    let argv = in_terminal(term, &shell(), &command);
    let Ok(exec) = shlex::try_join(argv.iter().map(String::as_str)) else {
        log("cannot run a command holding a NUL byte");
        return;
    };
    let env: [(&str, &str); 0] = [];
    cosmic::desktop::spawn_desktop_exec(exec, env, Some("sextant-command"), false).await;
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

/// Runs `command` through the user's shell with no terminal, on a thread of its own.
/// `shown` is what a notification may call it.
pub fn quiet(shell: String, command: String, shown: String, report: fn(&str, &str)) {
    let run = move || {
        let status = Command::new(&shell)
            .args(["-ic", &command])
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
    quiet(shell(), command, shown, notify::say);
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
            let argv = in_terminal(words(&[term]), "/bin/zsh", "ls | wc");
            let sh = argv.iter().position(|a| a == "sh").unwrap();
            assert_eq!(argv[sh + 1], "-c");
            assert_eq!(
                &argv[sh + 3..],
                words(&["sh", "/bin/zsh", "ls | wc"]).as_slice()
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
        let argv = in_terminal(words(&["xdg-terminal-exec"]), "/bin/sh", "echo out; exit 3");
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
    }

    #[test]
    fn a_quiet_run_reports_only_a_failure_with_its_code() {
        static REPORTS: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());
        fn report(a: &str, b: &str) {
            REPORTS.lock().unwrap().push((a.into(), b.into()));
        }
        quiet("/bin/sh".into(), "true".into(), "true".into(), report);
        quiet("/bin/sh".into(), "exit 7".into(), "exit 7".into(), report);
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
}
