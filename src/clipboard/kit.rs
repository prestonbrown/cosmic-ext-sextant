//! The parts of clipboard history that need nothing from the launcher: MIME
//! policy, the on-disk store, the applet import and the Wayland watcher. They
//! live apart from the provider so `examples/clipboard-check.rs` can compile
//! exactly this code (with its own `crate::ipc::log`) and drive it in a test
//! desktop.

pub mod import;
pub mod mime;
pub mod store;
pub mod watch;
