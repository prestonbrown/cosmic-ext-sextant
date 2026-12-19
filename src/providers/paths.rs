//! A pasted path or web address: "~/Documents/my notes.md", "/etc/fstab",
//! "file:///home/x/a%20b.pdf" or "https://github.com/pop-os" gets one row at the
//! very top that opens it. A path that doesn't exist gets no row, so a
//! half-typed one just searches.

use std::path::{Path, PathBuf};

use cosmic::widget::icon;

use super::files::{display_dir, icon_name};
use super::{Item, Kind, Outcome, Provider, ProviderId};

/// What a query names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// An absolute path (not yet checked for existence).
    Path(PathBuf),
    /// An `http://` or `https://` address.
    Url(String),
}

/// The query without whitespace around it and one pair of matching quotes.
fn unquote(query: &str) -> &str {
    let q = query.trim();
    for quote in ['"', '\''] {
        if let Some(inner) = q.strip_prefix(quote).and_then(|s| s.strip_suffix(quote)) {
            return inner.trim();
        }
    }
    q
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Drops trailing slashes, keeping a lone "/".
fn trim_slashes(path: &str) -> &str {
    let t = path.trim_end_matches('/');
    if t.is_empty() && path.starts_with('/') {
        "/"
    } else {
        t
    }
}

/// What `query` names, with `~` meaning `home`. A pure function of its inputs.
pub fn parse(query: &str, home: &Path) -> Option<Target> {
    let q = unquote(query);
    if q.is_empty() {
        return None;
    }
    let lower = q.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let after = &q[q.find("://")? + 3..];
        let host = url_host(after);
        if q.chars().any(char::is_whitespace) || host.is_empty() {
            return None;
        }
        return Some(Target::Url(q.to_string()));
    }
    if lower.starts_with("file://") {
        let rest = &q["file://".len()..];
        // "file://localhost/x" and "file:///x" both name /x.
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        if !rest.starts_with('/') {
            return None;
        }
        let decoded = percent_decode(rest)?;
        return Some(Target::Path(PathBuf::from(trim_slashes(&decoded))));
    }
    if q == "~" {
        return Some(Target::Path(home.to_path_buf()));
    }
    if let Some(rest) = q.strip_prefix("~/") {
        let rest = rest.trim_matches('/');
        return Some(Target::Path(if rest.is_empty() {
            home.to_path_buf()
        } else {
            home.join(rest)
        }));
    }
    if q.starts_with('/') {
        return Some(Target::Path(PathBuf::from(trim_slashes(q))));
    }
    None
}

/// "github.com" for "user@github.com:443/x?y"; empty when there is none.
fn url_host(after_scheme: &str) -> &str {
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    authority.rsplit('@').next().unwrap_or_default()
}

pub struct Paths {
    home: PathBuf,
    browser: icon::Handle,
}

impl Paths {
    pub fn new() -> Paths {
        Paths {
            home: std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/")),
            browser: icon::from_name("web-browser").size(32).handle(),
        }
    }

    fn row(&self, target: Target) -> Option<Item> {
        match target {
            Target::Url(url) => {
                let host = url_host(&url[url.find("://")? + 3..]).to_string();
                Some(Item {
                    provider: ProviderId::Paths,
                    title: format!("Open {host}"),
                    subtitle: Some(url.clone()),
                    key: url,
                    icon: Some(self.browser.clone()),
                    score: 0,
                    kind: Kind::Path,
                })
            }
            Target::Path(path) => {
                // One stat; a missing path is simply not a row.
                let dir = std::fs::metadata(&path).ok()?.is_dir();
                let name = path
                    .file_name()
                    .map_or_else(|| "/".to_string(), |n| n.to_string_lossy().into_owned());
                Some(Item {
                    provider: ProviderId::Paths,
                    title: format!("Open {name}"),
                    subtitle: Some(display_dir(&path, &self.home)),
                    icon: Some(icon::from_name(icon_name(&name, dir)).size(32).handle()),
                    key: path.to_string_lossy().into_owned(),
                    score: 0,
                    kind: Kind::Path,
                })
            }
        }
    }
}

/// The `file://` address of an absolute path.
pub fn file_uri(path: &str) -> String {
    let mut uri = String::from("file://");
    for &b in path.as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// Whether the file keys (reveal, open with, preview) apply to the row: files
/// and paths, not web addresses.
pub fn is_file_row(item: &Item) -> bool {
    item.kind == Kind::File || (item.kind == Kind::Path && item.key.starts_with('/'))
}

impl Provider for Paths {
    fn id(&self) -> ProviderId {
        ProviderId::Paths
    }

    fn query(&mut self, query: &str) -> Vec<Item> {
        parse(query, &self.home)
            .and_then(|t| self.row(t))
            .into_iter()
            .collect()
    }

    fn activate(&self, item: &Item) -> Outcome {
        Outcome::Spawn(vec!["xdg-open".into(), item.key.clone()])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/home/p";

    #[test]
    fn a_path_becomes_an_address_with_its_odd_bytes_escaped() {
        assert_eq!(file_uri("/a/b-c_1.txt"), "file:///a/b-c_1.txt");
        assert_eq!(
            file_uri("/a/50% é#?.txt"),
            "file:///a/50%25%20%C3%A9%23%3F.txt"
        );
    }

    fn path(q: &str) -> Option<String> {
        match parse(q, Path::new(HOME)) {
            Some(Target::Path(p)) => Some(p.to_string_lossy().into_owned()),
            _ => None,
        }
    }

    fn url(q: &str) -> Option<String> {
        match parse(q, Path::new(HOME)) {
            Some(Target::Url(u)) => Some(u),
            _ => None,
        }
    }

    #[test]
    fn absolute_and_home_paths_are_recognized() {
        assert_eq!(path("/etc/fstab").as_deref(), Some("/etc/fstab"));
        assert_eq!(path("~").as_deref(), Some("/home/p"));
        assert_eq!(path("~/").as_deref(), Some("/home/p"));
        assert_eq!(path("~/x").as_deref(), Some("/home/p/x"));
        assert_eq!(path("  ~/x  ").as_deref(), Some("/home/p/x"));
    }

    #[test]
    fn quotes_and_spaces_are_kept_as_part_of_the_name() {
        assert_eq!(
            path("\"/tmp/a b/c d.txt\"").as_deref(),
            Some("/tmp/a b/c d.txt")
        );
        assert_eq!(
            path("'~/My Docs/n.md'").as_deref(),
            Some("/home/p/My Docs/n.md")
        );
        assert_eq!(
            path("~/My Docs/n.md").as_deref(),
            Some("/home/p/My Docs/n.md")
        );
    }

    #[test]
    fn file_urls_are_decoded() {
        assert_eq!(
            path("file:///home/x/a%20b.pdf").as_deref(),
            Some("/home/x/a b.pdf")
        );
        assert_eq!(path("file://localhost/etc").as_deref(), Some("/etc"));
        assert_eq!(path("file://host/etc"), None);
        assert_eq!(path("file:///bad%zz"), None);
    }

    #[test]
    fn root_and_trailing_slashes() {
        assert_eq!(path("/").as_deref(), Some("/"));
        assert_eq!(path("///").as_deref(), Some("/"));
        assert_eq!(path("/etc/").as_deref(), Some("/etc"));
        assert_eq!(path("~/Documents/").as_deref(), Some("/home/p/Documents"));
    }

    #[test]
    fn web_addresses_have_no_spaces_and_a_host() {
        assert_eq!(
            url("https://github.com/pop-os/cosmic-settings").as_deref(),
            Some("https://github.com/pop-os/cosmic-settings")
        );
        assert_eq!(
            url("HTTP://example.org").as_deref(),
            Some("HTTP://example.org")
        );
        assert_eq!(url("https://example.org/a b"), None);
        assert_eq!(url("https://"), None);
        assert_eq!(url("https:///x"), None);
        assert_eq!(url("ftp://example.org"), None);
    }

    #[test]
    fn ordinary_queries_are_not_paths() {
        for q in [
            "fire", "docs/x", "./x", "a/b", "", "   ", "~user/x", "~x", "2/3",
        ] {
            assert_eq!(parse(q, Path::new(HOME)), None, "{q:?}");
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sextant-paths-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn an_existing_file_gets_an_open_row_and_a_missing_one_none() {
        let dir = scratch("exists");
        std::fs::create_dir(dir.join("Documents")).unwrap();
        let file = dir.join("Documents/my notes.pdf");
        std::fs::write(&file, "").unwrap();
        let mut p = Paths::new();
        p.home = dir.clone();

        let row = p.query(&format!("\"{}\"", file.display())).remove(0);
        assert_eq!(row.title, "Open my notes.pdf");
        assert_eq!(row.subtitle.as_deref(), Some("~/Documents"));
        assert_eq!(row.key, file.to_string_lossy());
        assert_eq!(row.kind, Kind::Path);
        assert!(is_file_row(&row));
        assert_eq!(
            p.activate(&row),
            Outcome::Spawn(vec!["xdg-open".into(), file.to_string_lossy().into_owned()])
        );

        let folder = p.query("~/Documents/").remove(0);
        assert_eq!(folder.title, "Open Documents");
        assert_eq!(folder.subtitle.as_deref(), Some("~"));

        assert!(p.query("~/Documents/my no").is_empty());
        assert!(p.query("~/nope").is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_root_folder_is_titled_with_a_slash() {
        let row = Paths::new().query("/").remove(0);
        assert_eq!(row.title, "Open /");
    }

    #[test]
    fn a_web_address_gets_a_row_titled_with_its_host() {
        let mut p = Paths::new();
        let row = p
            .query("https://user@github.com:443/pop-os/cosmic-settings?a=b")
            .remove(0);
        assert_eq!(row.title, "Open github.com:443");
        assert_eq!(
            row.subtitle.as_deref(),
            Some("https://user@github.com:443/pop-os/cosmic-settings?a=b")
        );
        assert!(!is_file_row(&row));
        assert_eq!(
            p.activate(&row),
            Outcome::Spawn(vec!["xdg-open".into(), row.key.clone()])
        );
    }
}
