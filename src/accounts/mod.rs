//! Accounts: contacts and calendar events read from Evolution Data Server
//! (which syncs Google, Microsoft 365, Nextcloud and the like once the user
//! adds the account), searched locally.

pub mod calendar;
pub mod contacts;
pub mod kit;

pub use calendar::Calendar;
pub use contacts::Contacts;

use kit::eds;
pub use kit::eds::Handle;

use crate::providers::answers::local_zone;
use crate::providers::{Item, Kind, Outcome, ProviderId};

/// The key of the row warning that an account needs signing in again.
pub const SIGN_IN_KEY: &str = "hint:accounts-sign-in";

/// The row shown on an empty query while [`Handle::stuck`] names accounts.
pub fn sign_in_row(stuck: &[String]) -> Item {
    Item {
        provider: ProviderId::Contacts,
        key: SIGN_IN_KEY.to_string(),
        title: "Contacts and calendar can't sync".to_string(),
        subtitle: Some(format!(
            "{} needs signing in again, with every permission allowed · Enter opens Online Accounts",
            stuck.join(", ")
        )),
        icon: Some(
            cosmic::widget::icon::from_name("dialog-warning")
                .size(32)
                .handle(),
        ),
        score: 0,
        kind: Kind::Action,
    }
}

/// What Enter on [`sign_in_row`] does.
pub fn sign_in_outcome() -> Outcome {
    Outcome::Spawn(vec!["gnome-online-accounts-gtk".to_string()])
}

/// The two providers sharing one refresh thread.
pub struct Accounts {
    pub contacts: Contacts,
    pub calendar: Calendar,
    handle: Handle,
}

impl Accounts {
    /// Starts reading Evolution Data Server in the background. Without it the
    /// providers return nothing. SEXTANT_NO_ACCOUNTS=1 (test runs, which share
    /// the user's session bus) leaves the user's contacts and calendars unread.
    pub fn start() -> Accounts {
        let handle = if std::env::var_os("SEXTANT_NO_ACCOUNTS").is_some() {
            eds::disabled()
        } else {
            eds::spawn(local_zone)
        };
        Accounts {
            contacts: Contacts::new(handle.shared.clone()),
            calendar: Calendar::new(handle.shared.clone()),
            handle,
        }
    }

    /// A clone of the refresh handle, to keep after the providers are moved
    /// into the engine. Call [`Handle::poke`] on it when the launcher opens: it
    /// refreshes the snapshot if that is more than two minutes old, and
    /// returns at once.
    pub fn handle(&self) -> Handle {
        self.handle.clone()
    }
}
