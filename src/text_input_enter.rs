//! Tells when the compositor turns text input on for one of the launcher's surfaces.
//!
//! The compositor does so with a text input "enter": when the keyboard comes to a surface while
//! there is an input method, and when an input method appears under a surface that already has
//! the keyboard. The client must answer each with "enable", but the toolkit drops the event.
//! Every text input object of a client hears it, so one more of them, never enabled, on the
//! toolkit's own connection, is enough to listen.

use std::ffi::c_void;

use cosmic::iced::futures::{Stream, stream};
use tokio::sync::mpsc;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_manager_v3::{
    self, ZwpTextInputManagerV3,
};
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::{self, ZwpTextInputV3};

use crate::ipc::log;

struct Listener(mpsc::UnboundedSender<()>);

/// One item for each "enter". The stream is empty on a compositor without text input.
///
/// # Safety
///
/// `display` is a `wl_display` that stays connected for as long as the process runs.
pub unsafe fn enters(display: *mut c_void) -> impl Stream<Item = ()> + Send + 'static {
    // SAFETY: the caller's promise; the toolkit reads this display from several threads already.
    let backend = unsafe { wayland_backend::client::Backend::from_foreign_display(display.cast()) };
    let (tx, rx) = mpsc::unbounded_channel();
    let spawned = std::thread::Builder::new()
        .name("text-input".into())
        .spawn(move || {
            if let Err(e) = listen(Connection::from_backend(backend), tx) {
                log(&format!("text input: not listening: {e}"));
            }
        });
    if let Err(e) = spawned {
        log(&format!("text input: cannot start a thread: {e}"));
    }
    stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|e| (e, rx)) })
}

fn listen(
    connection: Connection,
    tx: mpsc::UnboundedSender<()>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (globals, mut queue) = registry_queue_init::<Listener>(&connection)?;
    let handle = queue.handle();
    let seat: WlSeat = globals.bind(&handle, 1..=1, ())?;
    let manager: ZwpTextInputManagerV3 = globals.bind(&handle, 1..=1, ())?;
    let _input = manager.get_text_input(&seat, &handle, ());
    let mut listener = Listener(tx);
    loop {
        queue.blocking_dispatch(&mut listener)?;
    }
}

impl Dispatch<ZwpTextInputV3, ()> for Listener {
    fn event(
        listener: &mut Self,
        _: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_text_input_v3::Event::Enter { .. } = event {
            // Nobody to tell only when the service is ending.
            let _ = listener.0.send(());
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Listener {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for Listener {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpTextInputManagerV3, ()> for Listener {
    fn event(
        _: &mut Self,
        _: &ZwpTextInputManagerV3,
        _: zwp_text_input_manager_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
