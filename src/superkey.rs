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

pub const OUR_COMMAND: &str = "cosmic-ext-sextant toggle";
const KEY: &str = "Launcher";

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
    match entries.iter_mut().find(|(k, _)| k == KEY) {
        Some(e) => e.1 = OUR_COMMAND.to_string(),
        None => entries.push((KEY.to_string(), OUR_COMMAND.to_string())),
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

    const PRESTON: &str = r#"{
    Terminal: "/snap/bin/ghostty --gtk-single-instance=true",
    WindowSwitcher: "/home/p/.local/bin/faro show --next || cosmic-launcher alt-tab",
    WindowSwitcherPrevious: "/home/p/.local/bin/faro show --previous || cosmic-launcher shift-alt-tab",
}"#;

    fn dirs() -> (PathBuf, PathBuf, PathBuf) {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("sextant-super-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        (root.clone(), root.join("config"), root.join("state"))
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
        let e = parse(PRESTON).unwrap();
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
        write(&path, PRESTON).unwrap();
        assert_eq!(super::state(&config), State::Theirs);
        take(&config, &state).unwrap();
        assert_eq!(super::state(&config), State::Ours);
        let after = parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(&after[..3], &parse(PRESTON).unwrap()[..]);
        assert_eq!(after[3], ("Launcher".into(), OUR_COMMAND.into()));
        give_back(&config, &state).unwrap();
        let restored = parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(restored, parse(PRESTON).unwrap());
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
        assert_eq!(e, vec![("Launcher".into(), OUR_COMMAND.into())]);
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
}
