//! Desktop notifications about what the user asked for and could not be shown: the launcher
//! has closed by then.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use zbus::blocking::Connection;
use zbus::zvariant::Value;

use crate::ipc::log;
use crate::superkey::{self, Event, notifications};

const APP: &str = "io.github.prestonbrown.cosmic-ext-sextant";
/// The button's action; "default" is a click on the card itself.
const ACTION: &str = "do";
/// How long a card's button is answered.
pub const ANSWERED_FOR: Duration = Duration::from_secs(5 * 60);
/// The reason COSMIC gives a card that left the screen and stays in the history.
const EXPIRED: u32 = 1;

fn post(conn: &Connection, summary: &str, body: &str, actions: Vec<&str>) -> zbus::Result<u32> {
    let hints: HashMap<&str, Value> = HashMap::new();
    notifications(conn)?.call(
        "Notify",
        &("Sextant", 0u32, APP, summary, body, actions, hints, -1i32),
    )
}

/// Posts a notification.
pub fn say(summary: &str, body: &str) {
    let sent = Connection::session().and_then(|conn| post(&conn, summary, body, Vec::new()));
    if let Err(e) = sent {
        log(&format!("cannot post a notification: {e}"));
    }
}

/// Posts a notification with the button `action`. True when the button was chosen; a click
/// on the card calls `show` and forces nothing, ending the wait when that says false. Blocks until the card is answered, closed,
/// too old, or the notification service that holds it is replaced: for a thread of its own.
pub fn ask(summary: &str, body: &str, action: &str, show: impl Fn() -> bool) -> bool {
    let asked = Connection::session()
        .and_then(|conn| ask_on(&conn, summary, body, action, ANSWERED_FOR, show));
    asked.unwrap_or_else(|e| {
        log(&format!("cannot post a notification: {e}"));
        false
    })
}

fn ask_on(
    conn: &Connection,
    summary: &str,
    body: &str,
    action: &str,
    limit: Duration,
    show: impl Fn() -> bool,
) -> zbus::Result<bool> {
    // Subscribed before the owner is read and the card posted, so neither a change of
    // owner nor an instant answer is missed.
    let changes = zbus::blocking::fdo::DBusProxy::new(conn)?.receive_name_owner_changed()?;
    let signals = notifications(conn)?.receive_all_signals()?;
    let id = post(conn, summary, body, vec!["default", "Show", ACTION, action])?;
    // Card numbers belong to one run of the service: only its owner's signals count.
    let owner = superkey::name_owner(conn)?;
    let (tx, rx) = mpsc::channel();
    superkey::watch_owner(changes, tx.clone());
    superkey::forward_signals(signals, owner, tx);
    let deadline = Instant::now() + limit;
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Event::Action(n, key)) if n == id && key == ACTION => return Ok(true),
            Ok(Event::Action(n, key)) if n == id && key == "default" => {
                if !show() {
                    return Ok(close(conn, id));
                }
            }
            Ok(Event::Closed(n, reason)) if n == id && reason != EXPIRED => return Ok(false),
            Ok(Event::Gone) => return Ok(false),
            Ok(_) => {}
            Err(_) => return Ok(close(conn, id)),
        }
    }
}

/// Takes a card down, so it offers nothing that no one would hear. Always false: the
/// button was not chosen.
fn close(conn: &Connection, id: u32) -> bool {
    let closed: zbus::Result<()> =
        notifications(conn).and_then(|p| p.call("CloseNotification", &(id,)));
    if let Err(e) = closed {
        log(&format!("cannot take a notification down: {e}"));
    }
    false
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::ai::private_bus::PrivateBus;

    #[derive(Default)]
    struct Seen {
        posted: Vec<Vec<String>>,
        closed: Vec<u32>,
    }

    struct Service(Arc<Mutex<Seen>>);

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl Service {
        #[allow(clippy::too_many_arguments)]
        fn notify(
            &self,
            _app: String,
            _replaces: u32,
            _icon: String,
            _summary: String,
            _body: String,
            actions: Vec<String>,
            _hints: HashMap<String, Value<'_>>,
            _timeout: i32,
        ) -> u32 {
            self.0.lock().unwrap().posted.push(actions);
            1
        }

        fn close_notification(&self, id: u32) {
            self.0.lock().unwrap().closed.push(id);
        }
    }

    fn connect(bus: &PrivateBus) -> Connection {
        zbus::blocking::connection::Builder::address(bus.address.as_str())
            .unwrap()
            .build()
            .unwrap()
    }

    fn service(bus: &PrivateBus) -> (Connection, Arc<Mutex<Seen>>) {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let conn = zbus::blocking::connection::Builder::address(bus.address.as_str())
            .unwrap()
            .name("org.freedesktop.Notifications")
            .unwrap()
            .serve_at("/org/freedesktop/Notifications", Service(seen.clone()))
            .unwrap()
            .build()
            .unwrap();
        (conn, seen)
    }

    fn emit(
        conn: &Connection,
        member: &str,
        body: impl serde::Serialize + zbus::zvariant::DynamicType,
    ) {
        conn.emit_signal(
            None::<&str>,
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            member,
            &body,
        )
        .unwrap();
    }

    /// Asks on a bus of its own; `user` acts once the card is posted. The answer, and how
    /// often the window was shown.
    fn ask_with(
        limit: Duration,
        stay: bool,
        user: impl FnOnce(&PrivateBus, &Connection) -> Option<Connection>,
    ) -> (bool, usize, Arc<Mutex<Seen>>) {
        let bus = PrivateBus::empty();
        let (conn, seen) = service(&bus);
        let client = connect(&bus);
        let shown = Arc::new(AtomicUsize::new(0));
        let count = shown.clone();
        let waiting = std::thread::spawn(move || {
            ask_on(&client, "a", "b", "Force quit", limit, || {
                count.fetch_add(1, Ordering::SeqCst);
                stay
            })
            .unwrap()
        });
        for _ in 0..500 {
            if !seen.lock().unwrap().posted.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // The client subscribes to the owner's signals just after posting.
        std::thread::sleep(Duration::from_millis(200));
        // Both services stay on the bus until the wait has ended.
        let _next = user(&bus, &conn);
        let chosen = waiting.join().unwrap();
        (chosen, shown.load(Ordering::SeqCst), seen)
    }

    const LONG: Duration = Duration::from_secs(20);

    #[test]
    fn only_the_button_chooses_and_a_click_on_the_card_shows_the_window() {
        let (chosen, shown, seen) = ask_with(LONG, true, |_, conn| {
            emit(conn, "ActionInvoked", (1u32, "default"));
            emit(conn, "NotificationClosed", (1u32, 2u32));
            None
        });
        assert_eq!((chosen, shown), (false, 1));
        assert_eq!(
            seen.lock().unwrap().posted,
            [["default", "Show", "do", "Force quit"]]
        );
        let (chosen, shown, _) = ask_with(LONG, true, |_, conn| {
            // Off the screen into the history, where the button still works.
            emit(conn, "NotificationClosed", (1u32, 1u32));
            emit(conn, "ActionInvoked", (1u32, "do"));
            None
        });
        assert_eq!((chosen, shown), (true, 0));
    }

    #[test]
    fn a_replaced_notification_service_ends_the_wait() {
        let started = Instant::now();
        let (chosen, _, _) = ask_with(LONG, true, |bus, conn| {
            conn.release_name("org.freedesktop.Notifications").unwrap();
            let (next, _) = service(bus);
            std::thread::sleep(Duration::from_millis(200));
            // Its card numbers start over.
            emit(&next, "ActionInvoked", (1u32, "do"));
            Some(next)
        });
        assert!(!chosen);
        assert!(started.elapsed() < LONG, "it waited out its time");
    }

    #[test]
    fn an_unanswered_card_is_taken_down_after_its_time() {
        let started = Instant::now();
        let (chosen, _, seen) = ask_with(Duration::from_secs(1), true, |_, _| None);
        assert!(!chosen);
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(seen.lock().unwrap().closed, [1]);
        assert_eq!(ANSWERED_FOR, Duration::from_secs(300));
    }

    #[test]
    fn a_click_that_leads_elsewhere_ends_the_wait_and_takes_the_card_down() {
        let started = Instant::now();
        let (chosen, shown, seen) = ask_with(LONG, false, |_, conn| {
            emit(conn, "ActionInvoked", (1u32, "default"));
            None
        });
        assert_eq!((chosen, shown), (false, 1));
        assert!(started.elapsed() < LONG);
        assert_eq!(seen.lock().unwrap().closed, [1]);
    }
}
