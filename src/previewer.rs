//! Handing a file to cosmic-ext-previewer: the key that opens it, and the call that does.
//!
//! The previewer binds its quick preview in COSMIC's custom shortcuts (Alt+Space unless the
//! user moved it); Sextant uses the same key so Files and Sextant agree.

use std::path::{Path, PathBuf};

use cosmic::iced::keyboard::{Key, Modifiers, key::Named};
use serde::Deserialize;

const PROGRAM: &str = "cosmic-ext-previewer";
const QUICK_PREVIEW_FLAG: &str = "--quick-preview";
const SHORTCUTS_ID: &str = "com.system76.CosmicSettings.Shortcuts";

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
    /// The key as the pane hint shows it: modifier glyphs then the key, `⌥Space`.
    pub fn label(&self) -> String {
        let mut out = String::new();
        for (on, glyph) in [
            (self.ctrl, "⌃"),
            (self.alt, "⌥"),
            (self.shift, "⇧"),
            (self.logo, "Super+"),
        ] {
            if on {
                out.push_str(glyph);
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
    pub fn matches(&self, key: &Key, modifiers: Modifiers) -> bool {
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
            (Base::Char(want), Key::Character(got)) => {
                let mut chars = got.chars();
                matches!((chars.next(), chars.next()),
                    (Some(c), None) if c.to_ascii_lowercase() == *want)
            }
            _ => false,
        }
    }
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
/// closes it. Blocks on the bus: call it off the UI thread. When the call fails, starts
/// `cosmic-ext-previewer <path>` instead.
pub fn show(path: &Path) {
    let Err(e) = show_over_dbus(path) else {
        crate::ipc::log("previewer: ShowFile sent");
        return;
    };
    crate::ipc::log(&format!("previewer D-Bus call failed ({e}); spawning it"));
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

fn show_over_dbus(path: &Path) -> zbus::Result<()> {
    let connection = zbus::blocking::Connection::session()?;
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
    use super::*;

    #[test]
    fn without_a_binding_the_key_is_alt_space() {
        for text in [None, Some(""), Some("not ron {{"), Some("{}")] {
            assert_eq!(preview_key_in(text).label(), "⌥Space", "{text:?}");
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
        assert_eq!(key.label(), "⇧Super+Space");
        assert!(key.matches(
            &Key::Character(" ".into()),
            Modifiers::SHIFT | Modifiers::LOGO
        ));
        assert!(!key.matches(&Key::Character(" ".into()), Modifiers::ALT));
    }

    #[test]
    fn a_quoted_program_path_and_a_letter_key_are_read() {
        let text = r#"{(modifiers: [Ctrl, Alt], key: "P"): Spawn("'/home/u/My Code/cosmic-ext-previewer' --quick-preview")}"#;
        let key = preview_key_in(Some(text));
        assert_eq!(key.label(), "⌃⌥P");
        let p = Key::Character("p".into());
        assert!(key.matches(&p, Modifiers::CTRL | Modifiers::ALT));
        assert!(!key.matches(&p, Modifiers::CTRL));
    }

    #[test]
    fn the_previewer_run_for_something_else_or_a_key_that_cannot_be_matched_means_alt_space() {
        let other_flag =
            r#"{(modifiers: [Ctrl], key: "j"): Spawn("cosmic-ext-previewer --thumbnail")}"#;
        assert_eq!(preview_key_in(Some(other_flag)).label(), "⌥Space");
        let other_program = r#"{(modifiers: [Ctrl], key: "j"): Spawn("vlc --quick-preview")}"#;
        assert_eq!(preview_key_in(Some(other_program)).label(), "⌥Space");
        let odd_key = r#"{(modifiers: [Ctrl], key: "Page_Up"): Spawn("cosmic-ext-previewer --quick-preview")}"#;
        assert_eq!(preview_key_in(Some(odd_key)).label(), "⌥Space");
    }

    #[test]
    fn alt_space_matches_only_with_exactly_alt_held() {
        let key = PreviewKey::default();
        assert!(key.matches(&Key::Character(" ".into()), Modifiers::ALT));
        assert!(!key.matches(&Key::Character(" ".into()), Modifiers::empty()));
        assert!(!key.matches(
            &Key::Character(" ".into()),
            Modifiers::ALT | Modifiers::CTRL
        ));
        assert!(!key.matches(&Key::Character("y".into()), Modifiers::ALT));
    }

    #[test]
    fn the_fallback_runs_the_previewer_on_the_path() {
        assert_eq!(
            fallback_argv(Path::new("/home/p/a b.pdf")),
            ["cosmic-ext-previewer", "/home/p/a b.pdf"]
        );
    }
}
