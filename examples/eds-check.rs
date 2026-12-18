//! Exercises the Evolution Data Server client against a private EDS instance
//! (see tools/eds-check.sh). It compiles the same `src/accounts/kit` the
//! launcher uses.
//!
//!   eds-check load DIR   creates every DIR/*.vcf contact and DIR/*.ics event
//!   eds-check list       waits for the first snapshot, then prints one line
//!                        per contact and per event occurrence:
//!                        `contact <name> | <emails> | <phones> | <org>`
//!                        `event <start> | <summary> | <location> | <allday>`
//!
//! Event starts print in the zone named by $TZ (UTC when unset).

mod ipc {
    pub fn log(what: &str) {
        let us = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_micros())
            .unwrap_or(0);
        eprintln!("[{us}] {what}");
    }
}

#[allow(dead_code)]
#[path = "../src/accounts/kit/mod.rs"]
mod kit;

use std::time::{Duration, Instant};

use chrono::TimeZone;
use chrono_tz::Tz;
use kit::eds;

fn zone() -> Tz {
    std::env::var("TZ")
        .ok()
        .and_then(|t| t.parse().ok())
        .unwrap_or(Tz::UTC)
}

fn load(dir: &str) -> Result<(), String> {
    use zbus::blocking::{Connection, Proxy};
    let conn = Connection::session().map_err(|e| e.to_string())?;
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    files.sort();
    let open = |name: &str,
                path: &str,
                iface: &str,
                method: &str,
                uid: &str|
     -> Result<Proxy<'static>, String> {
        let (p, n): (String, String) =
            Proxy::new(&conn, name.to_string(), path.to_string(), iface.to_string())
                .map_err(|e| e.to_string())?
                .call(method, &(uid,))
                .map_err(|e| e.to_string())?;
        Proxy::new(
            &conn,
            n,
            p,
            if method == "OpenCalendar" {
                "org.gnome.evolution.dataserver.Calendar"
            } else {
                "org.gnome.evolution.dataserver.AddressBook"
            },
        )
        .map_err(|e| e.to_string())
    };
    let book = open(
        "org.gnome.evolution.dataserver.AddressBook10",
        "/org/gnome/evolution/dataserver/AddressBookFactory",
        "org.gnome.evolution.dataserver.AddressBookFactory",
        "OpenAddressBook",
        "test-book",
    )?;
    book.call_method("Open", &()).map_err(|e| e.to_string())?;
    let cal = open(
        "org.gnome.evolution.dataserver.Calendar8",
        "/org/gnome/evolution/dataserver/CalendarFactory",
        "org.gnome.evolution.dataserver.CalendarFactory",
        "OpenCalendar",
        "test-cal",
    )?;
    cal.call_method("Open", &()).map_err(|e| e.to_string())?;
    for f in files {
        let text = std::fs::read_to_string(&f).map_err(|e| e.to_string())?;
        match f.extension().and_then(|e| e.to_str()) {
            Some("vcf") => {
                let _: Vec<String> = book
                    .call("CreateContacts", &(vec![text], 0u32))
                    .map_err(|e| format!("{}: {e}", f.display()))?;
            }
            Some("ics") => {
                // EDS takes the bare component, not the VCALENDAR around it.
                let from = text.find("BEGIN:VEVENT").ok_or("no VEVENT")?;
                let to = text.find("END:VEVENT").ok_or("no VEVENT")? + "END:VEVENT".len();
                let name = f.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let component = vec![text[from..to].to_string()];
                if name.starts_with("zz-") {
                    // A detached instance of an event created earlier: modify
                    // just that occurrence.
                    cal.call_method("ModifyObjects", &(component, "this", 0u32))
                        .map_err(|e| format!("{}: {e}", f.display()))?;
                } else {
                    let _: Vec<String> = cal
                        .call("CreateObjects", &(component, 0u32))
                        .map_err(|e| format!("{}: {e}", f.display()))?;
                }
            }
            _ => {}
        }
    }
    let _ = book.call_method("Close", &());
    let _ = cal.call_method("Close", &());
    Ok(())
}

fn list() -> Result<(), String> {
    let handle = eds::spawn(zone);
    let started = Instant::now();
    loop {
        if handle.shared.lock().unwrap().version > 0 {
            break;
        }
        if started.elapsed() > Duration::from_secs(60) {
            return Err("no snapshot within 60 s".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let shared = handle.shared.lock().unwrap();
    let mut lines = Vec::new();
    for c in shared.contacts.iter() {
        lines.push(format!(
            "contact {} | {} | {} | {}",
            c.name,
            c.emails.join(","),
            c.phones.join(","),
            c.org
        ));
    }
    let mut events: Vec<_> = shared.events.iter().collect();
    events.sort_by_key(|e| e.start_utc());
    for e in events {
        let start = if e.all_day {
            e.start.format("%Y-%m-%d").to_string()
        } else {
            zone()
                .from_utc_datetime(&e.start_utc().naive_utc())
                .format("%Y-%m-%d %H:%M")
                .to_string()
        };
        lines.push(format!(
            "event {start} | {} | {} | {}",
            e.summary,
            e.location,
            if e.all_day { "allday" } else { "timed" }
        ));
    }
    lines.sort();
    for l in lines {
        println!("{l}");
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("load") if args.len() == 2 => load(&args[1]),
        Some("list") => list(),
        _ => Err("usage: eds-check load DIR | list".into()),
    };
    if let Err(e) = result {
        eprintln!("eds-check: {e}");
        std::process::exit(1);
    }
}
