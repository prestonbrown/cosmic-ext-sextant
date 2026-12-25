//! Making the Super key open Sextant, and giving it back.
//!
//! COSMIC runs the `Launcher` system action on Super. The user's overrides of
//! system actions live in `cosmic/com.system76.CosmicSettings.Shortcuts/v1/
//! system_actions` under the config folder, a RON map like
//! `{ Terminal: "ghostty", Launcher: "cosmic-launcher" }`; COSMIC watches the
//! file, so a change applies at once. Only the `Launcher` entry is changed,
//! every other entry is kept as written, and a file that isn't such a map is
//! never touched.

use std::path::{Path, PathBuf};

const KEY: &str = "Launcher";
/// What Super runs when there is no override: COSMIC's own launcher.
const COSMIC_DEFAULT: &str = "cosmic-launcher";

/// The Launcher command Sextant writes. cosmic-comp runs it with `/bin/sh -c`;
/// once the package is removed Super falls back to what it ran before, so an
/// uninstall never leaves the key dead. `fi` sits on its own line so a previous
/// command ending in `&` or a `# comment` stays valid.
pub fn our_command(previous: Option<&str>) -> String {
    let fallback = previous.filter(|p| !p.is_empty()).unwrap_or(COSMIC_DEFAULT);
    format!(
        "if command -v cosmic-ext-sextant >/dev/null; then exec cosmic-ext-sextant toggle; else {fallback}\nfi"
    )
}

pub fn actions_file(config_home: &Path) -> PathBuf {
    config_home.join("cosmic/com.system76.CosmicSettings.Shortcuts/v1/system_actions")
}

pub fn config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from(".config"))
}

pub fn state_home() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(|| PathBuf::from(".local/state"))
}

/// Times the launcher offers to take Super on an empty query before it stops asking.
pub const OFFERS: u32 = 5;

/// Whether to offer Super on this open; counts the offer.
pub fn offer_due(config_home: &Path, state_home: &Path) -> bool {
    if state(config_home) != State::Theirs {
        return false;
    }
    let path = state_home.join("cosmic-ext-sextant/super-key-offers");
    let shown: u32 = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| t.trim().parse().ok())
        .unwrap_or(0);
    if shown >= OFFERS {
        return false;
    }
    let _ = write(&path, &(shown + 1).to_string());
    true
}

fn asked_file(state_home: &Path) -> PathBuf {
    state_home.join("cosmic-ext-sextant/super-key-asked")
}

/// Whether the one-time notification asking to take Super is still due: never
/// asked, and Super still opens something else.
pub fn ask_due(config_home: &Path, state_home: &Path) -> bool {
    state(config_home) == State::Theirs && !asked_file(state_home).exists()
}

const DEFAULT_ACTION: &str = "default";
const TAKE_ACTION: &str = "take-super";
const LATER_ACTION: &str = "later";
/// `NotificationClosed` reason for a card the user dismissed.
const CLOSED_BY_USER: u32 = 2;
/// The login session's notification daemon can start after the service.
const ASK_TRIES: u32 = 6;
const ASK_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

/// Service starts that may post the question before it is dropped for good.
pub const MAX_ASKS: u32 = 3;

fn asks_file(state_home: &Path) -> PathBuf {
    state_home.join("cosmic-ext-sextant/super-key-asks")
}

fn asks_so_far(state_home: &Path) -> u32 {
    std::fs::read_to_string(asks_file(state_home))
        .ok()
        .and_then(|t| t.trim().parse().ok())
        .unwrap_or(0)
}

/// Whether this service start should post the question.
fn may_ask(config_home: &Path, state_home: &Path) -> bool {
    ask_due(config_home, state_home) && asks_so_far(state_home) < MAX_ASKS
}

/// Asks by desktop notification whether Super should open Sextant, and takes
/// it if the user says so. A service start whose question went unanswered
/// asks again, at most `MAX_ASKS` starts in all. Runs on its own thread; test
/// runs set SEXTANT_NO_NOTIFY.
pub fn ask_once_in_background() {
    if std::env::var_os("SEXTANT_NO_NOTIFY").is_some() {
        return;
    }
    let (config, state) = (config_home(), state_home());
    if !may_ask(&config, &state) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("super-ask".into())
        .spawn(move || {
            for _ in 0..ASK_TRIES {
                std::thread::sleep(ASK_EVERY);
                let result = zbus::blocking::Connection::session()
                    .map_err(|e| e.to_string())
                    .and_then(|conn| ask_on(&conn, &config, &state, &open_settings));
                match result {
                    Ok(answer) => {
                        crate::ipc::log(&format!("Super key question: {answer:?}"));
                        return;
                    }
                    Err(e) => crate::ipc::log(&format!("cannot ask about the Super key yet: {e}")),
                }
            }
        });
    if let Err(e) = spawned {
        crate::ipc::log(&format!("cannot start the Super key question: {e}"));
    }
}

/// Opens the Settings window, which has the Super key switch.
fn open_settings() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if let Err(e) = std::process::Command::new(exe).arg("settings").spawn() {
        crate::ipc::log(&format!("cannot open Sextant Settings: {e}"));
    }
}

#[derive(Debug, PartialEq)]
pub enum Answer {
    /// The user chose "Use Super"; Super now opens Sextant.
    Taken,
    /// The user chose "Not now" or dismissed the card.
    NotNow,
    /// The card went away without a choice; the question stays open.
    Unanswered,
}

/// Posts the question on `conn` and waits for what happens to the card.
/// COSMIC's popup draws no buttons and a click on the card runs the "default"
/// action, which only opens Settings; the close COSMIC reports after that
/// click is not an answer. The card stays on screen about 3 s, then sits in
/// the notification history, still clickable. It is closed when the question
/// is answered elsewhere (Settings, the "super" action row).
pub fn ask_on(
    conn: &zbus::blocking::Connection,
    config: &Path,
    state: &Path,
    open_settings: &dyn Fn(),
) -> Result<Answer, String> {
    use std::collections::HashMap;
    use zbus::zvariant::Value;
    let text = |e: zbus::Error| e.to_string();
    // An answer given before this point needs no card and no ask.
    if !may_ask(config, state) {
        return Ok(Answer::Unanswered);
    }
    let proxy = notifications(conn).map_err(text)?;
    // Ids belong to one daemon run: only this owner's signals count, and the
    // card is gone once the owner changes.
    // Subscribed before the owner is read, so a change after that is not missed.
    let changes = zbus::blocking::fdo::DBusProxy::new(conn)
        .and_then(|bus| bus.receive_name_owner_changed())
        .map_err(text)?;
    let owner = name_owner(conn).map_err(text)?;
    // Subscribed before posting, so an instant answer is not missed.
    let signals = proxy.receive_all_signals().map_err(text)?;
    let hints: HashMap<&str, Value> = HashMap::new();
    let id: u32 = proxy
        .call(
            "Notify",
            &(
                "Sextant",
                0u32,
                "io.github.prestonbrown.cosmic-ext-sextant",
                "Open Sextant with Super?",
                "Super opens COSMIC Launcher now. Click to open Sextant Settings and choose.",
                vec![
                    DEFAULT_ACTION,
                    "Open Settings",
                    TAKE_ACTION,
                    "Use Super",
                    LATER_ACTION,
                    "Not now",
                ],
                hints,
                -1i32,
            ),
        )
        .map_err(text)?;
    let _ = write(&asks_file(state), &(asks_so_far(state) + 1).to_string());
    crate::ipc::log("asked whether Super should open Sextant");
    let (tx, rx) = std::sync::mpsc::channel();
    forward_signals(signals, owner.clone(), tx.clone());
    watch_owner(changes, tx);
    // Dropping `stop` ends the settings watcher at once.
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let watcher = watch_settings(conn.clone(), id, owner, config, state, stopped);
    let answer = wait_for_answer(&rx, id, config, state, open_settings);
    drop(stop);
    let _ = watcher.join();
    answer
}

pub(crate) enum Event {
    Action(u32, String),
    Closed(u32, u32),
    /// The notification daemon that holds the card is gone or replaced.
    Gone,
}

/// The unique bus name that currently owns the notification service.
pub(crate) fn name_owner(conn: &zbus::blocking::Connection) -> zbus::Result<String> {
    let bus = zbus::blocking::fdo::DBusProxy::new(conn)?;
    let name = zbus::names::BusName::try_from("org.freedesktop.Notifications")?;
    Ok(bus.get_name_owner(name)?.to_string())
}

/// Passes the owner's card signals on as events. The thread ends at the
/// next signal after the receiver is dropped.
pub(crate) fn forward_signals(
    signals: zbus::blocking::proxy::SignalIterator<'static>,
    owner: String,
    tx: std::sync::mpsc::Sender<Event>,
) {
    std::thread::spawn(move || {
        for msg in signals {
            let header = msg.header();
            if header.sender().map(|s| s.as_str()) != Some(owner.as_str()) {
                continue;
            }
            let event = match header.member().map(|m| m.as_str()) {
                Some("ActionInvoked") => msg
                    .body()
                    .deserialize::<(u32, String)>()
                    .map(|(id, a)| Event::Action(id, a)),
                Some("NotificationClosed") => msg
                    .body()
                    .deserialize::<(u32, u32)>()
                    .map(|(id, r)| Event::Closed(id, r)),
                _ => continue,
            };
            if let Ok(event) = event
                && tx.send(event).is_err()
            {
                return;
            }
        }
    });
}

fn wait_for_answer(
    rx: &std::sync::mpsc::Receiver<Event>,
    id: u32,
    config: &Path,
    state: &Path,
    open_settings: &dyn Fn(),
) -> Result<Answer, String> {
    let mut clicked = false;
    for event in rx {
        match event {
            Event::Gone => return Ok(Answer::Unanswered),
            Event::Action(nid, action) if nid == id => match action.as_str() {
                DEFAULT_ACTION => {
                    clicked = true;
                    open_settings();
                }
                TAKE_ACTION => {
                    return match take(config, state) {
                        Ok(()) => {
                            crate::ipc::log("Super now opens Sextant");
                            answered(state);
                            Ok(Answer::Taken)
                        }
                        Err(e) => {
                            crate::ipc::log(&format!("cannot change the Super key: {e}"));
                            Ok(Answer::Unanswered)
                        }
                    };
                }
                LATER_ACTION => {
                    answered(state);
                    return Ok(Answer::NotNow);
                }
                _ => {}
            },
            Event::Closed(nid, reason) if nid == id => {
                if reason == CLOSED_BY_USER && !clicked {
                    answered(state);
                    return Ok(Answer::NotNow);
                }
                return Ok(Answer::Unanswered);
            }
            _ => {}
        }
    }
    Ok(Answer::Unanswered)
}

/// Reports `Gone` when the owner of the notification service changes. The thread ends at the next change
/// after the receiver is gone.
pub(crate) fn watch_owner(
    changes: zbus::blocking::fdo::NameOwnerChangedIterator,
    tx: std::sync::mpsc::Sender<Event>,
) {
    std::thread::spawn(move || {
        for change in changes {
            if change
                .args()
                .is_ok_and(|a| a.name().as_str() == "org.freedesktop.Notifications")
            {
                let _ = tx.send(Event::Gone);
                return;
            }
        }
    });
}

/// How often the answer files are read while a card waits.
const SETTINGS_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

/// Closes the card once the question is answered in another window (Settings and the "super" action row
/// write the answer), and only while the daemon that posted it still owns the service. The answer is a
/// file, which has no change signal, so it is read every `SETTINGS_EVERY`. Ends when `stopped` disconnects.
fn watch_settings(
    conn: zbus::blocking::Connection,
    id: u32,
    owner: String,
    config: &Path,
    state: &Path,
    stopped: std::sync::mpsc::Receiver<()>,
) -> std::thread::JoinHandle<()> {
    let (config, state) = (config.to_path_buf(), state.to_path_buf());
    std::thread::spawn(move || {
        while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
            stopped.recv_timeout(SETTINGS_EVERY)
        {
            if !ask_due(&config, &state) {
                if name_owner(&conn).ok().as_deref() == Some(owner.as_str())
                    && let Ok(proxy) = notifications(&conn)
                {
                    let _: zbus::Result<()> = proxy.call("CloseNotification", &(id,));
                }
                return;
            }
        }
    })
}

pub(crate) fn notifications<'a>(
    conn: &'a zbus::blocking::Connection,
) -> zbus::Result<zbus::blocking::Proxy<'a>> {
    zbus::blocking::Proxy::new(
        conn,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    )
}

/// Records that the question has an answer: it is not asked again.
fn answered(state: &Path) {
    if let Err(e) = write(&asked_file(state), "") {
        crate::ipc::log(&format!("cannot record the Super key answer: {e}"));
    }
}

/// Called after the Super setting changed (Settings, the "super" action
/// row): the question is answered. A card still on screen closes itself.
pub fn settled(state: &Path) {
    answered(state);
}

/// Where the replaced `Launcher` value is kept, for giving Super back.
fn saved_file(state_home: &Path) -> PathBuf {
    state_home.join("cosmic-ext-sextant/super-key-previous")
}

/// Entries of a `{ Name: "value", ... }` map, in order, or None when the text
/// is anything else.
pub fn parse(text: &str) -> Option<Vec<(String, String)>> {
    let body = text.trim().strip_prefix('{')?.strip_suffix('}')?;
    let mut entries = Vec::new();
    let mut rest = body.trim_start();
    while !rest.is_empty() {
        let colon = rest.find(':')?;
        let name = rest[..colon].trim();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return None;
        }
        rest = rest[colon + 1..].trim_start().strip_prefix('"')?;
        let mut value = String::new();
        let mut chars = rest.char_indices();
        let end = loop {
            match chars.next()? {
                (i, '"') => break i,
                // Only escapes that render() writes back the same way; any
                // other leaves the file unedited.
                (_, '\\') => match chars.next()?.1 {
                    'n' => value.push('\n'),
                    't' => value.push('\t'),
                    c @ ('\\' | '"') => value.push(c),
                    _ => return None,
                },
                (_, c) => value.push(c),
            }
        };
        entries.push((name.to_string(), value));
        rest = rest[end + 1..].trim_start();
        rest = rest.strip_prefix(',').unwrap_or(rest).trim_start();
    }
    Some(entries)
}

pub fn render(entries: &[(String, String)]) -> String {
    let mut out = String::from("{\n");
    for (k, v) in entries {
        let v = v
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\t', "\\t");
        out.push_str(&format!("    {k}: \"{v}\",\n"));
    }
    out.push('}');
    out
}

#[derive(Debug, PartialEq)]
pub enum State {
    /// Super opens Sextant.
    Ours,
    /// Super opens something else (COSMIC's own launcher by default).
    Theirs,
    /// The file isn't a map Sextant understands; it will not edit it.
    Unreadable,
}

pub fn state(config_home: &Path) -> State {
    match std::fs::read_to_string(actions_file(config_home)) {
        Err(_) => State::Theirs,
        Ok(text) => match parse(&text) {
            None => State::Unreadable,
            Some(e)
                if e.iter()
                    .any(|(k, v)| k == KEY && v.contains("cosmic-ext-sextant")) =>
            {
                State::Ours
            }
            Some(_) => State::Theirs,
        },
    }
}

fn write(path: &Path, text: &str) -> std::io::Result<()> {
    // Through a symlink (a dotfiles manager's) to the file it points at.
    let resolved = std::fs::canonicalize(path);
    let path = resolved.as_deref().unwrap_or(path);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("sextant-tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(tmp, path)
}

/// Points Super at Sextant, saving what it ran before.
pub fn take(config_home: &Path, state_home: &Path) -> Result<(), String> {
    let path = actions_file(config_home);
    let mut entries = match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text).ok_or("the shortcuts file has a format Sextant doesn't edit")?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.to_string()),
    };
    let previous = entries
        .iter()
        .find(|(k, _)| k == KEY)
        .map(|(_, v)| v.clone());
    if previous
        .as_deref()
        .is_some_and(|v| v.contains("cosmic-ext-sextant"))
    {
        return Ok(());
    }
    // An empty saved file means "there was no override": give back by removing ours.
    write(&saved_file(state_home), previous.as_deref().unwrap_or("")).map_err(|e| e.to_string())?;
    let ours = our_command(previous.as_deref());
    match entries.iter_mut().find(|(k, _)| k == KEY) {
        Some(e) => e.1 = ours,
        None => entries.push((KEY.to_string(), ours)),
    }
    write(&path, &render(&entries)).map_err(|e| e.to_string())
}

/// Points Super back at what it ran before Sextant took it.
pub fn give_back(config_home: &Path, state_home: &Path) -> Result<(), String> {
    let path = actions_file(config_home);
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let mut entries = parse(&text).ok_or("the shortcuts file has a format Sextant doesn't edit")?;
    let previous = std::fs::read_to_string(saved_file(state_home)).unwrap_or_default();
    entries.retain(|(k, _)| k != KEY);
    if !previous.is_empty() {
        entries.push((KEY.to_string(), previous));
    }
    write(&path, &render(&entries)).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(saved_file(state_home));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OTHER_OVERRIDES: &str = r#"{
    Terminal: "/snap/bin/ghostty --gtk-single-instance=true",
    WindowSwitcher: "/usr/bin/switcher show --next || cosmic-launcher alt-tab",
    WindowSwitcherPrevious: "/usr/bin/switcher show --previous || cosmic-launcher shift-alt-tab",
}"#;

    fn dirs() -> (PathBuf, PathBuf, PathBuf) {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("sextant-super-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        (root.clone(), root.join("config"), root.join("state"))
    }

    /// Runs a Launcher command the way cosmic-comp does (`/bin/sh -c`), with
    /// PATH holding only `bin`, and returns what it printed.
    fn run_launcher(command: &str, bin: &Path) -> String {
        let out = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(command)
            .env("PATH", bin)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    }

    fn fake_sextant(bin: &Path) {
        std::fs::create_dir_all(bin).unwrap();
        crate::test_util::write_script(&bin.join("cosmic-ext-sextant"), "echo \"sextant $1\"");
    }

    #[test]
    fn super_opens_sextant_while_installed_and_the_old_launcher_once_removed() {
        let (root, _, _) = dirs();
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        // Faro's shape: a chain with its own fallback must survive intact.
        let command = our_command(Some("echo faro || echo never"));
        assert_eq!(run_launcher(&command, &bin), "faro\n");
        fake_sextant(&bin);
        let ran = run_launcher(&command, &bin);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(ran, "sextant toggle\n");
    }

    #[test]
    fn with_no_earlier_override_the_fallback_is_cosmic_launcher() {
        let command = our_command(None);
        assert!(command.contains("else cosmic-launcher"), "{command}");
        assert_eq!(our_command(Some("")), command);
    }

    #[test]
    fn a_previous_command_with_a_comment_or_a_trailing_ampersand_still_runs() {
        let (root, _, _) = dirs();
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let commented = run_launcher(&our_command(Some("echo mine # my launcher")), &bin);
        let backgrounded = run_launcher(&our_command(Some("echo bg; true &")), &bin);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(commented, "mine\n");
        assert_eq!(backgrounded, "bg\n");
    }

    #[test]
    fn the_notification_asks_once_and_never_once_super_is_taken() {
        let (root, config, state) = dirs();
        assert!(ask_due(&config, &state));
        write(&asked_file(&state), "").unwrap();
        let after_asking = ask_due(&config, &state);
        let (root2, config2, state2) = dirs();
        take(&config2, &state2).unwrap();
        let after_taking = ask_due(&config2, &state2);
        write(&actions_file(&config2), "not a map").unwrap();
        let unreadable = ask_due(&config2, &state2);
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::remove_dir_all(&root2).unwrap();
        assert!(!after_asking);
        assert!(!after_taking);
        assert!(!unreadable);
    }

    #[test]
    fn an_escape_it_cannot_write_back_leaves_the_file_alone() {
        for text in [r#"{ A: "x\ry" }"#, r#"{ A: "\u{41}" }"#, r#"{ A: "\0" }"#] {
            assert_eq!(parse(text), None, "{text}");
        }
        let kept = parse(r#"{ A: "a\\b \"q\" \t\n" }"#).unwrap();
        assert_eq!(parse(&render(&kept)).unwrap(), kept);
    }

    #[test]
    fn taking_super_writes_through_a_symlinked_file() {
        let root = std::env::temp_dir().join(format!("sextant-super-link-{}", std::process::id()));
        let config = root.join("config");
        let real = root.join("dotfiles").join("system_actions");
        std::fs::create_dir_all(real.parent().unwrap()).unwrap();
        std::fs::write(&real, "{\n    Terminal: \"kitty\",\n}").unwrap();
        let link = actions_file(&config);
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        take(&config, &root.join("state")).unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let now = parse(&std::fs::read_to_string(&real).unwrap()).unwrap();
        assert!(now.iter().any(|(k, _)| k == "Launcher"));
        assert!(now.iter().any(|(k, v)| k == "Terminal" && v == "kitty"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn parses_and_renders_a_real_overrides_file_unchanged_in_meaning() {
        let e = parse(OTHER_OVERRIDES).unwrap();
        assert_eq!(e.len(), 3);
        assert_eq!(
            e[0],
            (
                "Terminal".into(),
                "/snap/bin/ghostty --gtk-single-instance=true".into()
            )
        );
        assert_eq!(parse(&render(&e)).unwrap(), e);
        assert_eq!(parse("{}").unwrap(), vec![]);
        assert_eq!(
            parse(r#"{ A: "say \"hi\"" }"#).unwrap(),
            vec![("A".into(), "say \"hi\"".into())]
        );
    }

    #[test]
    fn anything_but_a_flat_string_map_is_refused() {
        for bad in [
            "",
            "[]",
            r#"{ A: 5 }"#,
            r#"{ A: "x" B: }"#,
            r#"{ "A": "x" }"#,
            r#"{ A: "unterminated }"#,
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn taking_super_keeps_every_other_entry_and_giving_it_back_restores_the_file() {
        let (root, config, state) = dirs();
        let path = actions_file(&config);
        write(&path, OTHER_OVERRIDES).unwrap();
        assert_eq!(super::state(&config), State::Theirs);
        take(&config, &state).unwrap();
        assert_eq!(super::state(&config), State::Ours);
        let after = parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(&after[..3], &parse(OTHER_OVERRIDES).unwrap()[..]);
        assert_eq!(after[3], ("Launcher".into(), our_command(None)));
        give_back(&config, &state).unwrap();
        let restored = parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(restored, parse(OTHER_OVERRIDES).unwrap());
    }

    #[test]
    fn an_earlier_launcher_override_comes_back() {
        let (root, config, state) = dirs();
        write(
            &actions_file(&config),
            r#"{ Launcher: "my-launcher --fast" }"#,
        )
        .unwrap();
        take(&config, &state).unwrap();
        take(&config, &state).unwrap(); // a second take must not save our own command as "previous"
        give_back(&config, &state).unwrap();
        let restored = parse(&std::fs::read_to_string(actions_file(&config)).unwrap()).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            restored,
            vec![("Launcher".into(), "my-launcher --fast".into())]
        );
    }

    #[test]
    fn no_file_yet_means_super_is_cosmics_and_taking_creates_one() {
        let (root, config, state) = dirs();
        assert_eq!(super::state(&config), State::Theirs);
        take(&config, &state).unwrap();
        let e = parse(&std::fs::read_to_string(actions_file(&config)).unwrap()).unwrap();
        give_back(&config, &state).unwrap();
        let back = parse(&std::fs::read_to_string(actions_file(&config)).unwrap()).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(e, vec![("Launcher".into(), our_command(None))]);
        assert!(back.is_empty());
    }

    #[test]
    fn the_offer_stops_after_a_few_opens_and_once_super_is_ours() {
        let (root, config, state) = dirs();
        let offers: Vec<bool> = (0..OFFERS + 2)
            .map(|_| offer_due(&config, &state))
            .collect();
        let (root2, config2, state2) = dirs();
        take(&config2, &state2).unwrap();
        let after_taking = offer_due(&config2, &state2);
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::remove_dir_all(&root2).unwrap();
        assert_eq!(offers.iter().filter(|o| **o).count(), OFFERS as usize);
        assert!(offers[0] && !offers[OFFERS as usize]);
        assert!(!after_taking);
    }

    #[test]
    fn an_unreadable_file_is_left_alone() {
        let (root, config, state) = dirs();
        let odd = "(\n  Launcher: Some(\"x\"),\n)";
        write(&actions_file(&config), odd).unwrap();
        assert_eq!(super::state(&config), State::Unreadable);
        assert!(take(&config, &state).is_err());
        let still = std::fs::read_to_string(actions_file(&config)).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(still, odd);
    }

    /// A private session bus with a fake notification daemon on it. Nothing
    /// here reaches the user's own bus or notification service, and the bus
    /// can start no services.
    struct Daemon {
        bus: std::process::Child,
        conn: zbus::blocking::Connection,
        address: String,
        seen: Arc<Mutex<Vec<Seen>>>,
        closed: Arc<Mutex<Vec<u32>>>,
        _dir: tempfile::TempDir,
    }

    use std::sync::{Arc, Mutex};

    #[derive(Clone, Debug)]
    struct Seen {
        replaces_id: u32,
        actions: Vec<String>,
        timeout: i32,
    }

    struct Fake {
        seen: Arc<Mutex<Vec<Seen>>>,
        closed: Arc<Mutex<Vec<u32>>>,
    }

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl Fake {
        #[allow(clippy::too_many_arguments)]
        fn notify(
            &self,
            _app: String,
            replaces_id: u32,
            _icon: String,
            _summary: String,
            _body: String,
            actions: Vec<String>,
            _hints: std::collections::HashMap<String, zbus::zvariant::Value<'_>>,
            timeout: i32,
        ) -> u32 {
            self.seen.lock().unwrap().push(Seen {
                replaces_id,
                actions,
                timeout,
            });
            41
        }

        fn close_notification(&self, id: u32) {
            self.closed.lock().unwrap().push(id);
        }
    }

    fn emit(
        conn: &zbus::blocking::Connection,
        member: &str,
        body: impl serde::Serialize + zbus::zvariant::DynamicType,
    ) {
        conn.emit_signal(
            None::<&str>,
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            member,
            &body,
        )
        .unwrap();
    }

    /// Polls `done` for up to 5 s.
    fn wait_until(what: &str, done: impl Fn() -> bool) {
        for _ in 0..500 {
            if done() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("timed out waiting for {what}");
    }

    impl Daemon {
        fn start() -> Daemon {
            use std::io::BufRead;
            let dir = tempfile::tempdir().unwrap();
            let conf = dir.path().join("bus.conf");
            std::fs::write(
                &conf,
                format!(
                    r#"<busconfig><type>session</type>
<listen>unix:dir={}</listen><auth>EXTERNAL</auth>
<policy context="default"><allow send_destination="*" eavesdrop="true"/>
<allow eavesdrop="true"/><allow own="*"/></policy></busconfig>"#,
                    dir.path().display()
                ),
            )
            .unwrap();
            let mut bus = std::process::Command::new("dbus-daemon");
            bus.arg(format!("--config-file={}", conf.display()))
                .args(["--nofork", "--print-address=1"])
                .env_remove("DBUS_SESSION_BUS_ADDRESS")
                .stdout(std::process::Stdio::piped());
            // SAFETY: the hook only calls prctl, which is async-signal-safe. The daemon dies with the test run.
            unsafe {
                use std::os::unix::process::CommandExt;
                bus.pre_exec(|| {
                    libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                    Ok(())
                });
            }
            let mut bus = bus.spawn().unwrap();
            let mut address = String::new();
            std::io::BufReader::new(bus.stdout.take().unwrap())
                .read_line(&mut address)
                .unwrap();
            let address = address.trim().to_string();
            assert!(!address.is_empty(), "dbus-daemon printed no address");
            let seen = Arc::new(Mutex::new(Vec::new()));
            let closed = Arc::new(Mutex::new(Vec::new()));
            let conn = zbus::blocking::connection::Builder::address(address.as_str())
                .unwrap()
                .name("org.freedesktop.Notifications")
                .unwrap()
                .serve_at(
                    "/org/freedesktop/Notifications",
                    Fake {
                        seen: seen.clone(),
                        closed: closed.clone(),
                    },
                )
                .unwrap()
                .build()
                .unwrap();
            Daemon {
                bus,
                conn,
                address,
                seen,
                closed,
                _dir: dir,
            }
        }

        fn client(&self) -> zbus::blocking::Connection {
            zbus::blocking::connection::Builder::address(self.address.as_str())
                .unwrap()
                .build()
                .unwrap()
        }

        fn send(&self, member: &str, body: impl serde::Serialize + zbus::zvariant::DynamicType) {
            emit(&self.conn, member, body);
        }

        /// Another daemon takes over the notification service name.
        fn replace_owner(&self) -> (zbus::blocking::Connection, Arc<Mutex<Vec<u32>>>) {
            self.conn
                .release_name("org.freedesktop.Notifications")
                .unwrap();
            let closed = Arc::new(Mutex::new(Vec::new()));
            let conn = zbus::blocking::connection::Builder::address(self.address.as_str())
                .unwrap()
                .name("org.freedesktop.Notifications")
                .unwrap()
                .serve_at(
                    "/org/freedesktop/Notifications",
                    Fake {
                        seen: Arc::new(Mutex::new(Vec::new())),
                        closed: closed.clone(),
                    },
                )
                .unwrap()
                .build()
                .unwrap();
            (conn, closed)
        }
    }

    impl Drop for Daemon {
        fn drop(&mut self) {
            let _ = self.bus.kill();
            let _ = self.bus.wait();
        }
    }

    /// Temp config and state folders, removed even when a test panics.
    fn temp() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let (config, state) = (root.path().join("config"), root.path().join("state"));
        (root, config, state)
    }

    /// Runs `ask_on` against the fake daemon; `then` plays the user's part once
    /// the card is posted. Returns the answer, and how often Settings opened.
    fn ask_with(
        daemon: &Daemon,
        config: &Path,
        state: &Path,
        then: impl FnOnce(&Daemon),
    ) -> (Result<Answer, String>, usize) {
        let opened = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (tx, rx) = std::sync::mpsc::channel();
        let client = daemon.client();
        let (config, state) = (config.to_path_buf(), state.to_path_buf());
        let counter = opened.clone();
        let cards = daemon.seen.lock().unwrap().len();
        std::thread::spawn(move || {
            let hook = move || {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            };
            tx.send(ask_on(&client, &config, &state, &hook)).unwrap();
        });
        // The client listens before it posts, so signals sent once the card
        // is posted are not lost.
        wait_until("the notification", || {
            daemon.seen.lock().unwrap().len() > cards
        });
        then(daemon);
        let answer = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("ask_on did not finish");
        (answer, opened.load(std::sync::atomic::Ordering::SeqCst))
    }

    #[test]
    fn the_card_offers_a_default_action_first_and_stays_in_the_history() {
        let (_root, config, state) = temp();
        let daemon = Daemon::start();
        let (answer, _) = ask_with(&daemon, &config, &state, |d| {
            d.send("NotificationClosed", (41u32, 3u32))
        });
        let seen = daemon.seen.lock().unwrap()[0].clone();
        assert_eq!(answer, Ok(Answer::Unanswered));
        assert_eq!(
            seen.actions,
            [
                "default",
                "Open Settings",
                "take-super",
                "Use Super",
                "later",
                "Not now"
            ]
        );
        // The server's default: a few seconds on screen, then the history.
        assert_eq!(seen.timeout, -1);
    }

    #[test]
    fn clicking_the_card_opens_settings_and_the_close_after_it_is_no_answer() {
        let (_root, config, state) = temp();
        let daemon = Daemon::start();
        let (answer, opened) = ask_with(&daemon, &config, &state, |d| {
            // What COSMIC sends for a body click: the action, then a
            // user-dismissal close.
            d.send("ActionInvoked", (41u32, "default"));
            d.send("NotificationClosed", (41u32, 2u32));
        });
        assert_eq!(answer, Ok(Answer::Unanswered));
        assert_eq!(opened, 1);
        assert_eq!(super::state(&config), State::Theirs);
        assert!(!asked_file(&state).exists());
        assert!(ask_due(&config, &state));
    }

    #[test]
    fn the_take_action_takes_super_in_the_temp_config() {
        let (_root, config, state) = temp();
        let daemon = Daemon::start();
        let (answer, opened) = ask_with(&daemon, &config, &state, |d| {
            d.send("ActionInvoked", (41u32, "take-super"))
        });
        assert_eq!(answer, Ok(Answer::Taken));
        assert_eq!(opened, 0);
        assert_eq!(super::state(&config), State::Ours);
        assert!(asked_file(&state).exists());
    }

    #[test]
    fn only_a_dismissal_or_not_now_counts_as_not_now() {
        // (signal, reason, answered)
        let cases: [(&str, u32, bool); 5] = [
            ("NotificationClosed", 1, false), // expired
            ("NotificationClosed", 2, true),  // dismissed by the user
            ("NotificationClosed", 3, false), // closed by a call
            ("NotificationClosed", 4, false), // undefined
            ("ActionInvoked", 0, true),       // "later"
        ];
        for (member, reason, answered) in cases {
            let (_root, config, state) = temp();
            let daemon = Daemon::start();
            let (answer, _) = ask_with(&daemon, &config, &state, |d| {
                if member == "ActionInvoked" {
                    d.send(member, (41u32, "later"));
                } else {
                    d.send(member, (41u32, reason));
                }
            });
            let expected = if answered {
                Answer::NotNow
            } else {
                Answer::Unanswered
            };
            assert_eq!(answer, Ok(expected), "{member} {reason}");
            assert_eq!(asked_file(&state).exists(), answered, "{member} {reason}");
            assert_eq!(super::state(&config), State::Theirs, "{member} {reason}");
        }
    }

    #[test]
    fn a_closed_card_for_another_notification_changes_nothing() {
        let (_root, config, state) = temp();
        let daemon = Daemon::start();
        let (answer, _) = ask_with(&daemon, &config, &state, |d| {
            d.send("NotificationClosed", (7u32, 2u32));
            d.send("NotificationClosed", (41u32, 1u32));
        });
        assert_eq!(answer, Ok(Answer::Unanswered));
        assert!(!asked_file(&state).exists());
    }

    #[test]
    fn a_later_start_posts_a_new_card_and_never_reuses_an_id() {
        let (_root, config, state) = temp();
        let daemon = Daemon::start();
        let _ = ask_with(&daemon, &config, &state, |d| {
            d.send("NotificationClosed", (41u32, 3u32))
        });
        assert!(ask_due(&config, &state));
        let _ = ask_with(&daemon, &config, &state, |d| {
            d.send("NotificationClosed", (41u32, 2u32))
        });
        let seen = daemon.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[1].replaces_id, 0);
        assert!(!ask_due(&config, &state));
    }

    #[test]
    fn an_answer_in_settings_closes_the_card_and_ends_the_question() {
        let (_root, config, state) = temp();
        let daemon = Daemon::start();
        let (answer, _) = ask_with(&daemon, &config, &state, |d| {
            take(&config, &state).unwrap();
            settled(&state);
            wait_until("the card to be closed", || {
                *d.closed.lock().unwrap() == [41]
            });
            d.send("NotificationClosed", (41u32, 3u32));
        });
        assert_eq!(answer, Ok(Answer::Unanswered));
        assert!(asked_file(&state).exists());
        assert!(!ask_due(&config, &state));
    }

    #[test]
    fn an_answer_given_before_the_post_posts_no_card_and_uses_no_ask() {
        let (_root, config, state) = temp();
        settled(&state);
        let daemon = Daemon::start();
        let answer = ask_on(&daemon.client(), &config, &state, &|| {});
        assert_eq!(answer, Ok(Answer::Unanswered));
        assert!(daemon.seen.lock().unwrap().is_empty());
        assert_eq!(asks_so_far(&state), 0);
    }

    #[test]
    fn a_replaced_daemon_ends_the_question_and_is_neither_believed_nor_told_to_close() {
        let (_root, config, state) = temp();
        let daemon = Daemon::start();
        let mut kept = None;
        let (answer, _) = ask_with(&daemon, &config, &state, |d| {
            let (new, closed) = d.replace_owner();
            // The new daemon's id 41 is another app's card.
            emit(&new, "NotificationClosed", (41u32, 2u32));
            kept = Some((new, closed));
        });
        let (_new, closed) = kept.unwrap();
        assert_eq!(answer, Ok(Answer::Unanswered));
        assert!(!asked_file(&state).exists());
        assert!(daemon.closed.lock().unwrap().is_empty());
        assert!(closed.lock().unwrap().is_empty());
    }

    #[test]
    fn an_unanswered_question_is_asked_at_three_service_starts_only() {
        let (_root, config, state) = temp();
        let daemon = Daemon::start();
        for n in 0..MAX_ASKS {
            assert_eq!(asks_so_far(&state), n);
            assert!(may_ask(&config, &state));
            let _ = ask_with(&daemon, &config, &state, |d| {
                d.send("NotificationClosed", (41u32, 3u32))
            });
        }
        assert_eq!(asks_so_far(&state), MAX_ASKS);
        assert_eq!(MAX_ASKS, 3);
        // Still unanswered, but the service stops posting it.
        assert!(ask_due(&config, &state));
        assert!(!may_ask(&config, &state));
    }

    #[test]
    fn settling_records_the_answer() {
        let (_root, config, state) = temp();
        take(&config, &state).unwrap();
        settled(&state);
        assert!(asked_file(&state).exists());
    }
}
