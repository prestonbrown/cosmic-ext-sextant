//! One-time import of the history kept by the COSMIC clipboard-manager applet
//! (`cosmic-ext-applet-clipboard-manager`, a Flatpak). Its history is a SQLite
//! database; the database is only ever opened read-only.
//!
//! Schema, from the applet's `migrations/20240723123147_init.sql`:
//!   ClipboardEntries(id INTEGER PRIMARY KEY, creation INTEGER)   -- unix ms
//!   ClipboardContents(id, mime TEXT, content BLOB)               -- one row per offered MIME type
//!   FavoriteClipboardEntries(id, position)                       -- pinned entries

use std::error::Error;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, params};

use super::mime::{self, Content};
use super::store::{MAX_AGE_MS, MAX_ENTRIES, Store};
use crate::ipc::log;

const APPLET_ID: &str = "io.github.cosmic_utils.cosmic-ext-applet-clipboard-manager";
const APPLET_CACHE: &str = "cosmic-ext-applet-clipboard-manager";
/// Written in the store's directory once an import has finished.
const DONE_MARKER: &str = "applet-imported";

/// The applet's newest history database, in its Flatpak data or the user's
/// cache. Only directory listings are read here.
pub fn find_applet_db() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let dirs = [
        home.join(".var/app")
            .join(APPLET_ID)
            .join("cache")
            .join(APPLET_CACHE),
        home.join(".cache").join(APPLET_CACHE),
    ];
    dirs.iter().find_map(|d| newest_db_in(d))
}

/// `<app id>-db-<version>.sqlite` with the highest version.
pub fn newest_db_in(dir: &Path) -> Option<PathBuf> {
    let version = |name: &str| -> Option<u32> {
        let n = name.strip_suffix(".sqlite")?;
        n.rsplit_once("-db-")?.1.parse().ok()
    };
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|f| {
            let v = version(&f.file_name().to_string_lossy())?;
            Some((v, f.path()))
        })
        .max()
        .map(|(_, p)| p)
}

pub fn already_imported(store_dir: &Path) -> bool {
    store_dir.join(DONE_MARKER).exists()
}

pub fn mark_imported(store_dir: &Path) {
    let _ = std::fs::write(store_dir.join(DONE_MARKER), b"");
}

/// Imports the applet history at `path` into `store`, oldest first so the order
/// is kept, skipping content the store already has. Only what the store's
/// retention would keep is read: favorites become pinned entries, the rest is
/// the newest [`MAX_ENTRIES`] within [`MAX_AGE_MS`] of `now`. Returns how many
/// entries were new.
pub fn import_applet(store: &mut Store, path: &Path, now: i64) -> Result<usize, Box<dyn Error>> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;

    let favorites: Vec<i64> = {
        let mut q = db.prepare("SELECT id FROM FavoriteClipboardEntries")?;
        q.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
    };
    // (creation, id, favorite), newest first.
    let mut rows: Vec<(i64, i64, bool)> = {
        let mut q =
            db.prepare("SELECT creation, id FROM ClipboardEntries ORDER BY creation DESC")?;
        q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .map(|(c, id)| (c, id, favorites.contains(&id)))
            .collect()
    };
    let mut unpinned = 0;
    rows.retain(|&(creation, _, favorite)| {
        if favorite {
            return true;
        }
        unpinned += 1;
        unpinned <= MAX_ENTRIES && now - creation <= MAX_AGE_MS
    });
    rows.reverse();

    let mut mimes_q = db.prepare("SELECT mime FROM ClipboardContents WHERE id = ?1")?;
    let mut blob_q =
        db.prepare("SELECT content FROM ClipboardContents WHERE id = ?1 AND mime = ?2")?;
    let items = rows.into_iter().filter_map(|(creation, id, favorite)| {
        let mimes: Vec<String> = mimes_q
            .query_map(params![id], |r| r.get(0))
            .ok()?
            .collect::<Result<_, _>>()
            .ok()?;
        let pick = mime::pick(&mimes)?;
        let data: Vec<u8> = blob_q
            .query_row(params![id, pick.mime], |r| r.get(0))
            .ok()?;
        if data.is_empty() || data.len() > pick.content.max_bytes() {
            return None;
        }
        if pick.content != Content::Image && std::str::from_utf8(&data).is_err() {
            return None;
        }
        Some((pick.content, pick.mime, data, creation, favorite))
    });
    let n = store.add_many(items, now)?;
    log(&format!("clipboard: applet import added {n} entries"));
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::super::mime::tests::TINY_PNG;
    use super::*;

    const NOW: i64 = 1_800_000_000_000;
    const DAY: i64 = 24 * 60 * 60 * 1000;

    /// The applet's schema, verbatim, filled with hand-made rows.
    fn fixture(dir: &Path) -> PathBuf {
        let path = dir.join(format!("{APPLET_ID}-db-7.sqlite"));
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE ClipboardEntries (id INTEGER PRIMARY KEY, creation INTEGER);
             CREATE TABLE ClipboardContents (id INTEGER NOT NULL, mime TEXT NOT NULL, content BLOB NOT NULL,
                 PRIMARY KEY (id, mime), FOREIGN KEY (id) REFERENCES ClipboardEntries(id) ON DELETE CASCADE);
             CREATE TABLE FavoriteClipboardEntries (id INTEGER PRIMARY KEY, position INTEGER NOT NULL,
                 FOREIGN KEY (id) REFERENCES ClipboardEntries(id) ON DELETE CASCADE, CHECK (position >= 0));",
        )
        .unwrap();
        let add = |id: i64, creation: i64, contents: &[(&str, &[u8])]| {
            db.execute(
                "INSERT INTO ClipboardEntries VALUES (?1, ?2)",
                params![id, creation],
            )
            .unwrap();
            for (m, c) in contents {
                db.execute(
                    "INSERT INTO ClipboardContents VALUES (?1, ?2, ?3)",
                    params![id, m, c],
                )
                .unwrap();
            }
        };
        // Ids are not in time order, as in a database that was edited.
        add(
            5,
            NOW - 1000,
            &[
                ("text/plain;charset=utf-8", b"newest"),
                ("text/html", b"<b>newest</b>"),
            ],
        );
        add(1, NOW - 4000, &[("text/plain", b"repeated")]);
        add(9, NOW - 3000, &[("image/png", TINY_PNG)]);
        add(
            2,
            NOW - 2000,
            &[
                ("text/plain", b"hunter2"),
                ("x-kde-passwordManagerHint", b"secret"),
            ],
        );
        add(3, NOW - 500, &[("text/plain", b"repeated")]);
        add(4, NOW - 40 * DAY, &[("text/plain", b"too old")]);
        add(6, NOW - 40 * DAY, &[("text/plain", b"old favorite")]);
        add(7, NOW - 600, &[("text/html", b"<i>no plain text</i>")]);
        db.execute("INSERT INTO FavoriteClipboardEntries VALUES (6, 0)", [])
            .unwrap();
        path
    }

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sextant-import-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn imports_what_retention_keeps_in_time_order_and_leaves_the_applet_file_alone() {
        let dir = scratch("basic");
        let db = fixture(&dir);
        let before = std::fs::read(&db).unwrap();
        let mut store = Store::open(&dir.join("store")).unwrap();

        let n = import_applet(&mut store, &db, NOW).unwrap();

        // Kept: the repeated text (ids 1 and 3 are one entry), the PNG, "newest",
        // and the pinned old favorite. Skipped: the password, the 40-day entry,
        // the html-only entry.
        assert_eq!(n, 4);
        let all = store.newest_first();
        let got: Vec<(&str, bool)> = all.iter().map(|e| (e.preview.as_str(), e.pinned)).collect();
        assert_eq!(
            got,
            [
                ("repeated", false),
                ("newest", false),
                ("Image 3×2", false),
                ("old favorite", true),
            ]
        );
        // Entry 3 repeats entry 1's text and is the later copy, so it sets the time.
        assert_eq!(all[0].time, NOW - 500);
        assert_eq!(all[1].mime, "text/plain;charset=utf-8");
        assert_eq!(
            std::fs::read(&db).unwrap(),
            before,
            "the applet's database changed"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn importing_twice_adds_nothing() {
        let dir = scratch("twice");
        let db = fixture(&dir);
        let mut store = Store::open(&dir.join("store")).unwrap();
        import_applet(&mut store, &db, NOW).unwrap();
        assert_eq!(import_applet(&mut store, &db, NOW).unwrap(), 0);
        assert_eq!(store.len(), 4);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn entries_copied_since_are_not_displaced_by_older_imports() {
        let dir = scratch("order");
        let db = fixture(&dir);
        let mut store = Store::open(&dir.join("store")).unwrap();
        store
            .add(Content::Text, "text/plain", b"copied just now", NOW)
            .unwrap();
        import_applet(&mut store, &db, NOW).unwrap();
        assert_eq!(store.newest_first()[0].preview, "copied just now");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_or_foreign_file_is_an_error_not_a_panic() {
        let dir = scratch("bad");
        let mut store = Store::open(&dir.join("store")).unwrap();
        assert!(import_applet(&mut store, &dir.join("none.sqlite"), NOW).is_err());
        std::fs::write(dir.join("junk.sqlite"), b"not a database at all").unwrap();
        assert!(import_applet(&mut store, &dir.join("junk.sqlite"), NOW).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_highest_database_version_is_found() {
        let dir = scratch("find");
        for n in [
            "a-db-6.sqlite",
            "a-db-7.sqlite",
            "a-db-10.sqlite",
            "a-db-7.sqlite-wal",
            "a-db.lock",
        ] {
            std::fs::write(dir.join(n), b"").unwrap();
        }
        assert_eq!(newest_db_in(&dir), Some(dir.join("a-db-10.sqlite")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
