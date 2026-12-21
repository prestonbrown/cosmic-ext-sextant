//! Recently used files, from the freedesktop list GTK apps keep in
//! `recently-used.xbel`. Shown when the search box is empty.
//!
//! The parser keeps whatever entries it can read: a truncated or damaged
//! file yields the entries before the damage, never an error.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Read;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use chrono::DateTime;

/// Files the list shows at most.
pub const SHOWN: usize = 10;
/// Entries whose files are checked on disk at most, so a list full of deleted
/// files cannot make the check long.
const CHECKED: usize = 300;
/// Bytes of the list read; GTK keeps a few hundred KB.
const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// One list entry: the file and when it was last used (Unix seconds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub used: i64,
}

/// `$XDG_DATA_HOME/recently-used.xbel`, or the one under `~/.local/share`.
pub fn list_path() -> Option<PathBuf> {
    list_path_in(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME"))
}

fn list_path_in(xdg_data_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let data = match xdg_data_home.filter(|d| !d.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => PathBuf::from(home?).join(".local/share"),
    };
    Some(data.join("recently-used.xbel"))
}

/// Mount points whose files must not be stat'ed: a stat on a network share,
/// an automount or a FUSE mount can block for as long as the server is down.
/// `mountinfo` is the text of `/proc/self/mountinfo`.
pub fn remote_mounts(mountinfo: &str) -> Vec<PathBuf> {
    mountinfo
        .lines()
        .filter_map(|line| {
            let (before, after) = line.split_once(" - ")?;
            let fstype = after.split_whitespace().next()?;
            let remote = fstype == "autofs"
                || fstype.starts_with("nfs")
                || fstype.starts_with("fuse")
                || matches!(
                    fstype,
                    "cifs" | "smb3" | "smbfs" | "9p" | "ceph" | "afs" | "davfs"
                );
            let point = before.split_whitespace().nth(4)?;
            remote.then(|| PathBuf::from(OsString::from_vec(unescape_mount(point))))
        })
        .collect()
}

/// `\040` and the like in a mountinfo path.
fn unescape_mount(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let octal = (bytes[i] == b'\\')
            .then(|| text.get(i + 1..i + 4))
            .flatten()
            .and_then(|d| u8::from_str_radix(d, 8).ok());
        match octal {
            Some(b) => {
                out.push(b);
                i += 4;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    out
}

/// Whether `path` lies under one of `mounts`.
pub fn under_any(path: &Path, mounts: &[PathBuf]) -> bool {
    mounts.iter().any(|m| path.starts_with(m))
}

/// The list's text, or nothing when it is missing or unreadable. Invalid UTF-8
/// is replaced, not fatal.
pub fn read(path: &Path) -> String {
    let Ok(file) = std::fs::File::open(path) else {
        return String::new();
    };
    let mut bytes = Vec::new();
    let _ = file.take(MAX_BYTES).read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Every `file://` bookmark in `xml`, newest use first, equal times by path.
/// A file listed twice appears once, with its newest time.
pub fn parse(xml: &str) -> Vec<Entry> {
    let mut newest: HashMap<PathBuf, i64> = HashMap::new();
    let mut rest = xml;
    while let Some(at) = rest.find("<bookmark") {
        rest = &rest[at + "<bookmark".len()..];
        // `<bookmark:private/>` and the like are other elements.
        if !rest.starts_with(|c: char| c.is_ascii_whitespace()) {
            continue;
        }
        let (attrs, used) = attributes(rest);
        let self_closing = rest[..used].ends_with("/>");
        rest = &rest[used..];
        if !self_closing && is_private(rest) {
            continue;
        }
        let Some(path) = attrs
            .iter()
            .find(|(n, _)| *n == "href")
            .and_then(|(_, v)| file_path(&unescape(v)))
        else {
            continue;
        };
        let used = ["added", "modified", "visited"]
            .iter()
            .filter_map(|name| attrs.iter().find(|(n, _)| n == name))
            .filter_map(|(_, v)| DateTime::parse_from_rfc3339(v).ok())
            .map(|t| t.timestamp())
            .max()
            .unwrap_or(0);
        let slot = newest.entry(path).or_insert(used);
        *slot = (*slot).max(used);
    }
    let mut entries: Vec<Entry> = newest
        .into_iter()
        .map(|(path, used)| Entry { path, used })
        .collect();
    entries.sort_by(|a, b| b.used.cmp(&a.used).then(a.path.cmp(&b.path)));
    entries
}

/// Whether the bookmark whose start tag was just read carries
/// `<bookmark:private/>`, which asks that only the registering app list it.
/// The body ends at the closing tag or at the next bookmark.
fn is_private(after_tag: &str) -> bool {
    let mut end = after_tag.find("</bookmark>").unwrap_or(after_tag.len());
    let mut from = 0;
    while let Some(at) = after_tag[from..end].find("<bookmark") {
        let tag = from + at;
        let next = after_tag[tag + "<bookmark".len()..end].chars().next();
        if next.is_some_and(|c| c.is_ascii_whitespace()) {
            end = tag;
            break;
        }
        from = tag + 1;
    }
    after_tag[..end].contains("<bookmark:private")
}

/// The attributes of a start tag whose name was just consumed, and how many
/// bytes the tag's remainder takes. Stops at `>` outside quotes, or at the end
/// of the text for a damaged tag.
fn attributes(text: &str) -> (Vec<(&str, &str)>, usize) {
    let mut attrs = Vec::new();
    let mut at = 0;
    loop {
        let rest = &text[at..];
        let skipped = rest.len() - rest.trim_start().len();
        at += skipped;
        let rest = &text[at..];
        if rest.is_empty() || rest.starts_with('>') {
            return (attrs, (at + 1).min(text.len()));
        }
        if rest.starts_with('/') {
            at += 1;
            continue;
        }
        let Some(eq) = rest.find('=') else {
            return (attrs, text.len());
        };
        let name = rest[..eq].trim();
        let after = &rest[eq + 1..];
        let after_trim = after.trim_start();
        let Some(quote) = after_trim
            .chars()
            .next()
            .filter(|c| matches!(c, '"' | '\''))
        else {
            // A value without quotes: the tag is damaged, skip to its end.
            return (
                attrs,
                text[at..].find('>').map_or(text.len(), |e| at + e + 1),
            );
        };
        let value_start = after_trim[1..].as_ptr() as usize - text.as_ptr() as usize;
        let Some(len) = text[value_start..].find(quote) else {
            return (attrs, text.len());
        };
        attrs.push((name, &text[value_start..value_start + len]));
        at = value_start + len + 1;
    }
}

/// The path a `file:` URI names, without a trailing slash; None for other
/// schemes and other hosts. Names that are not UTF-8 are kept as bytes.
fn file_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    if !path.starts_with('/') {
        return None;
    }
    let mut bytes = super::super::paths::percent_decode_bytes(path)?;
    while bytes.len() > 1 && bytes.ends_with(b"/") {
        bytes.pop();
    }
    Some(PathBuf::from(OsString::from_vec(bytes)))
}

/// Replaces the XML character references an attribute can hold; an unknown
/// one stays as written.
fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let decoded = rest.find(';').filter(|&e| e <= 10).and_then(|e| {
            let name = &rest[1..e];
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                _ => {
                    let n = name.strip_prefix('#')?;
                    let code = match n.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => n.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((c, e + 1))
        });
        match decoded {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The entries to show: the newest first, skipping files that no longer
/// exist, at most `limit`. `kind` says whether a path exists and whether it
/// is a folder.
pub fn existing(
    entries: &[Entry],
    limit: usize,
    kind: impl Fn(&Path) -> Option<bool>,
) -> Vec<(PathBuf, bool)> {
    entries
        .iter()
        .take(CHECKED)
        .filter_map(|e| Some((e.path.clone(), kind(&e.path)?)))
        .take(limit)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bm(href: &str, time: &str) -> String {
        format!(
            "<bookmark href=\"{href}\" added=\"{time}\" modified=\"{time}\" visited=\"{time}\">\n\
             <info><metadata owner=\"x\"><mime:mime-type type=\"text/plain\"/></metadata></info>\n\
             </bookmark>\n"
        )
    }

    fn doc(body: &str) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<xbel version=\"1.0\">\n{body}</xbel>\n"
        )
    }

    fn paths(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|e| e.path.to_str().unwrap()).collect()
    }

    #[test]
    fn entries_come_newest_first_with_unix_times() {
        let xml = doc(&[
            bm("file:///home/p/old.txt", "2026-01-01T00:00:00Z"),
            bm("file:///home/p/new.txt", "2026-03-01T00:00:00.5Z"),
            bm("file:///home/p/mid.txt", "2026-02-01T10:00:00+01:00"),
        ]
        .concat());
        let got = parse(&xml);
        assert_eq!(
            paths(&got),
            ["/home/p/new.txt", "/home/p/mid.txt", "/home/p/old.txt"]
        );
        // 2026-01-01T00:00:00Z is 1767225600; February 1st 09:00Z is 31 days + 9 h later.
        assert_eq!(got[2].used, 1_767_225_600);
        assert_eq!(got[1].used, 1_767_225_600 + 31 * 86_400 + 9 * 3_600);
    }

    #[test]
    fn the_latest_of_added_modified_and_visited_counts() {
        // Latest times: a 10th, b 5th. Earliest times: a 1st, b 4th.
        let xml = doc(
            "<bookmark href=\"file:///a\" added=\"2026-01-01T00:00:00Z\" visited=\"2026-01-10T00:00:00Z\"/>\n\
                       <bookmark href=\"file:///b\" added=\"2026-01-04T00:00:00Z\" modified=\"2026-01-05T00:00:00Z\"/>\n",
        );
        assert_eq!(paths(&parse(&xml)), ["/a", "/b"]);
    }

    #[test]
    fn a_file_listed_twice_keeps_its_newest_time_and_appears_once() {
        let xml = doc(&[
            bm("file:///a", "2026-01-03T00:00:00Z"),
            bm("file:///b", "2026-01-02T00:00:00Z"),
            bm("file:///a", "2026-01-01T00:00:00Z"),
        ]
        .concat());
        let got = parse(&xml);
        assert_eq!(paths(&got), ["/a", "/b"]);
        assert_eq!(got[0].used, 1_767_225_600 + 2 * 86_400);
    }

    #[test]
    fn equal_times_order_by_path() {
        let xml = doc(&[
            bm("file:///z", "2026-01-01T00:00:00Z"),
            bm("file:///c", "2026-01-01T00:00:00Z"),
        ]
        .concat());
        assert_eq!(paths(&parse(&xml)), ["/c", "/z"]);
    }

    #[test]
    fn uris_are_decoded_and_foreign_ones_dropped() {
        let t = "2026-01-01T00:00:00Z";
        let xml = doc(&[
            bm("file:///home/p/My%20Docs/a%26b%C3%A9.txt", t),
            bm("file://localhost/home/p/local.txt", t),
            bm("file:///home/p/R&amp;D/q.txt", t),
            bm("https://example.com/page", t),
            bm("file://otherhost/share/x.txt", t),
            bm("file:///bad%zz", t),
            bm("sftp://host/file", t),
        ]
        .concat());
        assert_eq!(
            paths(&parse(&xml)),
            [
                "/home/p/My Docs/a&bé.txt",
                "/home/p/R&D/q.txt",
                "/home/p/local.txt"
            ]
        );
    }

    #[test]
    fn single_quotes_a_gt_inside_a_value_and_self_closing_tags_parse() {
        let xml = doc(
            "<bookmark href='file:///a>b' modified='2026-01-01T00:00:00Z'/>\n\
                       <bookmark:private/>\n\
                       <bookmark\n  href=\"file:///c\"\n  modified=\"2026-01-02T00:00:00Z\">\n</bookmark>\n",
        );
        assert_eq!(paths(&parse(&xml)), ["/c", "/a>b"]);
    }

    #[test]
    fn a_missing_or_bad_time_sorts_last_without_dropping_the_file() {
        let xml = doc("<bookmark href=\"file:///none\"/>\n\
                       <bookmark href=\"file:///bad\" modified=\"yesterday\"/>\n\
                       <bookmark href=\"file:///ok\" modified=\"2026-01-01T00:00:00Z\"/>\n");
        let got = parse(&xml);
        assert_eq!(paths(&got), ["/ok", "/bad", "/none"]);
        assert_eq!(got[1].used, 0);
    }

    #[test]
    fn damaged_files_keep_what_came_before_and_never_panic() {
        let good = bm("file:///kept", "2026-01-01T00:00:00Z");
        for tail in [
            "<bookmark href=\"file:///cut",
            "<bookmark href=",
            "<bookmark href=unquoted>",
            "<bookmark",
            "<bookmark ",
            "<bookmark href=\"file:///x\" modified",
            "<bookmark href=\"file:///x\" modified=\"2026",
            "\u{0}\u{1}garbage<<>>&&;;",
            "<bookmark href=\"file:///a&#;b&#xZZ;&unknown;\"/>",
        ] {
            let got = parse(&format!("{good}{tail}"));
            assert_eq!(got[0].path, PathBuf::from("/kept"), "after {tail:?}");
        }
        assert!(parse("").is_empty());
        assert!(parse("not xml at all").is_empty());
        assert!(parse("<xbel version=\"1.0\"></xbel>").is_empty());
    }

    #[test]
    fn private_bookmarks_are_hidden_and_their_neighbors_are_not() {
        let xml = doc(
            "<bookmark href=\"file:///secret\" modified=\"2026-01-05T00:00:00Z\">\n\
                       <info><metadata owner=\"x\"><bookmark:private/></metadata></info>\n</bookmark>\n\
                       <bookmark href=\"file:///open1\" modified=\"2026-01-04T00:00:00Z\"/>\n\
                       <bookmark href=\"file:///open2\" modified=\"2026-01-03T00:00:00Z\">\n\
                       <info><metadata owner=\"x\"></metadata></info>\n</bookmark>\n\
                       <bookmark href=\"file:///secret2\" modified=\"2026-01-02T00:00:00Z\"><info><metadata>\
                       <bookmark:private/></metadata></info></bookmark>\n\
                       <bookmark href=\"file:///open3\" modified=\"2026-01-01T00:00:00Z\"/>\n",
        );
        assert_eq!(paths(&parse(&xml)), ["/open1", "/open2", "/open3"]);
    }

    #[test]
    fn non_utf8_names_are_kept_and_folder_slashes_dropped() {
        let t = "2026-01-01T00:00:00Z";
        let xml = doc(&[
            bm("file:///home/p/caf%E9.txt", t),
            bm("file:///home/p/Docs/", t),
            bm("file:///", t),
        ]
        .concat());
        let got = parse(&xml);
        let raw: Vec<Vec<u8>> = got
            .iter()
            .map(|e| std::os::unix::ffi::OsStrExt::as_bytes(e.path.as_os_str()).to_vec())
            .collect();
        assert_eq!(
            raw,
            [
                b"/".to_vec(),
                b"/home/p/Docs".to_vec(),
                b"/home/p/caf\xe9.txt".to_vec()
            ]
        );
    }

    #[test]
    fn the_data_folder_comes_from_xdg_data_home_else_home() {
        let os = |s: &str| Some(OsString::from(s));
        assert_eq!(
            list_path_in(os("/x/data"), os("/home/p")),
            Some(PathBuf::from("/x/data/recently-used.xbel"))
        );
        assert_eq!(
            list_path_in(os(""), os("/home/p")),
            Some(PathBuf::from("/home/p/.local/share/recently-used.xbel"))
        );
        assert_eq!(
            list_path_in(None, os("/home/p")),
            Some(PathBuf::from("/home/p/.local/share/recently-used.xbel"))
        );
        assert_eq!(list_path_in(None, None), None);
    }

    #[test]
    fn only_the_first_300_entries_are_checked_on_disk() {
        let entries: Vec<Entry> = (0..400)
            .map(|i| Entry {
                path: PathBuf::from(format!("/f{i}")),
                used: 1000 - i,
            })
            .collect();
        // Only files past the cap exist: none is reached.
        let late = |p: &Path| {
            let n: usize = p.to_str().unwrap()[2..].parse().unwrap();
            (n >= 300).then_some(false)
        };
        assert!(existing(&entries, 10, late).is_empty());
        // The 300th entry (index 299) is the last one checked.
        let last = |p: &Path| (p == Path::new("/f299")).then_some(false);
        assert_eq!(existing(&entries, 10, last).len(), 1);
    }

    #[test]
    fn network_and_automount_mounts_are_found_in_mountinfo() {
        let info = "22 1 8:2 / / rw,relatime shared:1 - ext4 /dev/sda2 rw\n\
                    40 22 0:35 / /mnt/nas rw - nfs4 nas:/export rw\n\
                    41 22 0:36 / /mnt/with\\040space rw - cifs //srv/s rw\n\
                    42 22 0:37 / /mnt/auto rw - autofs systemd-1 rw\n\
                    43 22 0:38 / /home/p/remote rw - fuse.sshfs p@h:/ rw\n\
                    44 22 0:39 / /boot rw - vfat /dev/sda1 rw\n\
                    garbage line\n";
        let mounts = remote_mounts(info);
        assert_eq!(
            mounts,
            [
                PathBuf::from("/mnt/nas"),
                PathBuf::from("/mnt/with space"),
                PathBuf::from("/mnt/auto"),
                PathBuf::from("/home/p/remote")
            ]
        );
        assert!(under_any(Path::new("/mnt/nas/a/b.txt"), &mounts));
        assert!(under_any(Path::new("/mnt/with space/x"), &mounts));
        assert!(!under_any(Path::new("/mnt/nas2/x"), &mounts));
        assert!(!under_any(Path::new("/boot/x"), &mounts));
    }

    #[test]
    fn character_references_decode_and_unknown_ones_stay() {
        assert_eq!(unescape("a&amp;b&lt;c&gt;&quot;&apos;"), "a&b<c>\"'");
        assert_eq!(unescape("&#65;&#x42;&#X43;"), "ABC");
        assert_eq!(unescape("&nope; & &#;"), "&nope; & &#;");
    }

    #[test]
    fn a_large_list_parses_completely() {
        let mut body = String::new();
        for i in 0..20_000 {
            body.push_str(&bm(
                &format!("file:///home/p/f{i}.txt"),
                &format!(
                    "2026-01-01T{:02}:{:02}:{:02}Z",
                    i / 3600,
                    (i / 60) % 60,
                    i % 60
                ),
            ));
        }
        let got = parse(&doc(&body));
        assert_eq!(got.len(), 20_000);
        // Entry 19999 is 05:33:19, the latest time in the list.
        assert_eq!(got[0].path, PathBuf::from("/home/p/f19999.txt"));
    }

    #[test]
    fn missing_files_are_skipped_and_the_limit_counts_only_shown_files() {
        let entries: Vec<Entry> = ["/a", "/gone1", "/b", "/gone2", "/c", "/d"]
            .iter()
            .enumerate()
            .map(|(i, p)| Entry {
                path: PathBuf::from(p),
                used: 100 - i as i64,
            })
            .collect();
        let kind =
            |p: &Path| (!p.to_str().unwrap().starts_with("/gone")).then_some(p == Path::new("/b"));
        let got = existing(&entries, 3, kind);
        assert_eq!(
            got,
            [
                (PathBuf::from("/a"), false),
                (PathBuf::from("/b"), true),
                (PathBuf::from("/c"), false)
            ]
        );
    }

    #[test]
    fn reading_a_missing_file_gives_nothing_and_bad_utf8_is_tolerated() {
        let dir = std::env::temp_dir().join(format!("sextant-recent-read-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(read(&dir.join("absent.xbel")), "");
        let file = dir.join("bad.xbel");
        let mut bytes = bm("file:///ok", "2026-01-01T00:00:00Z").into_bytes();
        bytes.extend_from_slice(&[0xff, 0xfe]);
        std::fs::write(&file, bytes).unwrap();
        let got = parse(&read(&file));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(paths(&got), ["/ok"]);
    }
}
