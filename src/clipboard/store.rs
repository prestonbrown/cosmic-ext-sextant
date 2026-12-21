//! The clipboard history on disk: a private directory holding one blob file per
//! entry and an index of everything but the blobs. The index carries a text
//! preview, so listing and searching never read a blob.
//!
//! Layout (`$XDG_DATA_HOME/cosmic-ext-sextant/clipboard/`, mode 0700):
//!   index.tsv    one entry per line, oldest first, tab-separated
//!   <id>.blob    the entry's bytes in its stored MIME type
//! Everything written is mode 0600.

use std::collections::HashSet;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::mime::{self, Content};
use crate::ipc::log;

/// Unpinned entries kept, newest first.
pub const MAX_ENTRIES: usize = 500;
/// Unpinned entries older than this are dropped, until settings say otherwise.
pub const MAX_AGE_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// Unpinned entries beyond this many blob bytes are dropped, oldest first.
pub const MAX_TOTAL_BYTES: u64 = 1 << 30;
/// Characters of a text entry kept in the index for listing and search.
pub const PREVIEW_CHARS: usize = 300;

const INDEX: &str = "index.tsv";
const HEADER: &str = "sextant-clipboard-index 1";

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `$XDG_DATA_HOME/cosmic-ext-sextant/clipboard`, defaulting to `~/.local/share`.
pub fn default_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("cosmic-ext-sextant/clipboard")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: u64,
    /// Unix milliseconds of the latest copy of this content.
    pub time: i64,
    pub content: Content,
    pub mime: String,
    pub size: u64,
    pub pinned: bool,
    hash: u64,
    pub lines: u32,
    pub chars: u32,
    /// The first [`PREVIEW_CHARS`] characters of text, or "Image 1920×1080".
    pub preview: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Added {
    New(u64),
    /// The same content was already stored; it moved to the top.
    Moved(u64),
    /// Blank text.
    Ignored,
}

pub struct Store {
    dir: PathBuf,
    /// Oldest first.
    entries: Vec<Entry>,
    next_id: u64,
    /// Unpinned entries older than this are dropped; None keeps them.
    max_age_ms: Option<i64>,
}

/// FNV-1a over the kind and the bytes: stable across runs and Rust versions,
/// which `DefaultHasher` does not promise.
fn content_hash(content: Content, data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in std::iter::once(content.as_str().as_bytes()[0]).chain(data.iter().copied()) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

impl Entry {
    fn to_line(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{:016x}\t{}\t{}\t{}",
            self.id,
            self.time,
            self.content.as_str(),
            escape(&self.mime),
            self.size,
            u8::from(self.pinned),
            self.hash,
            self.lines,
            self.chars,
            escape(&self.preview),
        )
    }

    fn from_line(line: &str) -> Option<Entry> {
        let mut f = line.splitn(10, '\t');
        Some(Entry {
            id: f.next()?.parse().ok()?,
            time: f.next()?.parse().ok()?,
            content: Content::parse(f.next()?)?,
            mime: unescape(f.next()?),
            size: f.next()?.parse().ok()?,
            pinned: f.next()? == "1",
            hash: u64::from_str_radix(f.next()?, 16).ok()?,
            lines: f.next()?.parse().ok()?,
            chars: f.next()?.parse().ok()?,
            preview: unescape(f.next()?),
        })
    }
}

fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    // The mode above only applies to a new file and is cut by the umask.
    f.set_permissions(fs::Permissions::from_mode(0o600))?;
    f.write_all(data)?;
    f.sync_data()
}

impl Store {
    /// Opens (creating, mode 0700) the store at `dir`. Index lines whose blob is
    /// gone are dropped, and blobs the index doesn't list are deleted.
    pub fn open(dir: &Path) -> io::Result<Store> {
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        let mut entries = Vec::new();
        // Only an index read and understood in full can say which blobs are
        // leftovers; anything less keeps every blob.
        let mut clean = false;
        match fs::read_to_string(dir.join(INDEX)) {
            Ok(text) => {
                let mut lines = text.lines();
                clean = lines.next() == Some(HEADER);
                for line in lines {
                    match Entry::from_line(line) {
                        Some(e) if dir.join(blob_name(e.id)).is_file() => entries.push(e),
                        Some(_) => {}
                        None => clean = false,
                    }
                }
                if !clean {
                    log(&format!(
                        "clipboard: {} in {} is not fully readable; keeping every saved blob",
                        INDEX,
                        dir.display()
                    ));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => clean = true,
            Err(e) => log(&format!(
                "clipboard: cannot read {INDEX}: {e}; keeping every saved blob"
            )),
        }
        entries.sort_by_key(|e| (e.time, e.id));
        let known: HashSet<u64> = entries.iter().map(|e| e.id).collect();
        let newest_known = known.iter().copied().max().unwrap_or(0);
        let mut newest_blob = 0;
        if let Ok(rd) = fs::read_dir(dir) {
            for f in rd.flatten() {
                let name = f.file_name().to_string_lossy().into_owned();
                let Some(id) = name
                    .strip_suffix(".blob")
                    .and_then(|n| n.parse::<u64>().ok())
                else {
                    continue;
                };
                newest_blob = newest_blob.max(id);
                // A blob newer than every indexed entry was written by a copy
                // whose index update never happened.
                if clean && id > newest_known && !known.contains(&id) {
                    let _ = fs::remove_file(f.path());
                }
            }
        }
        // New ids start past every blob on disk, so none is ever overwritten.
        let next_id = newest_known.max(newest_blob) + 1;
        Ok(Store {
            dir: dir.to_path_buf(),
            entries,
            next_id,
            max_age_ms: Some(MAX_AGE_MS),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Newest first.
    pub fn newest_first(&self) -> Vec<Entry> {
        self.entries.iter().rev().cloned().collect()
    }

    pub fn get(&self, id: u64) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn read_blob(&self, id: u64) -> io::Result<Vec<u8>> {
        fs::read(self.dir.join(blob_name(id)))
    }

    /// Records `data` copied at `time` and prunes, then saves the index.
    pub fn add(
        &mut self,
        content: Content,
        mime: &str,
        data: &[u8],
        time: i64,
    ) -> io::Result<Added> {
        let added = self.add_unsaved(content, mime, data, time)?;
        if added != Added::Ignored {
            self.prune(time)?;
            self.save_index()?;
        }
        Ok(added)
    }

    /// Like [`add`](Self::add) for many entries with one prune and one index
    /// write at the end. Returns how many were new.
    pub fn add_many<I>(&mut self, items: I, now: i64) -> io::Result<usize>
    where
        I: IntoIterator<Item = (Content, String, Vec<u8>, i64, bool)>,
    {
        let mut fresh = 0;
        for (content, mime, data, time, pinned) in items {
            match self.add_unsaved(content, &mime, &data, time)? {
                Added::New(id) => {
                    fresh += 1;
                    if pinned {
                        self.set_pinned_unsaved(id, true);
                    }
                }
                Added::Moved(id) => {
                    if pinned {
                        self.set_pinned_unsaved(id, true);
                    }
                }
                Added::Ignored => {}
            }
        }
        self.prune(now)?;
        self.save_index()?;
        Ok(fresh)
    }

    fn add_unsaved(
        &mut self,
        content: Content,
        mime_type: &str,
        data: &[u8],
        time: i64,
    ) -> io::Result<Added> {
        let (lines, chars, preview) = match content {
            Content::Image => {
                let preview = match mime::png_size(data) {
                    Some((w, h)) => image_label(w, h),
                    None => "Image".to_string(),
                };
                (0, 0, preview)
            }
            Content::Text | Content::Files => {
                let text = String::from_utf8_lossy(data);
                if mime::is_blank(&text) {
                    return Ok(Added::Ignored);
                }
                let preview = text.chars().take(PREVIEW_CHARS).collect();
                (
                    text.lines().count() as u32,
                    text.chars().count() as u32,
                    preview,
                )
            }
        };
        let hash = content_hash(content, data);
        if let Some(e) = self
            .entries
            .iter_mut()
            .find(|e| e.hash == hash && e.content == content && e.size == data.len() as u64)
        {
            e.time = e.time.max(time);
            let id = e.id;
            self.entries.sort_by_key(|e| (e.time, e.id));
            return Ok(Added::Moved(id));
        }
        let id = self.next_id;
        self.next_id += 1;
        write_private(&self.dir.join(blob_name(id)), data)?;
        self.entries.push(Entry {
            id,
            time,
            content,
            mime: mime_type.to_string(),
            size: data.len() as u64,
            pinned: false,
            hash,
            lines,
            chars,
            preview,
        });
        self.entries.sort_by_key(|e| (e.time, e.id));
        Ok(Added::New(id))
    }

    /// Makes an existing entry the newest. False when it is gone.
    pub fn touch(&mut self, id: u64, time: i64) -> io::Result<bool> {
        let Some(e) = self.entries.iter_mut().find(|e| e.id == id) else {
            return Ok(false);
        };
        e.time = e.time.max(time);
        self.entries.sort_by_key(|e| (e.time, e.id));
        self.save_index()?;
        Ok(true)
    }

    pub fn set_pinned(&mut self, id: u64, pinned: bool) -> io::Result<()> {
        if self.set_pinned_unsaved(id, pinned) {
            self.save_index()?;
        }
        Ok(())
    }

    fn set_pinned_unsaved(&mut self, id: u64, pinned: bool) -> bool {
        match self.entries.iter_mut().find(|e| e.id == id) {
            Some(e) => {
                e.pinned = pinned;
                true
            }
            None => false,
        }
    }

    pub fn remove(&mut self, id: u64) -> io::Result<()> {
        self.entries.retain(|e| {
            if e.id == id {
                let _ = fs::remove_file(self.dir.join(blob_name(id)));
            }
            e.id != id
        });
        self.save_index()
    }

    /// Deletes every entry, pinned ones too unless `keep_pinned`.
    pub fn clear(&mut self, keep_pinned: bool) -> io::Result<()> {
        let dir = self.dir.clone();
        self.entries.retain(|e| {
            let keep = keep_pinned && e.pinned;
            if !keep {
                let _ = fs::remove_file(dir.join(blob_name(e.id)));
            }
            keep
        });
        self.save_index()
    }

    /// Changes how long unpinned entries are kept and applies it now.
    pub fn set_max_age(&mut self, max_age_ms: Option<i64>, now: i64) -> io::Result<()> {
        self.max_age_ms = max_age_ms;
        self.expire(now)
    }

    /// Applies the age limit at start, before any new copy does.
    pub fn expire(&mut self, now: i64) -> io::Result<()> {
        let before = self.entries.len();
        self.prune(now)?;
        if self.entries.len() != before {
            self.save_index()?;
        }
        Ok(())
    }

    /// Drops unpinned entries past the age, count and size limits.
    fn prune(&mut self, now: i64) -> io::Result<()> {
        let dir = self.dir.clone();
        let max_age = self.max_age_ms;
        let gone = |e: &Entry| {
            let _ = fs::remove_file(dir.join(blob_name(e.id)));
        };
        self.entries.retain(|e| {
            let keep = e.pinned || max_age.is_none_or(|max| now - e.time <= max);
            if !keep {
                gone(e);
            }
            keep
        });
        let mut unpinned = self.entries.iter().filter(|e| !e.pinned).count();
        let mut bytes: u64 = self
            .entries
            .iter()
            .filter(|e| !e.pinned)
            .map(|e| e.size)
            .sum();
        // Oldest first, so the entries to drop come off the front.
        let mut drop_ids = HashSet::new();
        for e in self.entries.iter().filter(|e| !e.pinned) {
            if unpinned <= MAX_ENTRIES && bytes <= MAX_TOTAL_BYTES {
                break;
            }
            drop_ids.insert(e.id);
            unpinned -= 1;
            bytes -= e.size;
        }
        self.entries.retain(|e| {
            let drop = drop_ids.contains(&e.id);
            if drop {
                gone(e);
            }
            !drop
        });
        Ok(())
    }

    fn save_index(&self) -> io::Result<()> {
        let mut text = String::from(HEADER);
        text.push('\n');
        for e in &self.entries {
            text.push_str(&e.to_line());
            text.push('\n');
        }
        let tmp = self.dir.join("index.tmp");
        write_private(&tmp, text.as_bytes())?;
        fs::rename(tmp, self.dir.join(INDEX))
    }
}

/// The preview text of an image `w`×`h`.
fn image_label(w: u32, h: u32) -> String {
    format!("Image {w}×{h}")
}

impl Entry {
    /// The pixel size an image entry was copied at, when its header gave one.
    pub fn image_size(&self) -> Option<(u32, u32)> {
        let (w, h) = self.preview.strip_prefix("Image ")?.split_once('×')?;
        Some((w.parse().ok()?, h.parse().ok()?))
    }
}

pub fn blob_name(id: u64) -> String {
    format!("{id}.blob")
}

#[cfg(test)]
mod tests {
    use super::super::mime::tests::TINY_PNG;
    use super::*;

    const DAY: i64 = 24 * 60 * 60 * 1000;
    const T0: i64 = 1_800_000_000_000;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sextant-clip-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn mode(p: &Path) -> u32 {
        fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn entries_survive_a_reopen_with_bytes_and_metadata() {
        let dir = scratch("roundtrip");
        let mut s = Store::open(&dir).unwrap();
        let a = s
            .add(Content::Text, "text/plain", b"alpha\n\tbeta \\ gamma", T0)
            .unwrap();
        let b = s
            .add(Content::Image, "image/png", TINY_PNG, T0 + 10)
            .unwrap();
        assert!(matches!((a, b), (Added::New(1), Added::New(2))));
        drop(s);

        let s = Store::open(&dir).unwrap();
        let all = s.newest_first();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].preview, "Image 3×2");
        assert_eq!(all[0].content, Content::Image);
        assert_eq!(s.read_blob(2).unwrap(), TINY_PNG);
        assert_eq!(all[1].preview, "alpha\n\tbeta \\ gamma");
        assert_eq!((all[1].lines, all[1].chars), (2, 19));
        assert_eq!(all[1].mime, "text/plain");
        assert_eq!(s.read_blob(1).unwrap(), b"alpha\n\tbeta \\ gamma");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_directory_is_private_and_so_is_every_file() {
        let dir = scratch("modes");
        let mut s = Store::open(&dir).unwrap();
        s.add(Content::Text, "text/plain", b"secret-ish", T0)
            .unwrap();
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("1.blob")), 0o600);
        assert_eq!(mode(&dir.join("index.tsv")), 0o600);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_looser_existing_directory_is_tightened() {
        let dir = scratch("loose");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        Store::open(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_same_content_moves_to_the_top_instead_of_repeating() {
        let dir = scratch("dup");
        let mut s = Store::open(&dir).unwrap();
        s.add(Content::Text, "text/plain", b"one", T0).unwrap();
        s.add(Content::Text, "text/plain", b"two", T0 + 1).unwrap();
        let again = s.add(Content::Text, "text/plain", b"one", T0 + 2).unwrap();
        assert_eq!(again, Added::Moved(1));
        let all = s.newest_first();
        assert_eq!(
            all.iter().map(|e| e.preview.as_str()).collect::<Vec<_>>(),
            ["one", "two"]
        );
        assert_eq!(all[0].time, T0 + 2);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn text_and_an_image_with_the_same_bytes_are_different_entries() {
        let dir = scratch("kinds");
        let mut s = Store::open(&dir).unwrap();
        s.add(Content::Text, "text/plain", b"same", T0).unwrap();
        let b = s.add(Content::Image, "image/png", b"same", T0 + 1).unwrap();
        assert_eq!(b, Added::New(2));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn blank_text_is_not_recorded() {
        let dir = scratch("blank");
        let mut s = Store::open(&dir).unwrap();
        assert_eq!(
            s.add(Content::Text, "text/plain", b" \n\t", T0).unwrap(),
            Added::Ignored
        );
        assert_eq!(s.len(), 0);
        assert!(!dir.join("1.blob").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_501st_entry_pushes_out_the_oldest() {
        let dir = scratch("count");
        let mut s = Store::open(&dir).unwrap();
        for i in 0..501 {
            s.add(
                Content::Text,
                "text/plain",
                format!("entry {i}").as_bytes(),
                T0 + i,
            )
            .unwrap();
        }
        assert_eq!(s.len(), 500);
        let all = s.newest_first();
        assert_eq!(all.first().unwrap().preview, "entry 500");
        assert_eq!(all.last().unwrap().preview, "entry 1");
        assert!(
            !dir.join("1.blob").exists(),
            "the pruned entry's blob is deleted"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_entry_older_than_30_days_is_pruned_but_a_pinned_one_is_not() {
        let dir = scratch("age");
        let mut s = Store::open(&dir).unwrap();
        s.add(Content::Text, "text/plain", b"old", T0).unwrap();
        s.add(Content::Text, "text/plain", b"old pinned", T0 + 1)
            .unwrap();
        s.set_pinned(2, true).unwrap();
        s.add(Content::Text, "text/plain", b"edge", T0 + 5 * DAY)
            .unwrap();
        // Now is exactly 30 days after "edge" and 35 after the others.
        s.add(Content::Text, "text/plain", b"new", T0 + 35 * DAY)
            .unwrap();
        let previews: Vec<_> = s.newest_first().into_iter().map(|e| e.preview).collect();
        assert_eq!(previews, ["new", "edge", "old pinned"]);
        // One millisecond later "edge" is past 30 days.
        s.add(Content::Text, "text/plain", b"newer", T0 + 35 * DAY + 1)
            .unwrap();
        let previews: Vec<_> = s.newest_first().into_iter().map(|e| e.preview).collect();
        assert_eq!(previews, ["newer", "new", "old pinned"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_shorter_retention_prunes_at_once_and_none_keeps_everything() {
        let dir = scratch("retention");
        let mut s = Store::open(&dir).unwrap();
        s.add(Content::Text, "text/plain", b"ancient", T0).unwrap();
        s.add(Content::Text, "text/plain", b"pinned", T0 + 1)
            .unwrap();
        s.set_pinned(2, true).unwrap();
        s.add(Content::Text, "text/plain", b"last week", T0 + 21 * DAY)
            .unwrap();
        s.add(Content::Text, "text/plain", b"today", T0 + 28 * DAY)
            .unwrap();
        let now = T0 + 28 * DAY;
        assert_eq!(s.len(), 4, "all within the default 30 days");
        s.set_max_age(Some(7 * DAY), now).unwrap();
        let previews: Vec<_> = s.newest_first().into_iter().map(|e| e.preview).collect();
        assert_eq!(previews, ["today", "last week", "pinned"]);
        s.set_max_age(Some(DAY), now).unwrap();
        assert_eq!(s.len(), 2, "the pinned entry and today's");
        // Forever: nothing is old enough.
        s.set_max_age(None, now).unwrap();
        s.add(Content::Text, "text/plain", b"much later", now + 400 * DAY)
            .unwrap();
        assert_eq!(s.len(), 3);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn pinned_entries_survive_the_count_limit_and_do_not_count_against_it() {
        let dir = scratch("pincount");
        let mut s = Store::open(&dir).unwrap();
        s.add(Content::Text, "text/plain", b"keeper", T0).unwrap();
        s.set_pinned(1, true).unwrap();
        for i in 0..501 {
            s.add(
                Content::Text,
                "text/plain",
                format!("e{i}").as_bytes(),
                T0 + 1 + i,
            )
            .unwrap();
        }
        assert_eq!(s.len(), 501);
        assert!(s.get(1).is_some());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn clear_keeps_pinned_only_when_asked() {
        let dir = scratch("clear");
        let mut s = Store::open(&dir).unwrap();
        s.add(Content::Text, "text/plain", b"a", T0).unwrap();
        s.add(Content::Text, "text/plain", b"b", T0 + 1).unwrap();
        s.set_pinned(1, true).unwrap();
        s.clear(true).unwrap();
        assert_eq!(s.newest_first().len(), 1);
        s.clear(false).unwrap();
        assert_eq!(s.len(), 0);
        let blobs = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|f| f.file_name().to_string_lossy().ends_with(".blob"))
            .count();
        assert_eq!(blobs, 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn open_repairs_a_crash_between_blob_and_index() {
        let dir = scratch("repair");
        let mut s = Store::open(&dir).unwrap();
        s.add(Content::Text, "text/plain", b"kept", T0).unwrap();
        s.add(Content::Text, "text/plain", b"lost blob", T0 + 1)
            .unwrap();
        drop(s);
        fs::remove_file(dir.join("2.blob")).unwrap();
        fs::write(dir.join("9.blob"), b"orphan").unwrap();
        let s = Store::open(&dir).unwrap();
        assert_eq!(
            s.newest_first().iter().map(|e| e.id).collect::<Vec<_>>(),
            [1]
        );
        assert!(!dir.join("9.blob").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    fn reopen_with_index(tag: &str, index: impl Fn(&str) -> String) -> PathBuf {
        let dir = scratch(tag);
        let mut s = Store::open(&dir).unwrap();
        s.add(Content::Text, "text/plain", b"one", T0).unwrap();
        s.add(Content::Text, "text/plain", b"two", T0 + 1).unwrap();
        s.set_pinned(1, true).unwrap();
        drop(s);
        let text = fs::read_to_string(dir.join(INDEX)).unwrap();
        fs::write(dir.join(INDEX), index(&text)).unwrap();
        let mut s = Store::open(&dir).unwrap();
        assert!(dir.join("1.blob").exists() && dir.join("2.blob").exists());
        // A new copy must not reuse a kept blob's id.
        assert!(matches!(
            s.add(Content::Text, "text/plain", b"three", T0 + 2)
                .unwrap(),
            Added::New(3)
        ));
        dir
    }

    #[test]
    fn an_index_from_another_format_keeps_every_blob() {
        let dir = reopen_with_index("newer", |t| {
            // A later format: a new header and a new first column.
            let mut out = String::from("sextant-clipboard-index 2\n");
            for line in t.lines().skip(1) {
                out.push_str(&format!("v2\t{line}\n"));
            }
            out
        });
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn damaged_index_lines_keep_every_blob() {
        let dir = reopen_with_index("badline", |t| {
            // The right header over damaged lines.
            let mut lines = t.lines();
            let mut out = format!("{}\n", lines.next().unwrap());
            for line in lines {
                out.push_str(&format!("{}\n", line.replace('\t', " ")));
            }
            out
        });
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn expired_entries_go_at_start_not_only_at_the_next_copy() {
        let dir = scratch("expire");
        let mut s = Store::open(&dir).unwrap();
        s.add(Content::Text, "text/plain", b"old", T0).unwrap();
        s.add(Content::Text, "text/plain", b"recent", T0 + 25 * DAY)
            .unwrap();
        drop(s);
        let mut s = Store::open(&dir).unwrap();
        s.expire(T0 + 31 * DAY).unwrap();
        drop(s);
        let s = Store::open(&dir).unwrap();
        let left: Vec<_> = s.newest_first().iter().map(|e| e.preview.clone()).collect();
        assert_eq!(left, ["recent"]);
        assert!(!dir.join("1.blob").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_touched_entry_becomes_the_newest() {
        let dir = scratch("touch");
        let mut s = Store::open(&dir).unwrap();
        s.add(Content::Text, "text/plain", b"a", T0).unwrap();
        s.add(Content::Text, "text/plain", b"b", T0 + 1).unwrap();
        assert!(s.touch(1, T0 + 9).unwrap());
        assert!(!s.touch(77, T0 + 9).unwrap());
        assert_eq!(s.newest_first()[0].id, 1);
        fs::remove_dir_all(&dir).unwrap();
    }
}
