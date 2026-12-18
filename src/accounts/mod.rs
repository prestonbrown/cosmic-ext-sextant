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
