//! Clipboard history: a watcher thread records copies into a private store,
//! and [`Clipboard`] searches them and puts one back on Enter.

// Nothing in app.rs calls this yet.
#![allow(dead_code, unused_imports)]

#[path = "kit.rs"]
mod kit;
mod provider;

pub use kit::watch::Cmd;
pub use provider::Clipboard;
