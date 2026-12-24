//! Desktop notifications about what the user asked for and could not be shown: the launcher
//! has closed by then.

use std::collections::HashMap;

use zbus::zvariant::Value;

use crate::ipc::log;
use crate::superkey::notifications;

const APP: &str = "io.github.prestonbrown.cosmic-ext-sextant";
const ACTION: &str = "do";

fn post(
    conn: &zbus::blocking::Connection,
    summary: &str,
    body: &str,
    actions: Vec<&str>,
) -> zbus::Result<u32> {
    let hints: HashMap<&str, Value> = HashMap::new();
    notifications(conn)?.call(
        "Notify",
        &("Sextant", 0u32, APP, summary, body, actions, hints, -1i32),
    )
}

/// Posts a notification.
pub fn say(summary: &str, body: &str) {
    let sent = zbus::blocking::Connection::session()
        .and_then(|conn| post(&conn, summary, body, Vec::new()));
    if let Err(e) = sent {
        log(&format!("cannot post a notification: {e}"));
    }
}

/// Posts a notification offering `action` and waits for what happens to it. True when the
/// user chose the action or clicked the card, which is all COSMIC's popup allows.
/// Blocks until the card is answered or closed: for a thread of its own.
pub fn ask(summary: &str, body: &str, action: &str) -> bool {
    match ask_on(summary, body, action) {
        Ok(chosen) => chosen,
        Err(e) => {
            log(&format!("cannot post a notification: {e}"));
            false
        }
    }
}

fn ask_on(summary: &str, body: &str, action: &str) -> zbus::Result<bool> {
    let conn = zbus::blocking::Connection::session()?;
    // Subscribed before posting, so an instant answer is not missed.
    let signals = notifications(&conn)?.receive_all_signals()?;
    let id = post(
        &conn,
        summary,
        body,
        vec!["default", action, ACTION, action],
    )?;
    for msg in signals {
        match msg.header().member().map(|m| m.as_str()) {
            Some("ActionInvoked") => {
                let (nid, key): (u32, String) = msg.body().deserialize()?;
                if nid == id && (key == ACTION || key == "default") {
                    return Ok(true);
                }
            }
            Some("NotificationClosed") => {
                let (nid, reason): (u32, u32) = msg.body().deserialize()?;
                // An expired card stays in the notification history, still clickable.
                if nid == id && reason != 1 {
                    return Ok(false);
                }
            }
            _ => {}
        }
    }
    Ok(false)
}
