//! An in-memory index of file and folder names under one root.
//!
//! Names live in two parallel arenas: the names as written, and a folded copy
//! of the same byte length for case-insensitive substring search, so a query
//! scans one contiguous buffer and maps each hit back to its entry. About 12
//! bytes per entry plus twice the name bytes: a 570k-file home is ~30 MB.

use std::path::{Path, PathBuf};

use memchr::memmem;

use crate::fuzzy::{Typos, keep_typo_order};

/// Directories never indexed: build output and package caches, which hold
/// many files nobody searches for by name.
const SKIP_DIRS: &[&str] = &["node_modules", "__pycache__"];

#[derive(Clone, Copy)]
struct Entry {
    /// Index of the parent folder's entry; `u32::MAX` for children of the root.
    parent: u32,
    /// Byte offset of the name in both arenas.
    start: u32,
    len: u16,
    dir: bool,
}

pub struct Index {
    root: PathBuf,
    entries: Vec<Entry>,
    names: String,
    /// `names` folded for matching, byte for byte the same length.
    folded: Vec<u8>,
}

/// One search hit.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub path: PathBuf,
    pub name: String,
    pub dir: bool,
    pub score: u32,
}

/// Lowercases `s`, keeping its byte length so offsets line up: characters
/// whose lowercase form is a different size are left as they are.
pub fn fold(s: &str) -> String {
    s.chars()
        .map(|c| {
            let mut lower = c.to_lowercase();
            match (lower.next(), lower.next()) {
                // Final sigma searches as a plain sigma, as "ΟΔΟΣ" folds to.
                (Some('ς'), None) => 'σ',
                (Some(l), None) if l.len_utf8() == c.len_utf8() => l,
                // Characters whose lower case has another byte length (ẞ, İ,
                // the Kelvin sign) stay as they are, so offsets line up.
                _ => c,
            }
        })
        .collect()
}

impl Index {
    pub fn empty(root: PathBuf) -> Index {
        Index {
            root,
            entries: Vec::new(),
            names: String::new(),
            folded: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Walks `root` the way a source-code search tool does: hidden entries,
    /// whatever a git repository's ignore files exclude (build output),
    /// [`SKIP_DIRS`] and folders tagged as caches (`CACHEDIR.TAG`) are left
    /// out. Never follows symbolic links.
    pub fn scan(root: &Path) -> Index {
        let mut ix = Index::empty(root.to_path_buf());
        let walk = ignore::WalkBuilder::new(root)
            .hidden(true)
            .git_ignore(true)
            .git_exclude(true)
            .git_global(false)
            .parents(false)
            .follow_links(false)
            // Network and FUSE mounts under home stay out: walking them costs
            // traffic, and a dead one would hang the scan.
            .same_file_system(true)
            .filter_entry(|e| {
                let is_dir = e.file_type().is_some_and(|t| t.is_dir());
                !(is_dir
                    && (e
                        .file_name()
                        .to_str()
                        .is_some_and(|n| SKIP_DIRS.contains(&n))
                        || e.path().join("CACHEDIR.TAG").exists()))
            })
            .build();
        // The walk is depth-first and yields a folder before its contents, so
        // the newest folder seen one level up is the parent.
        let mut folders: Vec<u32> = Vec::new();
        for entry in walk.flatten() {
            let depth = entry.depth();
            if depth == 0 {
                continue;
            }
            let Some(name) = entry.file_name().to_str() else {
                continue;
            };
            if name.len() > u16::MAX as usize {
                continue;
            }
            folders.truncate(depth - 1);
            if folders.len() < depth - 1 {
                continue; // inside a folder that was left out (a name that isn't UTF-8)
            }
            let parent = folders.last().copied().unwrap_or(u32::MAX);
            let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
            let id = ix.push(parent, name, is_dir);
            if is_dir {
                folders.push(id);
            }
        }
        ix.entries.shrink_to_fit();
        ix.names.shrink_to_fit();
        ix.folded.shrink_to_fit();
        ix
    }

    fn push(&mut self, parent: u32, name: &str, dir: bool) -> u32 {
        let id = self.entries.len() as u32;
        self.entries.push(Entry {
            parent,
            start: self.names.len() as u32,
            len: name.len() as u16,
            dir,
        });
        self.names.push_str(name);
        self.folded.extend_from_slice(fold(name).as_bytes());
        // A separator no query can match, so a hit never spans two names.
        self.names.push('\0');
        self.folded.push(0);
        id
    }

    fn name(&self, e: &Entry) -> &str {
        &self.names[e.start as usize..e.start as usize + e.len as usize]
    }

    fn folded_name(&self, e: &Entry) -> &[u8] {
        &self.folded[e.start as usize..e.start as usize + e.len as usize]
    }

    pub fn path(&self, id: usize) -> PathBuf {
        let mut parts = Vec::new();
        let mut at = id as u32;
        while at != u32::MAX {
            let e = &self.entries[at as usize];
            parts.push(self.name(e));
            at = e.parent;
        }
        let mut p = self.root.clone();
        p.extend(parts.iter().rev());
        p
    }

    fn depth(&self, id: usize) -> u32 {
        let mut d = 0;
        let mut at = self.entries[id].parent;
        while at != u32::MAX {
            d += 1;
            at = self.entries[at as usize].parent;
        }
        d
    }

    fn hit(&self, id: usize, score: u32) -> Hit {
        let e = &self.entries[id];
        Hit {
            path: self.path(id),
            name: self.name(e).to_string(),
            dir: e.dir,
            score,
        }
    }

    /// The best `limit` entries whose name holds a query word with one typo and
    /// every other word as typed: whole words first, then as
    /// [`search`](Self::search) orders.
    fn typo_search(&self, query: &str, limit: usize) -> Vec<Hit> {
        let Some(typos) = Typos::new(query, fold) else {
            return Vec::new();
        };
        let words: Vec<String> = typos.words().map(str::to_string).collect();
        let finders: Vec<_> = words
            .iter()
            .map(|w| memmem::Finder::new(w.as_bytes()))
            .collect();
        // Folding keeps every character whole, so the arena is still UTF-8.
        let Ok(folded) = std::str::from_utf8(&self.folded) else {
            return Vec::new();
        };
        let mut buf = Vec::new();
        let mut scored: Vec<(u32, u32, usize)> = Vec::new();
        for (id, e) in self.entries.iter().enumerate() {
            let name = &folded[e.start as usize..e.start as usize + e.len as usize];
            let class = typos.class(
                |_| name,
                |i| finders[i].find(name.as_bytes()).is_some(),
                &mut buf,
            );
            if let Some(class) = class {
                let usual = score(name.as_bytes(), e.dir, self.depth(id), &words);
                scored.push((class, usual, id));
            }
        }
        scored.sort_by(|a, b| (b.0, b.1).cmp(&(a.0, a.1)).then(a.2.cmp(&b.2)));
        scored.truncate(limit);
        let mut hits: Vec<Hit> = scored
            .into_iter()
            .map(|(class, _, id)| self.hit(id, class))
            .collect();
        keep_typo_order(hits.iter_mut().map(|h| &mut h.score));
        hits
    }

    /// The best `limit` entries whose name contains every word of `query`,
    /// case-insensitively; when none does, those matching by typo.
    pub fn search(&self, query: &str, limit: usize) -> Vec<Hit> {
        let words: Vec<String> = query.split_whitespace().map(fold).collect();
        let Some(longest) = words.iter().max_by_key(|w| w.len()) else {
            return Vec::new();
        };
        let finder = memmem::Finder::new(longest.as_bytes());
        let mut scored: Vec<(u32, usize)> = Vec::new();
        let mut last = usize::MAX;
        for at in finder.find_iter(&self.folded) {
            // The entry whose name holds this offset: the last one starting at or before it.
            let id = self.entries.partition_point(|e| e.start as usize <= at) - 1;
            if id == last {
                continue;
            }
            last = id;
            let e = &self.entries[id];
            let name = self.folded_name(e);
            if !words
                .iter()
                .all(|w| memmem::find(name, w.as_bytes()).is_some())
            {
                continue;
            }
            scored.push((score(name, e.dir, self.depth(id), &words), id));
        }
        if scored.is_empty() {
            return self.typo_search(query, limit);
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        scored
            .into_iter()
            .take(limit)
            .map(|(score, id)| self.hit(id, score))
            .collect()
    }
}

/// How well a name (folded) matches the query words (folded): whole-name
/// matches first, then names starting with the query, then words starting at a
/// word boundary; folders a little ahead of files, shallower and shorter names
/// break ties.
pub fn score(name: &[u8], dir: bool, depth: u32, words: &[String]) -> u32 {
    let joined = words.join(" ");
    let stem = name
        .iter()
        .rposition(|&b| b == b'.')
        .map_or(name, |dot| &name[..dot]);
    let mut s = 1000u32;
    if stem == joined.as_bytes() || name == joined.as_bytes() {
        s += 800;
    } else if words
        .first()
        .is_some_and(|w| name.starts_with(w.as_bytes()))
    {
        s += 400;
    }
    for w in words {
        let at = memmem::find(name, w.as_bytes()).unwrap_or(0);
        if at == 0 || !name[at - 1].is_ascii_alphanumeric() {
            s += 100;
        }
    }
    if dir {
        s += 50;
    }
    s = s.saturating_sub(depth.min(20) * 15);
    s.saturating_sub((name.len() as u32).min(200))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[&str]) -> (PathBuf, Index) {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("sextant-index-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for f in files {
            let p = root.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            if f.ends_with('/') {
                std::fs::create_dir_all(&p).unwrap();
            } else {
                std::fs::write(&p, "").unwrap();
            }
        }
        let ix = Index::scan(&root);
        (root, ix)
    }

    fn names(hits: &[Hit]) -> Vec<&str> {
        hits.iter().map(|h| h.name.as_str()).collect()
    }

    #[test]
    fn finds_names_case_insensitively_with_their_full_paths() {
        let (root, ix) = tree(&["Documents/Taxes/Invoice-2026.pdf", "notes.txt"]);
        let hits = ix.search("invoice", 10);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(names(&hits), ["Invoice-2026.pdf"]);
        assert_eq!(hits[0].path, root.join("Documents/Taxes/Invoice-2026.pdf"));
        assert!(!hits[0].dir);
    }

    #[test]
    fn every_word_must_be_in_the_name() {
        let (root, ix) = tree(&["a/trip report.odt", "a/trip photos/", "a/report.txt"]);
        let hits = ix.search("report trip", 10);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(names(&hits), ["trip report.odt"]);
    }

    #[test]
    fn hidden_cache_and_package_folders_are_skipped() {
        let (root, ix) = tree(&[
            ".config/secret-thing.json",
            "proj/node_modules/thing.js",
            "proj/target/CACHEDIR.TAG",
            "proj/target/debug/thing.d",
            "proj/src/thing.rs",
            "proj/.thing-hidden",
        ]);
        let hits = ix.search("thing", 10);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(names(&hits), ["thing.rs"]);
    }

    #[test]
    fn exact_names_beat_prefixes_beat_matches_inside_a_word() {
        let (root, ix) = tree(&[
            "x/y/budget.ods",
            "budgeting/",
            "old-budget-notes.txt",
            "subudgets.txt",
        ]);
        let hits = ix.search("budget", 10);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            names(&hits),
            [
                "budget.ods",
                "budgeting",
                "old-budget-notes.txt",
                "subudgets.txt"
            ]
        );
    }

    #[test]
    fn files_a_git_repository_ignores_are_skipped() {
        let (root, ix) = tree(&[
            "repo/.git/",
            "repo/.gitignore",
            "repo/build/widget.o",
            "repo/src/widget.c",
            "loose/build/widget.txt",
        ]);
        std::fs::write(root.join("repo/.gitignore"), "build/\n").unwrap();
        let ix2 = Index::scan(&root);
        let hits = ix2.search("widget", 10);
        std::fs::remove_dir_all(&root).unwrap();
        drop(ix);
        let mut paths: Vec<_> = hits
            .iter()
            .map(|h| h.path.strip_prefix(&root).unwrap().to_path_buf())
            .collect();
        paths.sort();
        assert_eq!(
            paths,
            [
                PathBuf::from("loose/build/widget.txt"),
                PathBuf::from("repo/src/widget.c")
            ]
        );
    }

    #[test]
    fn a_typo_finds_files_only_when_nothing_matches_strictly() {
        let (root, ix) = tree(&["reprot.txt", "report.odt", "Reports 2026/", "x/Ärger.jpg"]);
        let strict = ix.search("reprot", 10);
        let typo = ix.search("rpeort", 10);
        let start = ix.search("repirt", 10);
        let two_words = ix.search("reportz 2026", 10);
        let digits = ix.search("report 2025", 10);
        // The strict file search keeps accents, so this is one wrong letter.
        let accent = ix.search("ärgir", 10);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(names(&strict), ["reprot.txt"]);
        assert_eq!(names(&typo), ["report.odt", "Reports 2026"]);
        // Whole words first, then beginnings.
        assert_eq!(names(&start), ["report.odt", "Reports 2026"]);
        assert_eq!((start[0].score, start[1].score), (40, 20));
        assert_eq!(names(&two_words), ["Reports 2026"]);
        assert!(digits.is_empty());
        assert_eq!(names(&accent), ["Ärger.jpg"]);
    }

    #[test]
    fn a_match_never_spans_two_names() {
        let (root, ix) = tree(&["ab", "cd"]);
        let hits = ix.search("bc", 10);
        std::fs::remove_dir_all(&root).unwrap();
        assert!(hits.is_empty());
    }

    #[test]
    fn folding_keeps_byte_offsets_and_matches_non_ascii() {
        assert_eq!(fold("Ärger İst"), "ärger İst");
        assert_eq!(fold("Ärger İst").len(), "Ärger İst".len());
        let (root, ix) = tree(&["Fotos/Ärger.jpg"]);
        let hits = ix.search("ärger", 10);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(names(&hits), ["Ärger.jpg"]);
    }

    #[test]
    fn greek_final_sigma_matches_either_way() {
        let (root, ix) = tree(&["ΟΔΟΣ.txt", "οδος.md"]);
        let (lower, upper) = (ix.search("οδος", 10), ix.search("ΟΔΟΣ", 10));
        let (mut a, mut b) = (names(&lower), names(&upper));
        std::fs::remove_dir_all(&root).unwrap();
        a.sort();
        b.sort();
        assert_eq!(a, ["ΟΔΟΣ.txt", "οδος.md"]);
        assert_eq!(b, a);
    }

    #[test]
    fn the_limit_keeps_the_best() {
        let (root, ix) = tree(&["deep/er/still/plan.md", "plan.md", "mid/plan.md"]);
        let hits = ix.search("plan", 2);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].path, root.join("plan.md"));
        assert_eq!(hits[1].path, root.join("mid/plan.md"));
    }
}

/// `cargo test --release -- --ignored --nocapture index_home`: scan and search
/// timings on the real home folder.
#[cfg(test)]
mod bench {
    use super::*;

    #[test]
    #[ignore]
    fn index_home() {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let t = std::time::Instant::now();
        let ix = Index::scan(&home);
        let bytes = ix.entries.capacity() * std::mem::size_of::<Entry>()
            + ix.names.capacity()
            + ix.folded.capacity();
        println!(
            "scan: {} entries in {:.2} s, {:.1} MB",
            ix.len(),
            t.elapsed().as_secs_f64(),
            bytes as f64 / 1e6
        );
        for q in [
            "invioce", "e", "re", "inv", "invoice", "readme", "main rs", "cosmic", "zzqx",
        ] {
            let t = std::time::Instant::now();
            let hits = ix.search(q, 20);
            println!(
                "{q:>8}: {:>6.2} ms, top {:?}",
                t.elapsed().as_secs_f64() * 1000.0,
                hits.first().map(|h| &h.name)
            );
        }
    }
}

/// `cargo test --release -- --ignored --nocapture typo_retry`: the retry's time
/// over half a million made-up names.
#[cfg(test)]
mod typo_bench {
    use super::*;

    #[test]
    #[ignore]
    fn typo_retry() {
        const WORDS: [&str; 16] = [
            "report", "invoice", "photo", "notes", "budget", "readme", "config", "index", "draft",
            "final", "meeting", "summary", "backup", "music", "project", "letter",
        ];
        const EXTS: [&str; 6] = ["txt", "pdf", "jpg", "rs", "odt", "png"];
        let mut ix = Index::empty(PathBuf::from("/x"));
        let mut folder = u32::MAX;
        for i in 0..500_000usize {
            let name = format!(
                "{}-{}_{i}.{}",
                WORDS[i % 16],
                WORDS[(i / 16) % 16],
                EXTS[i % 6]
            );
            if i % 1000 == 0 {
                folder = ix.push(u32::MAX, &name, true);
            } else {
                ix.push(folder, &name, false);
            }
        }
        // No hits, a whole word, a beginning, two words, a swapped start.
        for q in [
            "qwzxv",
            "invioce",
            "repr",
            "budgte final",
            "erport",
            "zzzz yyyy",
        ] {
            let mut best = f64::MAX;
            let mut worst = 0.0f64;
            let mut found = 0;
            for _ in 0..15 {
                let t = std::time::Instant::now();
                found = ix.search(q, 20).len();
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                best = best.min(ms);
                worst = worst.max(ms);
            }
            println!("{q:>14}: {found:2} hits, best {best:.2} ms, worst {worst:.2} ms");
        }
    }
}
