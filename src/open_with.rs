//! "Open with…": which installed apps open a file, and the command that opens it
//! with the one chosen.

use std::path::Path;
use std::process::Command;

use crate::providers::Item;

/// The list of apps for one file, shown in place of the search results.
pub struct OpenWith {
    /// The row of the file being opened.
    pub file: Item,
    pub openers: Openers,
    /// The search to go back to on Escape.
    pub back: Search,
}

impl OpenWith {
    /// The file's own name; the row's title can be a phrase ("Open hosts").
    pub fn file_name(&self) -> &str {
        file_name(&self.file.key)
    }
}

fn file_name(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(path)
}

/// A search as it was shown.
pub struct Search {
    pub query: String,
    pub results: Vec<Item>,
    pub selected: usize,
    pub moved: bool,
}

/// The apps registered for a file's type, as desktop entry IDs without
/// `.desktop`, the default app first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Openers {
    pub ids: Vec<String>,
    /// The first of `ids` is the default app.
    pub has_default: bool,
}

/// Asks `gio`, which knows the type from the name and contents, the user's
/// choices in `mimeapps.list`, and the apps that open a more general type
/// (plain text for source code). Empty when it can't say. Starts two short
/// processes: call it off the UI thread.
pub fn openers(path: &Path) -> Openers {
    let gio = |args: &[&std::ffi::OsStr]| {
        Command::new("gio")
            .args(args)
            .env("LC_ALL", "C")
            .stdin(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    };
    gio(&[
        "info".as_ref(),
        "-a".as_ref(),
        "standard::content-type".as_ref(),
        path.as_os_str(),
    ])
    .and_then(|info| content_type(&info).map(str::to_string))
    .and_then(|kind| gio(&["mime".as_ref(), kind.as_ref()]))
    .map(|listing| parse_openers(&listing))
    .unwrap_or_default()
}

/// The type in the output of `gio info -a standard::content-type`.
fn content_type(info: &str) -> Option<&str> {
    info.lines()
        .find_map(|l| l.trim().strip_prefix("standard::content-type:"))
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

/// The apps in the output of `gio mime TYPE`.
fn parse_openers(listing: &str) -> Openers {
    let mut found = Openers::default();
    for line in listing.lines() {
        let id = if line.starts_with("Default application for") {
            found.has_default = true;
            line.rsplit_once(": ").map(|(_, id)| id)
        } else {
            line.strip_prefix('\t')
        };
        let Some(id) = id.and_then(|id| id.trim().strip_suffix(".desktop")) else {
            continue;
        };
        if !found.ids.iter().any(|known| known == id) {
            found.ids.push(id.to_string());
        }
    }
    found
}

/// Whether an Exec line has a place for a file.
pub fn takes_files(exec: &str) -> bool {
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        if c == '%' && matches!(chars.next(), Some('f' | 'F' | 'u' | 'U')) {
            return true;
        }
    }
    false
}

/// The Exec line with the file at `path` in place of its field codes, or at
/// the end when it has none. The other codes (icon, name) are left out. None
/// for a line that doesn't parse.
pub fn exec_for(exec: &str, path: &str) -> Option<String> {
    let mut words = Vec::new();
    for word in shlex::split(exec)? {
        let mut out = String::new();
        let mut chars = word.chars();
        while let Some(c) = chars.next() {
            if c != '%' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('f' | 'F') => out.push_str(path),
                Some('u' | 'U') => out.push_str(&crate::thumbnails::file_uri(Path::new(path))),
                Some('%') => out.push('%'),
                _ => {}
            }
        }
        if !out.is_empty() {
            words.push(out);
        }
    }
    if words.is_empty() {
        return None;
    }
    if !takes_files(exec) {
        words.push(path.to_string());
    }
    shlex::try_join(words.iter().map(String::as_str)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_heading_uses_the_last_part_of_the_path() {
        assert_eq!(file_name("/etc/hosts"), "hosts");
        assert_eq!(file_name("/home/p/Documents/"), "Documents");
        assert_eq!(file_name("/"), "/");
    }

    #[test]
    fn the_default_app_comes_first_and_each_app_once() {
        let listing = "Default application for “application/pdf”: org.gnome.Evince.desktop\n\
            Registered applications:\n\torg.inkscape.Inkscape.desktop\n\torg.gnome.Evince.desktop\n\
            Recommended applications:\n\torg.inkscape.Inkscape.desktop\n";
        let found = parse_openers(listing);
        assert!(found.has_default);
        assert_eq!(found.ids, ["org.gnome.Evince", "org.inkscape.Inkscape"]);
    }

    #[test]
    fn a_type_without_a_default_or_without_apps() {
        let found = parse_openers(
            "No default applications for “inode/directory”\n\
             Registered applications:\n\torg.gnome.Nautilus.desktop\n",
        );
        assert_eq!(found.ids, ["org.gnome.Nautilus"]);
        assert!(!found.has_default);
        assert_eq!(
            parse_openers("No default applications for “application/x-nonesuch”\n"),
            Openers::default()
        );
    }

    #[test]
    fn the_content_type_is_read_past_the_other_lines() {
        let info = "uri: file:///tmp/a.rs\nlocal path: /tmp/a.rs\nattributes:\n  \
                    standard::content-type: text/rust\n";
        assert_eq!(content_type(info), Some("text/rust"));
        assert_eq!(content_type("uri: file:///tmp/a.rs\nattributes:\n"), None);
    }

    /// The words the app is started with, for a file named with a space.
    fn started(exec: &str) -> Vec<String> {
        shlex::split(&exec_for(exec, "/p/My file.txt").unwrap()).unwrap()
    }

    #[test]
    fn the_file_replaces_the_field_code() {
        assert_eq!(started("gimp %F"), ["gimp", "/p/My file.txt"]);
        assert_eq!(started("web %u"), ["web", "file:///p/My%20file.txt"]);
        assert_eq!(
            started("app --open=%f -x"),
            ["app", "--open=/p/My file.txt", "-x"]
        );
        assert_eq!(
            started("flatpak run org.x.Y @@u %U @@"),
            [
                "flatpak",
                "run",
                "org.x.Y",
                "@@u",
                "file:///p/My%20file.txt",
                "@@"
            ]
        );
        // Name and icon codes are dropped, a doubled percent sign is one.
        assert_eq!(
            started("app %i %c 100%% %f"),
            ["app", "100%", "/p/My file.txt"]
        );
        // No place for a file: it goes last.
        assert_eq!(started("viewer -q"), ["viewer", "-q", "/p/My file.txt"]);
    }

    #[test]
    fn a_file_name_cannot_add_arguments_or_commands() {
        let line = exec_for("app %f", "/tmp/a'; rm -rf \"$HOME\" #.txt").unwrap();
        assert_eq!(
            shlex::split(&line).unwrap(),
            ["app", "/tmp/a'; rm -rf \"$HOME\" #.txt"]
        );
    }

    #[test]
    fn a_line_that_does_not_parse_opens_nothing() {
        assert_eq!(exec_for("app \"unclosed %f", "/a"), None);
        assert_eq!(exec_for("", "/a"), None);
    }

    #[test]
    fn only_a_file_or_address_code_takes_files() {
        assert!(takes_files("gimp %U"));
        assert!(takes_files("app --file=%f"));
        assert!(!takes_files("calculator"));
        assert!(!takes_files("app %i %c"));
        assert!(!takes_files("app 100%%f"));
    }
}
