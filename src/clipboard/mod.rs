//! Clipboard history: a watcher thread records copies into a private store,
//! and [`Clipboard`] searches them and puts one back on Enter.

// Nothing in app.rs calls this yet.

#[path = "kit.rs"]
mod kit;
mod provider;

pub use provider::{Clipboard, Controls, ago, format_bytes, is_pinned, with_pin};
