//! "Search the web for …" as the last row, and search shortcuts: "g rust
//! lifetimes" searches Google, "gh libcosmic" GitHub, and so on. Nothing is
//! sent anywhere until the user picks the row.

use cosmic::widget::icon;

use super::{Item, Kind, Outcome, Provider, ProviderId};

/// (shortcut, site name, URL with `{}` where the encoded query goes).
const SHORTCUTS: &[(&str, &str, &str)] = &[
    ("g", "Google", "https://www.google.com/search?q={}"),
    ("ddg", "DuckDuckGo", "https://duckduckgo.com/?q={}"),
    ("gh", "GitHub", "https://github.com/search?q={}"),
    (
        "yt",
        "YouTube",
        "https://www.youtube.com/results?search_query={}",
    ),
    (
        "w",
        "Wikipedia",
        "https://en.wikipedia.org/w/index.php?search={}",
    ),
    (
        "maps",
        "Google Maps",
        "https://www.google.com/maps/search/{}",
    ),
    ("crates", "crates.io", "https://crates.io/search?q={}"),
    // Google account searches that need no sign-in here: the browser carries
    // the user's own session.
    (
        "gmail",
        "Gmail",
        "https://mail.google.com/mail/u/0/#search/{}",
    ),
    (
        "drive",
        "Google Drive",
        "https://drive.google.com/drive/search?q={}",
    ),
    (
        "cal",
        "Google Calendar",
        "https://calendar.google.com/calendar/u/0/r/search?q={}",
    ),
];
/// The engine for a query with no shortcut.
const DEFAULT: (&str, &str) = ("Google", "https://www.google.com/search?q={}");

pub struct Web {
    icon: icon::Handle,
}

impl Web {
    pub fn new() -> Web {
        Web {
            icon: icon::from_name("web-browser").size(32).handle(),
        }
    }
}

/// The site, URL template and search text for a query.
fn route(query: &str) -> Option<(&'static str, &'static str, &str)> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    if let Some((word, rest)) = query.split_once(' ') {
        let rest = rest.trim();
        if let Some((_, site, url)) = SHORTCUTS
            .iter()
            .find(|(k, _, _)| k.eq_ignore_ascii_case(word))
        {
            if !rest.is_empty() {
                return Some((site, url, rest));
            }
        }
    }
    Some((DEFAULT.0, DEFAULT.1, query))
}

/// Percent-encodes everything but unreserved characters (RFC 3986).
pub fn encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

impl Provider for Web {
    fn id(&self) -> ProviderId {
        ProviderId::Web
    }

    fn query(&mut self, query: &str) -> Vec<Item> {
        let Some((site, url, text)) = route(query) else {
            return Vec::new();
        };
        vec![Item {
            provider: ProviderId::Web,
            key: url.replace("{}", &encode(text)),
            title: format!("Search {site} for “{text}”"),
            subtitle: Some("Opens in your browser".to_string()),
            icon: Some(self.icon.clone()),
            score: 0,
            kind: Kind::Web,
        }]
    }

    fn activate(&self, item: &Item) -> Outcome {
        Outcome::Spawn(vec!["xdg-open".into(), item.key.clone()])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_query_searches_the_default_engine() {
        let item = Web::new().query("rust lifetimes").remove(0);
        assert_eq!(item.title, "Search Google for “rust lifetimes”");
        assert_eq!(item.key, "https://www.google.com/search?q=rust+lifetimes");
    }

    #[test]
    fn a_shortcut_picks_the_site_and_is_left_out_of_the_search() {
        let item = Web::new().query("gh libcosmic layer shell").remove(0);
        assert_eq!(
            item.key,
            "https://github.com/search?q=libcosmic+layer+shell"
        );
        let item = Web::new().query("YT lofi").remove(0);
        assert_eq!(
            item.key,
            "https://www.youtube.com/results?search_query=lofi"
        );
    }

    #[test]
    fn google_account_shortcuts_open_the_web_apps_search() {
        let key = |q: &str| Web::new().query(q).remove(0).key;
        assert_eq!(
            key("gmail invoice from ann"),
            "https://mail.google.com/mail/u/0/#search/invoice+from+ann"
        );
        assert_eq!(
            key("drive tax return 2026"),
            "https://drive.google.com/drive/search?q=tax+return+2026"
        );
        assert_eq!(
            key("cal dentist"),
            "https://calendar.google.com/calendar/u/0/r/search?q=dentist"
        );
        let item = Web::new().query("gmail café & co").remove(0);
        assert_eq!(item.title, "Search Gmail for “café & co”");
        assert_eq!(
            item.key,
            "https://mail.google.com/mail/u/0/#search/caf%C3%A9+%26+co"
        );
    }

    #[test]
    fn a_shortcut_alone_is_an_ordinary_query() {
        assert_eq!(
            Web::new().query("gh").remove(0).key,
            "https://www.google.com/search?q=gh"
        );
        assert_eq!(
            Web::new().query("gh ").remove(0).key,
            "https://www.google.com/search?q=gh"
        );
    }

    #[test]
    fn reserved_and_non_ascii_characters_are_encoded() {
        assert_eq!(
            encode("c++ & 100% café?"),
            "c%2B%2B+%26+100%25+caf%C3%A9%3F"
        );
    }

    #[test]
    fn enter_opens_the_url_in_the_browser() {
        let mut w = Web::new();
        let item = w.query("g x").remove(0);
        assert_eq!(
            w.activate(&item),
            Outcome::Spawn(vec![
                "xdg-open".into(),
                "https://www.google.com/search?q=x".into()
            ])
        );
    }

    #[test]
    fn a_blank_query_has_no_row() {
        assert!(Web::new().query("   ").is_empty());
    }
}
