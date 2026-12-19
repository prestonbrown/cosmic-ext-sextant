//! Handing a file to cosmic-ext-previewer: the key that opens it, and the call that does.
//!
//! The previewer binds its quick preview in COSMIC's custom shortcuts (Alt+Space unless the
//! user moved it); Sextant uses the same key so Files and Sextant agree.

use std::path::{Path, PathBuf};
use std::time::Duration;

use cosmic::iced::keyboard::{
    Key, Modifiers,
    key::{Code, Named, Physical},
};
use serde::Deserialize;

const PROGRAM: &str = "cosmic-ext-previewer";
const QUICK_PREVIEW_FLAG: &str = "--quick-preview";
const SHORTCUTS_ID: &str = "com.system76.CosmicSettings.Shortcuts";
/// How long the previewer has to answer a `ShowFile` call, including the bus starting it.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
enum Modifier {
    Super,
    Ctrl,
    Alt,
    Shift,
}

/// The base key of a [`PreviewKey`], limited to what a key event can be matched against.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Base {
    Space,
    Tab,
    Enter,
    /// A letter or digit, lowercase.
    Char(char),
}

/// The key combination that previews the selected file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewKey {
    alt: bool,
    ctrl: bool,
    shift: bool,
    logo: bool,
    base: Base,
}

impl Default for PreviewKey {
    fn default() -> Self {
        PreviewKey {
            alt: true,
            ctrl: false,
            shift: false,
            logo: false,
            base: Base::Space,
        }
    }
}

impl PreviewKey {
    /// The key as the pane hint shows it, in words as libcosmic writes key bindings:
    /// `Alt + Space`, `Super + Shift + Space`.
    pub fn label(&self) -> String {
        let mut out = String::new();
        for (on, word) in [
            (self.logo, "Super"),
            (self.ctrl, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
        ] {
            if on {
                out.push_str(word);
                out.push_str(" + ");
            }
        }
        match &self.base {
            Base::Space => out.push_str("Space"),
            Base::Tab => out.push_str("Tab"),
            Base::Enter => out.push_str("Enter"),
            Base::Char(c) => out.push(c.to_ascii_uppercase()),
        }
        out
    }

    /// Whether this key press, with exactly these modifiers held, is the preview key.
    /// A letter or digit is compared by the Latin key it stands for, so the binding holds
    /// on other layouts and with Shift held.
    pub fn matches(&self, key: &Key, physical: Physical, modifiers: Modifiers) -> bool {
        if modifiers.alt() != self.alt
            || modifiers.control() != self.ctrl
            || modifiers.shift() != self.shift
            || modifiers.logo() != self.logo
        {
            return false;
        }
        match (&self.base, key.as_ref()) {
            (Base::Space, Key::Character(" ")) => true,
            (Base::Tab, Key::Named(Named::Tab)) => true,
            (Base::Enter, Key::Named(Named::Enter)) => true,
            (Base::Char(want), Key::Character(_)) => {
                latin_char(key, physical).is_some_and(|c| c == *want)
                    || digit_key(physical) == Some(*want)
            }
            _ => false,
        }
    }
}

/// What a key event is to the preview key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    /// The key went down: preview.
    Fresh,
    /// The key is held down and repeating: swallowed, so the field does not type it and
    /// the preview does not toggle again.
    Repeat,
}

impl PreviewKey {
    /// Whether `event` is this key going down (or repeating).
    pub fn press(&self, event: &cosmic::iced::Event) -> Option<Press> {
        use cosmic::iced::{Event, keyboard};
        let Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            physical_key,
            modifiers,
            repeat,
            ..
        }) = event
        else {
            return None;
        };
        self.matches(key, *physical_key, *modifiers)
            .then_some(if *repeat { Press::Repeat } else { Press::Fresh })
    }
}

/// The lowercase Latin letter or character a key press stands for.
fn latin_char(key: &Key, physical: Physical) -> Option<char> {
    key.to_latin(physical).map(|c| c.to_ascii_lowercase())
}

/// The digit on a physical top-row or keypad-less digit key, whatever Shift made of it.
fn digit_key(physical: Physical) -> Option<char> {
    let Physical::Code(code) = physical else {
        return None;
    };
    Some(match code {
        Code::Digit0 => '0',
        Code::Digit1 => '1',
        Code::Digit2 => '2',
        Code::Digit3 => '3',
        Code::Digit4 => '4',
        Code::Digit5 => '5',
        Code::Digit6 => '6',
        Code::Digit7 => '7',
        Code::Digit8 => '8',
        Code::Digit9 => '9',
        _ => return None,
    })
}

/// The key the previewer's quick preview is bound to in the user's custom shortcuts file;
/// Alt+Space when there is no such binding or the file cannot be read.
pub fn preview_key() -> PreviewKey {
    let text = shortcuts_path().and_then(|p| std::fs::read_to_string(p).ok());
    preview_key_in(text.as_deref())
}

/// [`preview_key`] for the text of a custom shortcuts file.
pub fn preview_key_in(text: Option<&str>) -> PreviewKey {
    text.and_then(quick_preview_binding).unwrap_or_default()
}

fn shortcuts_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("cosmic").join(SHORTCUTS_ID).join("v1/custom"))
}

#[derive(Deserialize)]
struct RawBinding {
    #[serde(default)]
    modifiers: Vec<Modifier>,
    /// `key: "space"`: a bare string, not `Some("space")`.
    #[serde(default, deserialize_with = "bare_some")]
    key: Option<String>,
}

fn bare_some<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}

#[derive(Deserialize)]
enum RawAction {
    Spawn(String),
}

/// The binding of the first entry that spawns the previewer's quick preview and whose key
/// can be matched against a key event.
fn quick_preview_binding(text: &str) -> Option<PreviewKey> {
    use ron::value::RawValue;
    struct Entries;
    impl<'de> serde::de::Visitor<'de> for Entries {
        type Value = Vec<(String, String)>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a map of shortcuts")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> Result<Self::Value, M::Error> {
            let mut out = Vec::new();
            while let Some((k, v)) = map.next_entry::<&RawValue, &RawValue>()? {
                out.push((k.get_ron().to_string(), v.get_ron().to_string()));
            }
            Ok(out)
        }
    }
    let mut de = ron::Deserializer::from_str(text).ok()?;
    let entries = serde::Deserializer::deserialize_map(&mut de, Entries).ok()?;
    entries.into_iter().find_map(|(binding, action)| {
        let RawAction::Spawn(command) = ron::from_str(&action).ok()?;
        if !is_quick_preview_command(&command) {
            return None;
        }
        key_from_binding(ron::from_str(&binding).ok()?)
    })
}

fn key_from_binding(raw: RawBinding) -> Option<PreviewKey> {
    let name = raw.key?;
    let base = match name.to_ascii_lowercase().as_str() {
        "space" => Base::Space,
        "tab" => Base::Tab,
        "return" => Base::Enter,
        n => {
            let mut chars = n.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphanumeric() => Base::Char(c),
                _ => return None,
            }
        }
    };
    let has = |m| raw.modifiers.contains(&m);
    Some(PreviewKey {
        alt: has(Modifier::Alt),
        ctrl: has(Modifier::Ctrl),
        shift: has(Modifier::Shift),
        logo: has(Modifier::Super),
        base,
    })
}

/// Whether a shortcut command runs the previewer's quick preview: its program is
/// `cosmic-ext-previewer` (any directory) and one argument is `--quick-preview`.
fn is_quick_preview_command(command: &str) -> bool {
    let words = shell_words(command);
    words
        .first()
        .is_some_and(|w| Path::new(w).file_name().is_some_and(|n| n == PROGRAM))
        && words.iter().skip(1).any(|w| w == QUICK_PREVIEW_FLAG)
}

/// Splits on whitespace the way `/bin/sh` does for single quotes and backslashes, which is
/// all the shortcut command is written with.
fn shell_words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quoted = false;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                quoted = !quoted;
                started = true;
            }
            '\\' if !quoted => {
                if let Some(next) = chars.next() {
                    word.push(next);
                    started = true;
                }
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

/// Whether the previewer is installed; decided once at startup.
pub fn installed() -> bool {
    crate::thumbnails::previewer_installed()
}

/// What to run when the D-Bus call fails.
pub fn fallback_argv(path: &Path) -> Vec<String> {
    vec![PROGRAM.to_string(), path.to_string_lossy().into_owned()]
}

/// Asks the running (or D-Bus activated) previewer to show `path`; the same file again
/// closes it. Blocks on the bus: call it off the UI thread. Only when no previewer is there
/// to answer, starts `cosmic-ext-previewer <path>` instead.
pub fn show(path: &Path) {
    let error = match show_over_dbus(path) {
        Ok(()) => {
            crate::ipc::log("previewer: ShowFile sent");
            return;
        }
        Err(e) => e,
    };
    if !service_absent(&error) {
        crate::ipc::log(&format!("previewer answered with an error: {error}"));
        return;
    }
    crate::ipc::log(&format!("previewer is not running ({error}); spawning it"));
    let argv = fallback_argv(path);
    let started = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    match started {
        Ok(mut child) => {
            // Reaped so it does not linger as a zombie.
            std::thread::spawn(move || child.wait());
        }
        Err(e) => crate::ipc::log(&format!("could not start {PROGRAM}: {e}")),
    }
}

/// Whether a failed call means nobody is there to show the file: the bus does not know the
/// name or could not start its owner, or there is no session bus. An error from a previewer
/// that did answer is not, and neither is silence: the bus still delivers the call to a
/// previewer that is slow to start, so spawning one as well would open the file twice.
fn service_absent(error: &zbus::Error) -> bool {
    use zbus::Error::{Address, Connection, FDO, Handshake, InputOutput, MethodError};
    use zbus::fdo::Error as Fdo;
    match error {
        MethodError(name, ..) => {
            matches!(
                name.as_str(),
                "org.freedesktop.DBus.Error.ServiceUnknown"
                    | "org.freedesktop.DBus.Error.NameHasNoOwner"
            ) || name
                .as_str()
                .starts_with("org.freedesktop.DBus.Error.Spawn.")
        }
        FDO(e) => matches!(**e, Fdo::ServiceUnknown(_) | Fdo::NameHasNoOwner(_)),
        InputOutput(e) => e.kind() != std::io::ErrorKind::TimedOut,
        Address(_) | Connection(..) | Handshake(_) => true,
        _ => false,
    }
}

fn show_over_dbus(path: &Path) -> zbus::Result<()> {
    let connection = zbus::blocking::connection::Builder::session()?
        .method_timeout(CALL_TIMEOUT)
        .build()?;
    connection.call_method(
        Some("io.github.prestonbrown.cosmic-ext-previewer"),
        "/io/github/prestonbrown/cosmic_ext_previewer",
        Some("io.github.prestonbrown.cosmic_ext_previewer1"),
        "ShowFile",
        &(crate::thumbnails::file_uri(path), ""),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn ch(c: &str) -> Key {
        Key::Character(c.into())
    }

    fn code(c: Code) -> Physical {
        Physical::Code(c)
    }

    #[test]
    fn without_a_binding_the_key_is_alt_space() {
        for text in [None, Some(""), Some("not ron {{"), Some("{}")] {
            assert_eq!(preview_key_in(text).label(), "Alt + Space", "{text:?}");
        }
    }

    #[test]
    fn a_moved_binding_wins_and_other_spawns_are_ignored() {
        let text = r#"{
            (modifiers: [Alt, Shift], key: "4"): System(Screenshot),
            (modifiers: [Super], key: "e"): Spawn("cosmic-files"),
            (modifiers: [Super, Shift], key: "space", description: Some("Quick preview (cosmic-ext-previewer)")): Spawn("/usr/bin/cosmic-ext-previewer --quick-preview"),
        }"#;
        let key = preview_key_in(Some(text));
        assert_eq!(key.label(), "Super + Shift + Space");
        let space = code(Code::Space);
        assert!(key.matches(&ch(" "), space, Modifiers::SHIFT | Modifiers::LOGO));
        assert!(!key.matches(&ch(" "), space, Modifiers::ALT));
    }

    #[test]
    fn the_label_lists_modifiers_in_libcosmics_order_whatever_the_file_says() {
        let text = r#"{(modifiers: [Shift, Alt, Ctrl, Super], key: "space"): Spawn("cosmic-ext-previewer --quick-preview")}"#;
        assert_eq!(
            preview_key_in(Some(text)).label(),
            "Super + Ctrl + Alt + Shift + Space"
        );
    }

    #[test]
    fn modifiers_must_match_exactly_one_at_a_time() {
        let key = PreviewKey::default();
        let space = code(Code::Space);
        assert!(key.matches(&ch(" "), space, Modifiers::ALT));
        assert!(!key.matches(&ch(" "), space, Modifiers::empty()));
        assert!(!key.matches(&ch(" "), space, Modifiers::ALT | Modifiers::CTRL));
        assert!(!key.matches(&ch(" "), space, Modifiers::ALT | Modifiers::SHIFT));
        assert!(!key.matches(&ch(" "), space, Modifiers::ALT | Modifiers::LOGO));
        assert!(!key.matches(&ch("y"), code(Code::KeyY), Modifiers::ALT));
        let shifted = preview_key_in(Some(
            r#"{(modifiers: [Shift], key: "space"): Spawn("cosmic-ext-previewer --quick-preview")}"#,
        ));
        assert!(shifted.matches(&ch(" "), space, Modifiers::SHIFT));
        assert!(!shifted.matches(&ch(" "), space, Modifiers::empty()));
        let logo = preview_key_in(Some(
            r#"{(modifiers: [Super], key: "space"): Spawn("cosmic-ext-previewer --quick-preview")}"#,
        ));
        assert!(logo.matches(&ch(" "), space, Modifiers::LOGO));
        assert!(!logo.matches(&ch(" "), space, Modifiers::empty()));
    }

    #[test]
    fn a_quoted_program_path_and_a_letter_key_are_read() {
        let text = r#"{(modifiers: [Ctrl, Alt], key: "P"): Spawn("'/home/u/My Code/cosmic-ext-previewer' --quick-preview")}"#;
        let key = preview_key_in(Some(text));
        assert_eq!(key.label(), "Ctrl + Alt + P");
        let both = Modifiers::CTRL | Modifiers::ALT;
        assert!(key.matches(&ch("p"), code(Code::KeyP), both));
        assert!(!key.matches(&ch("p"), code(Code::KeyP), Modifiers::CTRL));
    }

    #[test]
    fn a_letter_is_matched_by_its_key_on_a_non_latin_layout() {
        let text =
            r#"{(modifiers: [Alt], key: "p"): Spawn("cosmic-ext-previewer --quick-preview")}"#;
        let key = preview_key_in(Some(text));
        assert!(key.matches(&ch("з"), code(Code::KeyP), Modifiers::ALT));
        assert!(!key.matches(&ch("ы"), code(Code::KeyS), Modifiers::ALT));
    }

    #[test]
    fn a_shifted_digit_is_matched_by_the_digit_key() {
        let text = r#"{(modifiers: [Alt, Shift], key: "4"): Spawn("cosmic-ext-previewer --quick-preview")}"#;
        let key = preview_key_in(Some(text));
        assert_eq!(key.label(), "Alt + Shift + 4");
        let both = Modifiers::ALT | Modifiers::SHIFT;
        assert!(key.matches(&ch("$"), code(Code::Digit4), both));
        assert!(!key.matches(&ch("%"), code(Code::Digit5), both));
        assert!(!key.matches(&ch("$"), code(Code::Digit4), Modifiers::ALT));
    }

    #[test]
    fn return_and_tab_bindings_are_read() {
        let run = |key: &str| {
            format!(
                r#"{{(modifiers: [Alt], key: "{key}"): Spawn("cosmic-ext-previewer --quick-preview")}}"#
            )
        };
        let enter = preview_key_in(Some(&run("Return")));
        assert_eq!(enter.label(), "Alt + Enter");
        assert!(enter.matches(&Key::Named(Named::Enter), code(Code::Enter), Modifiers::ALT));
        let tab = preview_key_in(Some(&run("Tab")));
        assert_eq!(tab.label(), "Alt + Tab");
        assert!(tab.matches(&Key::Named(Named::Tab), code(Code::Tab), Modifiers::ALT));
    }

    #[test]
    fn the_previewer_run_for_something_else_or_a_key_that_cannot_be_matched_means_alt_space() {
        let other_flag =
            r#"{(modifiers: [Ctrl], key: "j"): Spawn("cosmic-ext-previewer --thumbnail")}"#;
        assert_eq!(preview_key_in(Some(other_flag)).label(), "Alt + Space");
        let other_program = r#"{(modifiers: [Ctrl], key: "j"): Spawn("vlc --quick-preview")}"#;
        assert_eq!(preview_key_in(Some(other_program)).label(), "Alt + Space");
        let odd_key = r#"{(modifiers: [Ctrl], key: "Page_Up"): Spawn("cosmic-ext-previewer --quick-preview")}"#;
        assert_eq!(preview_key_in(Some(odd_key)).label(), "Alt + Space");
    }

    #[test]
    fn a_binding_stored_as_a_keycode_means_alt_space() {
        let by_code = r#"{(modifiers: [Ctrl], keycode: Some(33)): Spawn("cosmic-ext-previewer --quick-preview")}"#;
        assert_eq!(preview_key_in(Some(by_code)).label(), "Alt + Space");
    }

    #[test]
    fn a_command_with_an_escaped_space_in_its_program_path_is_read() {
        let text = r#"{(modifiers: [Ctrl], key: "j"): Spawn("/home/u/My\\ Code/cosmic-ext-previewer --quick-preview")}"#;
        assert_eq!(preview_key_in(Some(text)).label(), "Ctrl + J");
        assert_eq!(
            shell_words(r"/a/My\ Code/p --quick-preview"),
            ["/a/My Code/p", "--quick-preview"]
        );
    }

    #[test]
    fn the_fallback_runs_the_previewer_on_the_path() {
        assert_eq!(
            fallback_argv(Path::new("/home/p/a b.pdf")),
            ["cosmic-ext-previewer", "/home/p/a b.pdf"]
        );
    }

    fn key_event(
        key: Key,
        physical: Physical,
        modifiers: Modifiers,
        repeat: bool,
    ) -> cosmic::iced::Event {
        use cosmic::iced::{Event, keyboard};
        Event::Keyboard(keyboard::Event::KeyPressed {
            modified_key: key.clone(),
            key,
            physical_key: physical,
            location: keyboard::Location::Standard,
            modifiers,
            text: None,
            repeat,
        })
    }

    #[test]
    fn a_held_preview_key_is_a_repeat_and_other_events_are_not_the_key() {
        let key = PreviewKey::default();
        let space = |repeat| key_event(ch(" "), code(Code::Space), Modifiers::ALT, repeat);
        assert_eq!(key.press(&space(false)), Some(Press::Fresh));
        assert_eq!(key.press(&space(true)), Some(Press::Repeat));
        let plain = key_event(ch(" "), code(Code::Space), Modifiers::empty(), false);
        assert_eq!(key.press(&plain), None);
        let released = cosmic::iced::Event::Keyboard(cosmic::iced::keyboard::Event::KeyReleased {
            key: ch(" "),
            modified_key: ch(" "),
            physical_key: code(Code::Space),
            location: cosmic::iced::keyboard::Location::Standard,
            modifiers: Modifiers::ALT,
        });
        assert_eq!(key.press(&released), None);
        assert_eq!(
            key.press(&cosmic::iced::Event::Window(
                cosmic::iced::window::Event::Focused
            )),
            None
        );
    }

    fn io(kind: std::io::ErrorKind) -> zbus::Error {
        zbus::Error::InputOutput(Arc::new(std::io::Error::new(kind, "x")))
    }

    fn fdo(e: zbus::fdo::Error) -> zbus::Error {
        zbus::Error::FDO(Box::new(e))
    }

    #[test]
    fn no_service_or_no_bus_means_the_previewer_is_not_there() {
        use zbus::fdo::Error as F;
        for e in [
            fdo(F::ServiceUnknown("x".into())),
            fdo(F::NameHasNoOwner("x".into())),
            io(std::io::ErrorKind::ConnectionRefused),
            zbus::Error::Address("none".into()),
        ] {
            assert!(service_absent(&e), "{e:?}");
        }
    }

    #[test]
    fn a_slow_previewer_is_not_started_a_second_time() {
        use zbus::fdo::Error as F;
        for e in [
            io(std::io::ErrorKind::TimedOut),
            fdo(F::NoReply("x".into())),
            fdo(F::Timeout("x".into())),
            fdo(F::TimedOut("x".into())),
        ] {
            assert!(!service_absent(&e), "{e:?}");
        }
    }

    #[test]
    fn an_error_from_a_previewer_that_answered_is_not_absence() {
        use zbus::fdo::Error as F;
        for e in [
            fdo(F::InvalidArgs("bad uri".into())),
            fdo(F::Failed("x".into())),
            zbus::Error::InvalidReply,
            zbus::Error::Failure("x".into()),
        ] {
            assert!(!service_absent(&e), "{e:?}");
        }
    }
}
