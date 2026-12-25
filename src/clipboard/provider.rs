//! The launcher side: lists and searches the history snapshot the watcher
//! publishes, and asks the watcher to put an entry back on Enter.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use cosmic::widget::icon;

use super::kit::import;
use super::kit::mime::Content;
use super::kit::store::{self, Entry, now_ms};
use super::kit::watch::{self, Cmd, Handle, Shared};
use crate::fuzzy::Fuzzy;
use crate::ipc::log;
use crate::providers::{Item, Kind, Outcome, Preview, Provider, ProviderId};
use crate::thumbnails::within_cap;

/// Rows returned for a query.
const MAX_ROWS: usize = 50;
/// Longest title, in characters.
const TITLE_CHARS: usize = 80;
/// Match score of the newest row; each older row scores one less, so recency
/// orders the matches.
const TOP_SCORE: u32 = 10_000;
/// What an image row matches besides its dimensions.
const IMAGE_WORDS: &str = "image png screenshot picture";

pub struct Clipboard {
    /// The store's folder, where an image entry's PNG lives.
    dir: PathBuf,
    handle: Option<Handle>,
    shared: Option<Arc<Mutex<Shared>>>,
    /// Newest first.
    snapshot: Vec<Entry>,
    version: u64,
    fuzzy: Fuzzy,
}

impl Clipboard {
    /// Starts the watcher on the default store. Without data control the
    /// provider still lists what was recorded earlier.
    pub fn start() -> Clipboard {
        Clipboard::start_in(store::default_dir())
    }

    pub fn start_in(dir: PathBuf) -> Clipboard {
        match watch::spawn(dir.clone()) {
            Ok(h) => Clipboard {
                dir,
                shared: Some(h.shared.clone()),
                handle: Some(h),
                snapshot: Vec::new(),
                version: 0,
                fuzzy: Fuzzy::default(),
            },
            Err(e) => {
                log(&format!("clipboard history unavailable: {e}"));
                Clipboard::with_entries(Vec::new())
            }
        }
    }

    fn with_entries(newest_first: Vec<Entry>) -> Clipboard {
        Clipboard {
            dir: PathBuf::new(),
            handle: None,
            shared: None,
            snapshot: newest_first,
            version: 0,
            fuzzy: Fuzzy::default(),
        }
    }

    /// Imports the clipboard applet's history once, in the background; a no-op
    /// when it was imported before or the applet's database is not there.
    /// `SEXTANT_NO_IMPORT=1` skips it: test runs of the service use the real
    /// home folder and must never read the user's real clipboard history.
    pub fn import_applet_once(&self) {
        if std::env::var_os("SEXTANT_NO_IMPORT").is_some_and(|v| v == "1") {
            return;
        }
        let (Some(h), Some(db)) = (&self.handle, import::find_applet_db()) else {
            return;
        };
        h.send(Cmd::Import(db));
    }

    /// The handle the app pins, deletes and clears through.
    pub fn controls(&self) -> Controls {
        Controls {
            handle: self.handle.clone(),
        }
    }
}

/// Changes to the history from outside the provider: keys on a selected row,
/// the clear action.
#[derive(Clone)]
pub struct Controls {
    handle: Option<Handle>,
}

impl Controls {
    pub fn pin(&self, key: &str, pinned: bool) {
        if let (Some(h), Some(id)) = (&self.handle, id_of(key)) {
            h.send(Cmd::Pin(id, pinned));
        }
    }

    /// Whether the history still holds the entry `key`; true when it cannot tell.
    pub fn has(&self, key: &str) -> bool {
        let (Some(h), Some(id)) = (&self.handle, id_of(key)) else {
            return true;
        };
        h.shared
            .lock()
            .map_or(true, |s| s.entries.iter().any(|e| e.id == id))
    }

    /// When the entry `key` was last copied; none when it is gone.
    pub fn time_of(&self, key: &str) -> Option<i64> {
        let id = id_of(key)?;
        let shared = self.handle.as_ref()?.shared.lock().ok()?;
        shared.entries.iter().find(|e| e.id == id).map(|e| e.time)
    }

    /// The entries "clear" removes, as (key, time): all that are not pinned.
    pub fn unpinned(&self) -> Vec<(String, i64)> {
        let Some(Ok(shared)) = self.handle.as_ref().map(|h| h.shared.lock()) else {
            return Vec::new();
        };
        let unpinned = shared.entries.iter().filter(|e| !e.pinned);
        unpinned
            .map(|e| (format!("clip:{}", e.id), e.time))
            .collect()
    }

    pub fn delete(&self, key: &str) {
        if let (Some(h), Some(id)) = (&self.handle, id_of(key)) {
            h.send(Cmd::Delete(id));
        }
    }

    /// How long unpinned entries are kept (None: forever).
    pub fn set_retention(&self, max_age_ms: Option<i64>) {
        if let Some(h) = &self.handle {
            h.send(Cmd::Retention { max_age_ms });
        }
    }

    /// Whether new copies are recorded.
    pub fn set_recording(&self, on: bool) {
        if let Some(h) = &self.handle {
            h.send(Cmd::Recording(on));
        }
    }
}

impl Clipboard {
    /// Copies the watcher's list if it changed. A lock held by the watcher at
    /// this instant means one keystroke searches the previous list.
    fn refresh(&mut self) {
        let Some(shared) = &self.shared else { return };
        if let Ok(s) = shared.try_lock()
            && s.version != self.version
        {
            self.snapshot = s.entries.clone();
            self.version = s.version;
        }
    }

    fn items(&mut self, query: &str, now: i64) -> Vec<Item> {
        let q = self.fuzzy.prepare(query);
        let mut out = Vec::new();
        for (rank, e) in self.snapshot.iter().enumerate() {
            if out.len() == MAX_ROWS {
                break;
            }
            if q.is_none() && !query.trim().is_empty() {
                break;
            }
            if let Some(q) = &q {
                let hay = match e.content {
                    Content::Image => format!("{} {IMAGE_WORDS}", e.preview),
                    _ => e.preview.clone(),
                };
                if self.fuzzy.score(q, &hay).is_none() {
                    continue;
                }
            }
            out.push(item(e, TOP_SCORE.saturating_sub(rank as u32), now));
        }
        out
    }
}

impl Provider for Clipboard {
    fn id(&self) -> ProviderId {
        ProviderId::Clipboard
    }

    fn query(&mut self, query: &str) -> Vec<Item> {
        self.refresh();
        self.items(query, now_ms())
    }

    fn activate(&self, item: &Item) -> Outcome {
        match (&self.handle, id_of(&item.key)) {
            (Some(h), Some(id)) => {
                h.send(Cmd::Restore(id));
                Outcome::Done
            }
            _ => Outcome::Nothing,
        }
    }

    /// The entry's stored text: its first line as the title, the next ones
    /// as the body. Images keep the row's title, show no text and name their PNG.
    fn preview(&self, item: &Item) -> Preview {
        let Some(e) = id_of(&item.key).and_then(|id| self.snapshot.iter().find(|e| e.id == id))
        else {
            return Preview::default();
        };
        let mut lines = match e.content {
            Content::Text => excerpt(&e.preview),
            Content::Files => uris(&e.preview)
                .map(file_path)
                .take(1 + crate::layout::PANE_BODY_LINES)
                .collect(),
            Content::Image => Vec::new(),
        };
        let title = (!lines.is_empty()).then(|| lines.remove(0).trim().to_string());
        Preview {
            title,
            description: item.subtitle.clone(),
            body: lines,
            facts: vec![("Type".to_string(), media_type(&e.mime).to_string())],
            // An image over the decode cap gets no picture, so no box is reserved for it.
            picture_source: (e.content == Content::Image
                && e.image_size().is_none_or(|(w, h)| within_cap(w, h)))
            .then(|| self.dir.join(store::blob_name(e.id))),
            ..Preview::default()
        }
    }
}

/// A MIME type without its parameters: `text/plain;charset=utf-8` is `text/plain`.
fn media_type(mime: &str) -> &str {
    mime.split(';').next().unwrap_or(mime).trim()
}

/// The first lines of an entry's text, blank lines dropped, each trimmed at
/// the end: a title line and up to the pane's body lines.
fn excerpt(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .take(1 + crate::layout::PANE_BODY_LINES)
        .map(str::to_string)
        .collect()
}

fn id_of(key: &str) -> Option<u64> {
    key.strip_prefix("clip:")?.parse().ok()
}

/// How a pinned entry's subtitle starts.
const PINNED: &str = "Pinned · ";

/// Whether a clipboard row is pinned, and the same row with that flipped, for
/// showing a pin at once while the watcher stores it.
pub fn is_pinned(item: &Item) -> bool {
    item.subtitle
        .as_deref()
        .is_some_and(|s| s.starts_with(PINNED))
}

pub fn with_pin(item: &Item, pinned: bool) -> Item {
    let rest = item.subtitle.as_deref().unwrap_or("");
    let rest = rest.strip_prefix(PINNED).unwrap_or(rest);
    Item {
        subtitle: Some(if pinned {
            format!("{PINNED}{rest}")
        } else {
            rest.to_string()
        }),
        ..item.clone()
    }
}

fn item(e: &Entry, score: u32, now: i64) -> Item {
    let (icon_name, kind_note) = match e.content {
        Content::Text => ("edit-paste", lines_note(e)),
        Content::Image => ("image-x-generic", format_bytes(e.size)),
        Content::Files => ("folder", files_note(e)),
    };
    let pinned = if e.pinned { PINNED } else { "" };
    Item {
        provider: ProviderId::Clipboard,
        key: format!("clip:{}", e.id),
        title: title(e),
        subtitle: Some(format!("{pinned}Copied {} · {kind_note}", ago(now, e.time))),
        icon: Some(icon::from_name(icon_name).size(32).handle()),
        score,
        kind: Kind::Clip,
    }
}

fn lines_note(e: &Entry) -> String {
    match e.lines {
        0 | 1 => plural(e.chars, "character"),
        n => plural(n, "line"),
    }
}

fn files_note(e: &Entry) -> String {
    plural(uris(&e.preview).count() as u32, "file")
}

fn plural(n: u32, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

pub fn format_bytes(n: u64) -> String {
    match n {
        0..=1023 => format!("{n} B"),
        1024..=1_048_575 => format!("{} KB", n / 1024),
        _ => format!("{:.1} MB", n as f64 / 1_048_576.0),
    }
}

/// "just now", "5 min ago", "3 h ago", "2 d ago".
pub fn ago(now: i64, then: i64) -> String {
    let secs = ((now - then) / 1000).max(0);
    match secs {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => format!("{} h ago", secs / 3600),
        _ => format!("{} d ago", secs / 86_400),
    }
}

/// A copied file's path, from its `file://` URI.
fn file_path(uri: &str) -> String {
    percent_decode(uri.strip_prefix("file://").unwrap_or(uri))
}

fn uris(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(v) = std::str::from_utf8(&b[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The row's title: the first non-blank line, trimmed to [`TITLE_CHARS`], with
/// a mark when there is more.
fn title(e: &Entry) -> String {
    let (first, more) = match e.content {
        Content::Image => return e.preview.clone(),
        Content::Text => (
            e.preview
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or_default()
                .to_string(),
            if e.lines > 1 {
                " ⏎".to_string()
            } else {
                String::new()
            },
        ),
        Content::Files => {
            let path = uris(&e.preview).next().map(file_path).unwrap_or_default();
            let n = uris(&e.preview).count();
            (
                path,
                if n > 1 {
                    format!(" +{} more", n - 1)
                } else {
                    String::new()
                },
            )
        }
    };
    let mut t: String = first.chars().take(TITLE_CHARS).collect();
    if first.chars().count() > TITLE_CHARS {
        t.push('…');
    }
    t + &more
}

#[cfg(test)]
mod tests {
    use super::super::kit::mime::tests::TINY_PNG;
    use super::super::kit::store::Store;
    use super::*;

    const T0: i64 = 1_800_000_000_000;
    const MIN: i64 = 60_000;

    fn clipboard(tag: &str, items: &[(Content, &str, &[u8], i64)]) -> Clipboard {
        let dir = std::env::temp_dir().join(format!("sextant-prov-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = Store::open(&dir).unwrap();
        for (c, m, d, t) in items {
            s.add(*c, m, d, *t).unwrap();
        }
        let all = s.newest_first();
        std::fs::remove_dir_all(&dir).unwrap();
        Clipboard::with_entries(all)
    }

    fn text(s: &str, t: i64) -> (Content, &str, &[u8], i64) {
        (Content::Text, "text/plain", s.as_bytes(), t)
    }

    fn titles(items: &[Item]) -> Vec<&str> {
        items.iter().map(|i| i.title.as_str()).collect()
    }

    #[test]
    fn copied_text_is_matched_strictly() {
        let mut c = clipboard("strict", &[text("firefox", T0)]);
        assert_eq!(c.items("firefox", T0).len(), 1);
        assert!(c.items("firefix", T0).is_empty());
    }

    #[test]
    fn the_pane_shows_a_text_entry_line_by_line_and_an_image_without_text() {
        let mut c = clipboard(
            "pane",
            &[
                text("first line\n\n  second   \nthird", T0),
                (Content::Image, "image/png", TINY_PNG, T0 + 1),
            ],
        );
        let rows = c.items("", T0 + 2);
        c.dir = PathBuf::from("/store");
        let image = c.preview(&rows[0]);
        // The image has no text, and names the stored PNG the pane decodes.
        assert_eq!(image.picture_source, Some(PathBuf::from("/store/2.blob")));
        assert!(image.body.is_empty());
        assert_eq!(image.title, None);
        assert_eq!(image.facts[0].1, "image/png");
        let text = c.preview(&rows[1]);
        assert_eq!(media_type("text/plain;charset=utf-8"), "text/plain");
        // The row's title carries a marker for more lines; the pane's is the bare first line.
        assert_ne!(rows[1].title, "first line");
        assert_eq!(text.title.as_deref(), Some("first line"));
        assert_eq!(text.body, ["  second", "third"]);
        assert_eq!(text.picture_source, None);
    }

    #[test]
    fn an_image_over_the_decode_cap_gets_no_picture_box() {
        // Only the header is read at copy time: 30000x30000 and 6000x6000 RGBA claims.
        fn header(w: u32, h: u32) -> Vec<u8> {
            let mut d = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
            d.extend_from_slice(&w.to_be_bytes());
            d.extend_from_slice(&h.to_be_bytes());
            d.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
            d
        }
        let (huge, ok) = (header(30_000, 30_000), header(6000, 6000));
        let mut c = clipboard(
            "cap",
            &[
                (Content::Image, "image/png", &huge, T0),
                (Content::Image, "image/png", &ok, T0 + 1),
            ],
        );
        c.dir = PathBuf::from("/store");
        let rows = c.items("", T0 + 2);
        assert_eq!(rows[0].title, "Image 6000×6000");
        assert!(c.preview(&rows[0]).picture_source.is_some());
        assert_eq!(rows[1].title, "Image 30000×30000");
        assert_eq!(c.preview(&rows[1]).picture_source, None);
    }

    #[test]
    fn the_pane_lists_copied_files_as_paths() {
        let mut c = clipboard(
            "pane-files",
            &[(
                Content::Files,
                "text/uri-list",
                b"file:///home/a/My%20Doc.txt\nfile:///b.txt\nfile:///c.txt\n",
                T0,
            )],
        );
        let row = c.items("", T0).remove(0);
        let p = c.preview(&row);
        assert_eq!(p.title.as_deref(), Some("/home/a/My Doc.txt"));
        assert_eq!(p.body, ["/b.txt", "/c.txt"]);
    }

    #[test]
    fn a_long_entry_shows_only_its_first_lines() {
        let long: String = (0..30).map(|i| format!("line {i}\n")).collect();
        let mut c = clipboard("long-preview", &[text(&long, T0)]);
        let row = c.items("", T0).remove(0);
        let p = c.preview(&row);
        assert_eq!(p.title.as_deref(), Some("line 0"));
        assert_eq!(p.body.len(), crate::layout::PANE_BODY_LINES);
        assert_eq!(p.body[0], "line 1");
    }

    #[test]
    fn an_empty_query_lists_the_newest_first_up_to_fifty() {
        let rows: Vec<String> = (0..60).map(|i| format!("row {i}")).collect();
        let items: Vec<_> = rows
            .iter()
            .enumerate()
            .map(|(i, r)| text(r, T0 + i as i64))
            .collect();
        let mut c = clipboard("empty", &items);
        let got = c.items("", T0 + 100);
        assert_eq!(got.len(), 50);
        assert_eq!(got[0].title, "row 59");
        assert_eq!(got[49].title, "row 10");
        assert!(got.windows(2).all(|w| w[0].score > w[1].score));
    }

    #[test]
    fn matches_come_most_recent_first_whatever_their_fuzzy_score() {
        let mut c = clipboard(
            "rank",
            &[
                text("meeting notes", T0),
                text("a meeting", T0 + 1),
                text("unrelated", T0 + 2),
                text("meet", T0 + 3),
            ],
        );
        assert_eq!(
            titles(&c.items("meet", T0 + 9)),
            ["meet", "a meeting", "meeting notes"]
        );
        assert!(c.items("zzzz", T0 + 9).is_empty());
    }

    #[test]
    fn an_image_matches_image_png_and_screenshot_but_not_other_words() {
        let mut c = clipboard(
            "img",
            &[
                (Content::Image, "image/png", TINY_PNG, T0),
                text("hello", T0 + 1),
            ],
        );
        for q in ["image", "png", "screenshot"] {
            assert_eq!(titles(&c.items(q, T0 + 9)), ["Image 3×2"], "{q}");
        }
        assert_eq!(titles(&c.items("hello", T0 + 9)), ["hello"]);
    }

    #[test]
    fn rows_say_what_was_copied_and_how_long_ago() {
        let mut c = clipboard(
            "rows",
            &[
                text("first line\nsecond\nthird", T0),
                text("one liner", T0 + 1),
                (
                    Content::Files,
                    "text/uri-list",
                    b"file:///home/a/My%20Doc.txt\nfile:///b.txt\n",
                    T0 + 2,
                ),
                (Content::Image, "image/png", TINY_PNG, T0 + 3),
            ],
        );
        let got = c.items("", T0 + 3 + 5 * MIN);
        assert_eq!(
            titles(&got),
            [
                "Image 3×2",
                "/home/a/My Doc.txt +1 more",
                "one liner",
                "first line ⏎"
            ]
        );
        let subs: Vec<_> = got.iter().map(|i| i.subtitle.clone().unwrap()).collect();
        assert_eq!(
            subs,
            [
                "Copied 5 min ago · 73 B",
                "Copied 5 min ago · 2 files",
                "Copied 5 min ago · 9 characters",
                "Copied 5 min ago · 3 lines",
            ]
        );
        assert_eq!(got[2].key, "clip:2");
        assert!(
            got.iter()
                .all(|i| i.kind == Kind::Clip && i.provider == ProviderId::Clipboard)
        );
    }

    #[test]
    fn a_long_title_is_cut_and_a_pinned_row_says_so() {
        let long = "x".repeat(100);
        let mut c = clipboard("long", &[text(&long, T0)]);
        let got = c.items("", T0);
        assert_eq!(got[0].title, format!("{}…", "x".repeat(80)));
        c.snapshot[0].pinned = true;
        assert!(
            c.items("", T0)[0]
                .subtitle
                .as_ref()
                .unwrap()
                .starts_with("Pinned · Copied just now")
        );
    }

    #[test]
    fn ages_read_naturally() {
        let at = |secs: i64| ago(T0 + secs * 1000, T0);
        assert_eq!(at(0), "just now");
        assert_eq!(at(59), "just now");
        assert_eq!(at(60), "1 min ago");
        assert_eq!(at(3599), "59 min ago");
        assert_eq!(at(3600), "1 h ago");
        assert_eq!(at(86_400), "1 d ago");
        assert_eq!(at(-30), "just now");
    }

    #[test]
    fn activating_a_row_without_a_watcher_does_nothing() {
        let mut c = clipboard("act", &[text("a", T0)]);
        let it = c.items("", T0).remove(0);
        assert_eq!(c.activate(&it), Outcome::Nothing);
    }

    #[test]
    fn five_hundred_entries_search_in_a_few_milliseconds() {
        let rows: Vec<String> = (0..500)
            .map(|i| format!("{i} the quick brown fox jumps over the lazy dog and keeps running across the field"))
            .collect();
        let items: Vec<_> = rows
            .iter()
            .enumerate()
            .map(|(i, r)| text(r, T0 + i as i64))
            .collect();
        let mut c = clipboard("perf", &items);
        let start = std::time::Instant::now();
        let n = (0..20)
            .map(|_| c.items("lazy fld", T0 + 1000).len())
            .sum::<usize>();
        let per = start.elapsed() / 20;
        eprintln!("500-entry search: {per:?} per query, {} rows", n / 20);
        assert!(per < std::time::Duration::from_millis(50), "{per:?}");
    }
}
