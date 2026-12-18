//! Evolution Data Server over D-Bus: finds the enabled address books and
//! calendars, reads them, and keeps a snapshot fresh on a background thread.
//! Nothing here runs on the UI thread; a provider reads the snapshot with
//! `try_lock`.
//!
//! The snapshot is rebuilt when the thread starts, every [`REFRESH_EVERY`],
//! and on [`Handle::poke`] (the launcher opening) when it is older than
//! [`STALE_AFTER`].

use std::collections::HashMap;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use super::ical::{self, Event};
use super::recur;
use super::vcard::{self, Contact};
use crate::ipc::log;

pub const REFRESH_EVERY: Duration = Duration::from_secs(10 * 60);
pub const STALE_AFTER: Duration = Duration::from_secs(2 * 60);
/// Events are read from this far back ...
pub const DAYS_BACK: i64 = 30;
/// ... to this far ahead.
pub const DAYS_AHEAD: i64 = 365;

const SOURCES_NAME: &str = "org.gnome.evolution.dataserver.Sources5";
const SOURCES_PATH: &str = "/org/gnome/evolution/dataserver/SourceManager";
const BOOK_FACTORY: (&str, &str, &str) = (
    "org.gnome.evolution.dataserver.AddressBook10",
    "/org/gnome/evolution/dataserver/AddressBookFactory",
    "org.gnome.evolution.dataserver.AddressBookFactory",
);
const CAL_FACTORY: (&str, &str, &str) = (
    "org.gnome.evolution.dataserver.Calendar8",
    "/org/gnome/evolution/dataserver/CalendarFactory",
    "org.gnome.evolution.dataserver.CalendarFactory",
);
const BOOK_IFACE: &str = "org.gnome.evolution.dataserver.AddressBook";
const CAL_IFACE: &str = "org.gnome.evolution.dataserver.Calendar";

/// Backends that are not a local copy of the user's data: a directory search
/// hits the network per call, weather is not a calendar anyone searches.
const SKIPPED_BACKENDS: &[&str] = &["ldap", "weather"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    AddressBook,
    Calendar,
}

/// What a source's key file says it is, or None for sources to leave alone:
/// disabled ones, task and memo lists, accounts, and [`SKIPPED_BACKENDS`].
pub fn classify_source(data: &str) -> Option<SourceKind> {
    let mut section = "";
    let mut kind = None;
    let mut enabled = true;
    let mut backend = "";
    for line in data.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name;
            match name {
                "Address Book" => kind = Some(SourceKind::AddressBook),
                "Calendar" => kind = Some(SourceKind::Calendar),
                _ => {}
            }
        } else if let Some((k, v)) = line.split_once('=') {
            match (section, k.trim()) {
                ("Data Source", "Enabled") => enabled = !v.trim().eq_ignore_ascii_case("false"),
                ("Address Book" | "Calendar", "BackendName") => backend = v.trim(),
                _ => {}
            }
        }
    }
    if !enabled || SKIPPED_BACKENDS.contains(&backend) {
        return None;
    }
    kind
}

#[derive(Default)]
pub struct Fetched {
    pub contacts: Vec<Contact>,
    /// From [`stuck_accounts`].
    pub stuck: Vec<String>,
    /// Occurrences inside the window, recurring events already expanded.
    pub events: Vec<Event>,
}

fn proxy<'a>(
    conn: &'a Connection,
    name: &'a str,
    path: &'a str,
    iface: &'a str,
) -> Result<Proxy<'a>, String> {
    Proxy::new(conn, name, path, iface).map_err(|e| e.to_string())
}

/// One source as the registry lists it: its key file and connection status.
pub struct RawSource {
    pub uid: String,
    pub data: String,
    /// "connected", "awaiting-credentials", ... or empty for local sources.
    pub status: String,
}

fn raw_sources(conn: &Connection) -> Result<Vec<RawSource>, String> {
    let om = proxy(
        conn,
        SOURCES_NAME,
        SOURCES_PATH,
        "org.freedesktop.DBus.ObjectManager",
    )?;
    let objects: HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>> = om
        .call("GetManagedObjects", &())
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for ifaces in objects.values() {
        let Some(props) = ifaces.get("org.gnome.evolution.dataserver.Source") else {
            continue;
        };
        let text = |k: &str| {
            props
                .get(k)
                .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
        };
        let (Some(uid), Some(data)) = (text("UID"), text("Data")) else {
            continue;
        };
        let status = text("ConnectionStatus").unwrap_or_default();
        out.push(RawSource { uid, data, status });
    }
    out.sort_by(|a, b| a.uid.cmp(&b.uid));
    Ok(out)
}

/// A value from a source's `[Data Source]` section.
fn data_source_value<'a>(data: &'a str, key: &str) -> Option<&'a str> {
    let mut in_section = false;
    for line in data.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_section = line == "[Data Source]";
        } else if in_section
            && let Some((k, v)) = line.split_once('=')
            && k.trim() == key
        {
            return Some(v.trim());
        }
    }
    None
}

/// The accounts Evolution Data Server has stopped syncing until someone signs
/// in again, named as the account shows them (its email, for Google). Without
/// GNOME Shell nothing prompts for that, so the account stays silent and empty.
pub fn stuck_accounts(sources: &[RawSource]) -> Vec<String> {
    let by_uid: HashMap<&str, &RawSource> = sources.iter().map(|s| (s.uid.as_str(), s)).collect();
    let mut out: Vec<String> = Vec::new();
    for s in sources {
        let enabled =
            data_source_value(&s.data, "Enabled").is_none_or(|v| !v.eq_ignore_ascii_case("false"));
        if !enabled || s.status != "awaiting-credentials" {
            continue;
        }
        // Name the top of the chain: the account, not one of its calendars.
        let mut top = s;
        for _ in 0..8 {
            match data_source_value(&top.data, "Parent").and_then(|p| by_uid.get(p)) {
                Some(parent) => top = parent,
                None => break,
            }
        }
        let name = data_source_value(&top.data, "DisplayName")
            .filter(|n| !n.is_empty())
            .unwrap_or(&top.uid)
            .to_string();
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

fn open(
    conn: &Connection,
    factory: (&str, &str, &str),
    method: &str,
    uid: &str,
) -> Result<(String, String), String> {
    proxy(conn, factory.0, factory.1, factory.2)?
        .call(method, &(uid,))
        .map_err(|e| e.to_string())
}

fn read_book(conn: &Connection, uid: &str) -> Result<Vec<Contact>, String> {
    let (path, name) = open(conn, BOOK_FACTORY, "OpenAddressBook", uid)?;
    let book = proxy(conn, &name, &path, BOOK_IFACE)?;
    book.call_method("Open", &())
        .map_err(|e| format!("open: {e}"))?;
    let cards: Result<Vec<String>, String> = book
        .call(
            "GetContactList",
            &("(contains \"x-evolution-any-field\" \"\")",),
        )
        .map_err(|e| format!("list: {e}"));
    let _ = book.call_method("Close", &());
    Ok(cards?.iter().filter_map(|c| vcard::parse(c)).collect())
}

fn sexp_time(t: DateTime<Utc>) -> String {
    format!("(make-time \"{}\")", t.format("%Y%m%dT%H%M%SZ"))
}

fn read_calendar(
    conn: &Connection,
    uid: &str,
    zone: Tz,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Vec<Event>, String> {
    let (path, name) = open(conn, CAL_FACTORY, "OpenCalendar", uid)?;
    let cal = proxy(conn, &name, &path, CAL_IFACE)?;
    cal.call_method("Open", &())
        .map_err(|e| format!("open: {e}"))?;
    let query = format!(
        "(occur-in-time-range? {} {})",
        sexp_time(from),
        sexp_time(to)
    );
    let objects: Result<Vec<String>, String> = cal
        .call("GetObjectList", &(query,))
        .map_err(|e| format!("list: {e}"));
    let _ = cal.call_method("Close", &());
    Ok(objects?
        .iter()
        .flat_map(|o| ical::parse_events(o, zone))
        .collect())
}

/// Reads every enabled address book and calendar. A source that fails is
/// logged (by count, never by name) and skipped.
pub fn fetch(conn: &Connection, zone: Tz, now: DateTime<Utc>) -> Result<Fetched, String> {
    let from = now - chrono::Duration::days(DAYS_BACK);
    let to = now + chrono::Duration::days(DAYS_AHEAD);
    let mut out = Fetched::default();
    let mut raw_events = Vec::new();
    let mut failed = 0;
    let raw = raw_sources(conn)?;
    out.stuck = stuck_accounts(&raw);
    if !out.stuck.is_empty() {
        log(&format!(
            "accounts: {} account(s) wait for a new sign-in; Online Accounts can redo it",
            out.stuck.len()
        ));
    }
    let readable = raw
        .iter()
        .filter_map(|r| classify_source(&r.data).map(|kind| (r.uid.clone(), kind)));
    for (uid, kind) in readable {
        match kind {
            SourceKind::AddressBook => match read_book(conn, &uid) {
                Ok(mut c) => out.contacts.append(&mut c),
                Err(e) => {
                    failed += 1;
                    log(&format!("accounts: an address book failed: {e}"));
                }
            },
            SourceKind::Calendar => match read_calendar(conn, &uid, zone, from, to) {
                Ok(mut e) => raw_events.append(&mut e),
                Err(e) => {
                    failed += 1;
                    log(&format!("accounts: a calendar failed: {e}"));
                }
            },
        }
    }
    out.events = recur::expand(&raw_events, from, to);
    log(&format!(
        "accounts: read {} contacts, {} events, {failed} sources failed",
        out.contacts.len(),
        out.events.len()
    ));
    Ok(out)
}

#[derive(Default)]
pub struct Shared {
    pub contacts: Arc<Vec<Contact>>,
    pub events: Arc<Vec<Event>>,
    /// Accounts that need signing in again, from [`stuck_accounts`].
    pub stuck: Vec<String>,
    /// Bumped on every successful refresh; 0 until the first.
    pub version: u64,
}

#[derive(Clone)]
pub struct Handle {
    pub shared: Arc<Mutex<Shared>>,
    tx: Sender<()>,
}

impl Handle {
    /// Asks for a refresh if the snapshot is stale. Returns at once.
    pub fn poke(&self) {
        let _ = self.tx.send(());
    }

    /// The accounts that need signing in again, as of the last refresh. Empty
    /// while the refresh thread holds the lock.
    pub fn stuck(&self) -> Vec<String> {
        self.shared
            .try_lock()
            .map(|s| s.stuck.clone())
            .unwrap_or_default()
    }
}

/// A handle with no thread behind it: the snapshot stays empty.
pub fn disabled() -> Handle {
    let (tx, _) = mpsc::channel::<()>();
    Handle {
        shared: Arc::new(Mutex::new(Shared::default())),
        tx,
    }
}

/// Starts the refresh thread. `zone` names the zone for times written without
/// one; it is read at each refresh.
pub fn spawn(zone: fn() -> Tz) -> Handle {
    let shared = Arc::new(Mutex::new(Shared::default()));
    let (tx, rx) = mpsc::channel::<()>();
    let for_thread = shared.clone();
    let spawned = std::thread::Builder::new()
        .name("eds".into())
        .spawn(move || {
            let mut conn: Option<Connection> = None;
            let mut last_attempt: Option<Instant> = None;
            loop {
                let due = last_attempt.is_none_or(|t| t.elapsed() >= STALE_AFTER);
                if due {
                    last_attempt = Some(Instant::now());
                    if conn.is_none() {
                        conn = Connection::session().ok();
                    }
                    match conn.as_ref().map(|c| fetch(c, zone(), Utc::now())) {
                        Some(Ok(f)) => {
                            let mut s = for_thread.lock().unwrap();
                            s.contacts = Arc::new(f.contacts);
                            s.events = Arc::new(f.events);
                            s.stuck = f.stuck;
                            s.version += 1;
                        }
                        Some(Err(e)) => {
                            log(&format!("accounts: Evolution Data Server unavailable: {e}"))
                        }
                        None => log("accounts: no session bus"),
                    }
                }
                // A poke arriving early is answered by the next lap's staleness check.
                let wait = last_attempt
                    .map_or(REFRESH_EVERY, |t| REFRESH_EVERY.saturating_sub(t.elapsed()));
                match rx.recv_timeout(wait) {
                    Ok(()) => {
                        // Drain pokes that piled up.
                        while rx.try_recv().is_ok() {}
                    }
                    Err(RecvTimeoutError::Timeout) => last_attempt = None,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        });
    if let Err(e) = spawned {
        log(&format!("accounts: cannot start the refresh thread: {e}"));
    }
    Handle { shared, tx }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_are_told_apart_by_their_section() {
        let book = "[Data Source]\nDisplayName=Personal\nEnabled=true\n\n[Address Book]\nBackendName=google\n";
        let cal = "[Data Source]\nEnabled=true\n\n[Calendar]\nBackendName=caldav\n";
        let tasks = "[Data Source]\nEnabled=true\n\n[Task List]\nBackendName=caldav\n";
        let account = "[Data Source]\nEnabled=true\n\n[Authentication]\nMethod=OAuth2\n";
        assert_eq!(classify_source(book), Some(SourceKind::AddressBook));
        assert_eq!(classify_source(cal), Some(SourceKind::Calendar));
        assert_eq!(classify_source(tasks), None);
        assert_eq!(classify_source(account), None);
    }

    #[test]
    fn disabled_and_networked_backends_are_left_alone() {
        let off = "[Data Source]\nEnabled=false\n[Calendar]\nBackendName=local\n";
        let ldap = "[Data Source]\n[Address Book]\nBackendName=ldap\n";
        let weather = "[Data Source]\n[Calendar]\nBackendName=weather\n";
        let default_on = "[Data Source]\nDisplayName=x\n[Calendar]\nBackendName=local\n";
        assert_eq!(classify_source(off), None);
        assert_eq!(classify_source(ldap), None);
        assert_eq!(classify_source(weather), None);
        assert_eq!(classify_source(default_on), Some(SourceKind::Calendar));
    }

    fn src(uid: &str, data: &str, status: &str) -> RawSource {
        RawSource {
            uid: uid.into(),
            data: data.into(),
            status: status.into(),
        }
    }

    const GOOGLE: &str = "[Data Source]\nDisplayName=me@example.com\nEnabled=true\nParent=\n\n[Collection]\nBackendName=google\nCalendarEnabled=true\n";

    #[test]
    fn an_account_waiting_for_credentials_is_named_by_its_collection() {
        // The shape Evolution Data Server leaves when Google granted no calendar
        // or contacts scope: the collection waits, with no calendars under it.
        let stuck = stuck_accounts(&[
            src("google", GOOGLE, "awaiting-credentials"),
            src(
                "local",
                "[Data Source]\nDisplayName=Personal\n[Calendar]\nBackendName=local\n",
                "",
            ),
        ]);
        assert_eq!(stuck, ["me@example.com"]);
    }

    #[test]
    fn a_connected_account_is_not_stuck() {
        assert!(stuck_accounts(&[src("google", GOOGLE, "connected")]).is_empty());
        assert!(stuck_accounts(&[src("google", GOOGLE, "")]).is_empty());
    }

    #[test]
    fn a_waiting_calendar_names_its_account_once() {
        let cal = |uid: &str| {
            src(
                uid,
                "[Data Source]\nDisplayName=Work\nParent=google\n[Calendar]\nBackendName=caldav\n",
                "awaiting-credentials",
            )
        };
        let stuck = stuck_accounts(&[src("google", GOOGLE, "connected"), cal("a"), cal("b")]);
        assert_eq!(stuck, ["me@example.com"]);
    }

    #[test]
    fn a_disabled_account_is_left_alone() {
        let off = GOOGLE.replace("Enabled=true", "Enabled=false");
        assert!(stuck_accounts(&[src("google", &off, "awaiting-credentials")]).is_empty());
    }
}
