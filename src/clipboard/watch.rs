//! The clipboard watcher: one thread with its own Wayland connection (apart
//! from the UI toolkit's) that records every copy through the data-control
//! protocol and puts a stored entry back on the clipboard when asked.
//!
//! `ext_data_control_v1` is used when the compositor has it, else the older
//! `zwlr_data_control_v1`. The two generate distinct but identical types, so
//! the protocol-specific code is a macro-generated set of thin `Dispatch`
//! impls and small enum wrappers; offer handling, MIME choice, reading,
//! storing and restoring are written once, against the wrappers.
//!
//! The thread owns the [`Store`] and publishes a snapshot (`Shared`) after
//! each change. Other threads never touch the store: they read the snapshot
//! and send [`Cmd`]s, which wake the thread through an eventfd.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1, ext_data_control_manager_v1, ext_data_control_offer_v1,
    ext_data_control_source_v1,
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1, zwlr_data_control_manager_v1, zwlr_data_control_offer_v1,
    zwlr_data_control_source_v1,
};

use super::mime::{self, Pick};
use super::store::{Added, Entry, Store, now_ms};
use crate::ipc::log;

/// A source that doesn't finish writing within this is dropped.
const READ_TIMEOUT: Duration = Duration::from_secs(2);
/// A paste target that doesn't read within this is given up on.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// What the other threads can ask of the watcher.
#[derive(Debug)]
pub enum Cmd {
    /// Put the entry back on the clipboard and make it the newest.
    Restore(u64),
    Pin(u64, bool),
    Delete(u64),
    Clear {
        keep_pinned: bool,
    },
    /// Keep unpinned entries this long (None: forever) and drop older ones now.
    Retention {
        max_age_ms: Option<i64>,
    },
    /// Record new copies, or stop recording them; saved history stays.
    Recording(bool),
    /// Import the clipboard applet's history database.
    Import(PathBuf),
    /// Ends the thread; examples/clipboard-check stops with it.
    #[allow(dead_code)]
    Quit,
}

/// The entries as of the last change, newest first.
#[derive(Default)]
pub struct Shared {
    pub entries: Vec<Entry>,
    /// Bumped on every change, so readers copy only when needed.
    pub version: u64,
}

#[derive(Clone)]
pub struct Handle {
    tx: Sender<Cmd>,
    wake: Arc<OwnedFd>,
    pub shared: Arc<Mutex<Shared>>,
}

impl Handle {
    pub fn send(&self, cmd: Cmd) {
        if self.tx.send(cmd).is_ok() {
            let one: u64 = 1;
            // SAFETY: writes 8 bytes from a live u64 to an eventfd we own.
            unsafe {
                libc::write(self.wake.as_raw_fd(), (&one as *const u64).cast(), 8);
            }
        }
    }
}

/// Starts the watcher thread on the store in `dir`. Without data control (not
/// COSMIC or a wlroots compositor) the thread still serves the store.
pub fn spawn(dir: PathBuf) -> io::Result<Handle> {
    // SAFETY: plain syscall; the result is checked and wrapped once.
    let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd is a fresh valid descriptor nobody else owns.
    let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(fd) });
    let (tx, rx) = channel();
    let shared = Arc::new(Mutex::new(Shared::default()));
    let handle = Handle {
        tx,
        wake: wake.clone(),
        shared: shared.clone(),
    };
    std::thread::Builder::new()
        .name("clipboard".into())
        .spawn(move || run(dir, shared, rx, wake))?;
    Ok(handle)
}

// ---- protocol wrappers ------------------------------------------------------

macro_rules! each {
    ($self:expr, $x:ident => $e:expr) => {
        match $self {
            Self::Ext($x) => $e,
            Self::Wlr($x) => $e,
        }
    };
}

#[derive(Clone)]
enum Offer {
    Ext(ext_data_control_offer_v1::ExtDataControlOfferV1),
    Wlr(zwlr_data_control_offer_v1::ZwlrDataControlOfferV1),
}

impl Offer {
    fn id(&self) -> ObjectId {
        each!(self, o => o.id())
    }
    fn receive(&self, mime: String, fd: BorrowedFd<'_>) {
        each!(self, o => o.receive(mime, fd))
    }
    fn destroy(&self) {
        each!(self, o => o.destroy())
    }
}

#[derive(Clone)]
enum Source {
    Ext(ext_data_control_source_v1::ExtDataControlSourceV1),
    Wlr(zwlr_data_control_source_v1::ZwlrDataControlSourceV1),
}

impl Source {
    fn id(&self) -> ObjectId {
        each!(self, s => s.id())
    }
    fn offer(&self, mime: String) {
        each!(self, s => s.offer(mime))
    }
    fn destroy(&self) {
        each!(self, s => s.destroy())
    }
}

enum Device {
    Ext(ext_data_control_device_v1::ExtDataControlDeviceV1),
    Wlr(zwlr_data_control_device_v1::ZwlrDataControlDeviceV1),
}

impl Device {
    fn set_selection(&self, source: &Source) {
        match (self, source) {
            (Device::Ext(d), Source::Ext(s)) => d.set_selection(Some(s)),
            (Device::Wlr(d), Source::Wlr(s)) => d.set_selection(Some(s)),
            _ => {}
        }
    }
}

enum Manager {
    Ext(ext_data_control_manager_v1::ExtDataControlManagerV1),
    Wlr(zwlr_data_control_manager_v1::ZwlrDataControlManagerV1),
}

impl Manager {
    fn device(&self, seat: &wl_seat::WlSeat, qh: &QueueHandle<State>) -> Device {
        match self {
            Manager::Ext(m) => Device::Ext(m.get_data_device(seat, qh, ())),
            Manager::Wlr(m) => Device::Wlr(m.get_data_device(seat, qh, ())),
        }
    }
    fn source(&self, qh: &QueueHandle<State>) -> Source {
        match self {
            Manager::Ext(m) => Source::Ext(m.create_data_source(qh, ())),
            Manager::Wlr(m) => Source::Wlr(m.create_data_source(qh, ())),
        }
    }
}

/// The identical `Dispatch` impls for one protocol's four object types.
macro_rules! data_control_dispatch {
    ($variant:ident, $mgr:ty, $dev_mod:ident, $dev:ty, $off_mod:ident, $off:ty, $src_mod:ident, $src:ty) => {
        impl Dispatch<$mgr, ()> for State {
            fn event(
                _: &mut Self,
                _: &$mgr,
                _: <$mgr as Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }

        impl Dispatch<$dev, ()> for State {
            fn event(
                state: &mut Self,
                _: &$dev,
                event: $dev_mod::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                match event {
                    $dev_mod::Event::DataOffer { id } => state.on_new_offer(Offer::$variant(id)),
                    $dev_mod::Event::Selection { id } => {
                        state.on_selection(id.map(Offer::$variant))
                    }
                    $dev_mod::Event::PrimarySelection { id } => {
                        state.on_primary_selection(id.map(Offer::$variant))
                    }
                    $dev_mod::Event::Finished => state.finished = true,
                    _ => {}
                }
            }

            event_created_child!(State, $dev, [
                $dev_mod::EVT_DATA_OFFER_OPCODE => ($off, ()),
            ]);
        }

        impl Dispatch<$off, ()> for State {
            fn event(
                state: &mut Self,
                offer: &$off,
                event: $off_mod::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                if let $off_mod::Event::Offer { mime_type } = event {
                    state.on_offer_mime(offer.id(), mime_type);
                }
            }
        }

        impl Dispatch<$src, ()> for State {
            fn event(
                state: &mut Self,
                source: &$src,
                event: $src_mod::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                match event {
                    $src_mod::Event::Send { mime_type, fd } => {
                        state.on_send(&Source::$variant(source.clone()), &mime_type, fd)
                    }
                    $src_mod::Event::Cancelled => {
                        state.on_cancelled(&Source::$variant(source.clone()))
                    }
                    _ => {}
                }
            }
        }
    };
}

data_control_dispatch!(
    Ext,
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_device_v1,
    ext_data_control_device_v1::ExtDataControlDeviceV1,
    ext_data_control_offer_v1,
    ext_data_control_offer_v1::ExtDataControlOfferV1,
    ext_data_control_source_v1,
    ext_data_control_source_v1::ExtDataControlSourceV1
);
data_control_dispatch!(
    Wlr,
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_device_v1,
    zwlr_data_control_device_v1::ZwlrDataControlDeviceV1,
    zwlr_data_control_offer_v1,
    zwlr_data_control_offer_v1::ZwlrDataControlOfferV1,
    zwlr_data_control_source_v1,
    zwlr_data_control_source_v1::ZwlrDataControlSourceV1
);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

// ---- the watcher ------------------------------------------------------------

/// A copy being read from its source through a pipe.
struct Pending {
    offer: Offer,
    pipe: File,
    buf: Vec<u8>,
    pick: Pick,
    deadline: Instant,
}

/// What Sextant itself put on the clipboard, served until someone replaces it.
struct Own {
    source: Source,
    data: Arc<Vec<u8>>,
}

struct State {
    store: Store,
    shared: Arc<Mutex<Shared>>,
    qh: Option<QueueHandle<State>>,
    manager: Option<Manager>,
    device: Option<Device>,
    /// Offers announced but not yet selected, with the MIME types listed so far.
    offers: HashMap<ObjectId, (Offer, Vec<String>)>,
    pending: Option<Pending>,
    own: Option<Own>,
    finished: bool,
    /// Whether new copies are saved.
    recording: bool,
}

/// A pipe whose read end doesn't block; the write end goes to the source.
fn pipe() -> io::Result<(File, OwnedFd)> {
    let mut fds = [0 as RawFd; 2];
    // SAFETY: `fds` has room for the two descriptors pipe2 writes.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both descriptors are fresh and owned by nobody else.
    let (r, w) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    // SAFETY: fcntl on a descriptor we own.
    unsafe {
        let flags = libc::fcntl(r.as_raw_fd(), libc::F_GETFL);
        libc::fcntl(r.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
    Ok((File::from(r), w))
}

/// Waits until `fd` can take a write, up to `timeout`.
fn writable(fd: RawFd, timeout: Duration) -> bool {
    let mut p = libc::pollfd {
        fd,
        events: libc::POLLOUT,
        revents: 0,
    };
    // SAFETY: one valid pollfd.
    unsafe {
        libc::poll(&mut p, 1, timeout.as_millis() as i32) > 0 && p.revents & libc::POLLOUT != 0
    }
}

/// Writes all of `data` to a paste target's pipe, giving up when it stops reading.
fn serve(fd: OwnedFd, data: Arc<Vec<u8>>) {
    // SAFETY: fcntl on a descriptor we own.
    unsafe {
        let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
        libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
    let mut file = File::from(fd);
    let mut sent = 0;
    let start = Instant::now();
    while sent < data.len() {
        match file.write(&data[sent..]) {
            Ok(n) => sent += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let left = WRITE_TIMEOUT.saturating_sub(start.elapsed());
                if !writable(file.as_raw_fd(), left) {
                    log("clipboard: a paste target stopped reading; gave up");
                    return;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

impl State {
    fn publish(&self) {
        if let Ok(mut s) = self.shared.lock() {
            s.entries = self.store.newest_first();
            s.version += 1;
        }
    }

    fn on_new_offer(&mut self, offer: Offer) {
        self.offers.insert(offer.id(), (offer, Vec::new()));
    }

    fn on_offer_mime(&mut self, id: ObjectId, mime: String) {
        if let Some((_, list)) = self.offers.get_mut(&id) {
            list.push(mime);
        }
    }

    /// The primary selection (middle-click paste) is not history.
    fn on_primary_selection(&mut self, offer: Option<Offer>) {
        if let Some((offer, _)) = offer.and_then(|o| self.offers.remove(&o.id())) {
            offer.destroy();
        }
    }

    fn on_selection(&mut self, offer: Option<Offer>) {
        if let Some(p) = self.pending.take() {
            p.offer.destroy();
        }
        let Some((offer, mimes)) = offer.and_then(|o| self.offers.remove(&o.id())) else {
            return;
        };
        if !self.recording {
            offer.destroy();
            return;
        }
        if mime::is_secret(&mimes) {
            log("clipboard: skipped a copy marked secret by its source");
        }
        let Some(pick) = mime::pick(&mimes) else {
            offer.destroy();
            return;
        };
        match pipe() {
            Ok((read, write)) => {
                offer.receive(pick.mime.clone(), write.as_fd());
                // The compositor holds its own copy of the write end; ours must
                // close or the read never sees the end of the data.
                drop(write);
                self.pending = Some(Pending {
                    offer,
                    pipe: read,
                    buf: Vec::new(),
                    pick,
                    deadline: Instant::now() + READ_TIMEOUT,
                });
            }
            Err(e) => {
                log(&format!("clipboard: cannot make a pipe: {e}"));
                offer.destroy();
            }
        }
    }

    /// Reads what the source has written so far; records the copy at its end.
    fn read_pending(&mut self) {
        let Some(p) = self.pending.as_mut() else {
            return;
        };
        let cap = p.pick.content.max_bytes();
        let mut chunk = [0u8; 64 * 1024];
        let outcome = loop {
            match p.pipe.read(&mut chunk) {
                Ok(0) => break Some(true),
                Ok(n) => {
                    p.buf.extend_from_slice(&chunk[..n]);
                    if p.buf.len() > cap {
                        log(&format!(
                            "clipboard: skipped a {} copy over {} bytes",
                            p.pick.content.as_str(),
                            cap
                        ));
                        break Some(false);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break None,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break Some(false),
            }
        };
        let Some(complete) = outcome else { return };
        let p = self.pending.take().expect("pending was just borrowed");
        p.offer.destroy();
        if complete {
            self.record(&p.pick, &p.buf);
        }
    }

    fn expire_pending(&mut self) {
        if self
            .pending
            .as_ref()
            .is_some_and(|p| Instant::now() >= p.deadline)
        {
            if let Some(p) = self.pending.take() {
                log(&format!(
                    "clipboard: a source did not finish {} in time",
                    p.pick.mime
                ));
                p.offer.destroy();
            }
        }
    }

    fn record(&mut self, pick: &Pick, data: &[u8]) {
        if !self.recording {
            return;
        }
        match self.store.add(pick.content, &pick.mime, data, now_ms()) {
            Ok(Added::New(id)) => log(&format!(
                "clipboard: recorded {} #{id} ({} bytes, {})",
                pick.content.as_str(),
                data.len(),
                pick.mime
            )),
            Ok(Added::Moved(id)) => {
                log(&format!("clipboard: #{id} copied again, moved to the top"))
            }
            Ok(Added::Ignored) => return,
            Err(e) => {
                log(&format!("clipboard: cannot save a copy: {e}"));
                return;
            }
        }
        self.publish();
    }

    fn on_send(&mut self, source: &Source, _mime: &str, fd: OwnedFd) {
        match &self.own {
            Some(own) if own.source.id() == source.id() => {
                let data = own.data.clone();
                let _ = std::thread::Builder::new()
                    .name("clipboard-send".into())
                    .spawn(move || serve(fd, data));
            }
            _ => {}
        }
    }

    fn on_cancelled(&mut self, source: &Source) {
        if self
            .own
            .as_ref()
            .is_some_and(|o| o.source.id() == source.id())
        {
            self.own = None;
        }
        source.destroy();
    }

    fn restore(&mut self, id: u64) {
        let Some(entry) = self.store.get(id).cloned() else {
            return;
        };
        let data = match self.store.read_blob(id) {
            Ok(d) => d,
            Err(e) => {
                log(&format!("clipboard: cannot read #{id}: {e}"));
                return;
            }
        };
        let (Some(manager), Some(device), Some(qh)) = (&self.manager, &self.device, &self.qh)
        else {
            log("clipboard: cannot restore without data control");
            return;
        };
        let source = manager.source(qh);
        for m in mime::restore_mimes(entry.content, &entry.mime) {
            source.offer(m);
        }
        device.set_selection(&source);
        let old = self.own.replace(Own {
            source,
            data: Arc::new(data),
        });
        if let Some(old) = old {
            old.source.destroy();
        }
        let _ = self.store.touch(id, now_ms());
        self.publish();
        log(&format!("clipboard: restored #{id} ({} bytes)", entry.size));
    }

    fn command(&mut self, cmd: Cmd) -> bool {
        let result = match cmd {
            Cmd::Restore(id) => {
                self.restore(id);
                Ok(())
            }
            Cmd::Pin(id, pinned) => self.store.set_pinned(id, pinned),
            Cmd::Delete(id) => self.store.remove(id),
            Cmd::Clear { keep_pinned } => self.store.clear(keep_pinned),
            Cmd::Retention { max_age_ms } => self.store.set_max_age(max_age_ms, now_ms()),
            Cmd::Recording(on) => {
                self.recording = on;
                if !on {
                    // A copy being read right now is not recorded either.
                    if let Some(p) = self.pending.take() {
                        p.offer.destroy();
                    }
                }
                Ok(())
            }
            Cmd::Import(path) => {
                if super::import::already_imported(self.store.dir()) {
                    return true;
                }
                match super::import::import_applet(&mut self.store, &path, now_ms()) {
                    Ok(n) => {
                        super::import::mark_imported(self.store.dir());
                        log(&format!("clipboard: imported {n} entries from the applet"));
                    }
                    Err(e) => log(&format!("clipboard: applet import failed: {e}")),
                }
                Ok(())
            }
            Cmd::Quit => return false,
        };
        if let Err(e) = result {
            log(&format!("clipboard: store error: {e}"));
        }
        self.publish();
        true
    }
}

/// Connects, binds data control and the first seat, and learns the current
/// selection. Errors say why the watcher can't run.
fn connect(state: &mut State) -> Result<(Connection, EventQueue<State>), String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("no Wayland display: {e}"))?;
    let (globals, mut queue) =
        registry_queue_init::<State>(&conn).map_err(|e| format!("registry: {e}"))?;
    let qh = queue.handle();
    let manager = match globals.bind::<ext_data_control_manager_v1::ExtDataControlManagerV1, _, _>(
        &qh,
        1..=1,
        (),
    ) {
        Ok(m) => {
            log("clipboard: using ext_data_control_v1");
            Manager::Ext(m)
        }
        Err(_) => {
            let m = globals
                .bind::<zwlr_data_control_manager_v1::ZwlrDataControlManagerV1, _, _>(
                    &qh,
                    1..=1,
                    (),
                )
                .map_err(|_| "the compositor offers no data control".to_string())?;
            log("clipboard: using zwlr_data_control_v1");
            Manager::Wlr(m)
        }
    };
    let seat = globals
        .bind::<wl_seat::WlSeat, _, _>(&qh, 1..=1, ())
        .map_err(|e| format!("no seat: {e}"))?;
    state.device = Some(manager.device(&seat, &qh));
    state.manager = Some(manager);
    state.qh = Some(qh);
    queue
        .roundtrip(state)
        .map_err(|e| format!("first roundtrip: {e}"))?;
    Ok((conn, queue))
}

fn drain_wake(fd: &OwnedFd) {
    let mut n = 0u64;
    // SAFETY: reads 8 bytes into a live u64 from an eventfd we own.
    unsafe {
        libc::read(fd.as_raw_fd(), (&mut n as *mut u64).cast(), 8);
    }
}

fn run(dir: PathBuf, shared: Arc<Mutex<Shared>>, rx: Receiver<Cmd>, wake: Arc<OwnedFd>) {
    let store = match Store::open(&dir) {
        Ok(mut s) => {
            if let Err(e) = s.expire(super::store::now_ms()) {
                log(&format!("clipboard: cannot drop expired entries: {e}"));
            }
            s
        }
        Err(e) => {
            log(&format!(
                "clipboard: cannot open the store {}: {e}",
                dir.display()
            ));
            return;
        }
    };
    let mut state = State {
        store,
        shared,
        qh: None,
        manager: None,
        device: None,
        offers: HashMap::new(),
        pending: None,
        own: None,
        finished: false,
        recording: true,
    };
    state.publish();
    let mut wl = match connect(&mut state) {
        Ok(w) => Some(w),
        Err(e) => {
            log(&format!("clipboard: not watching: {e}"));
            None
        }
    };
    loop {
        let mut guard = None;
        if let Some((conn, queue)) = wl.as_mut() {
            if let Err(e) = queue.dispatch_pending(&mut state) {
                log(&format!("clipboard: connection lost: {e}"));
                wl = None;
                continue;
            }
            if state.finished {
                log("clipboard: the compositor ended the data device");
                wl = None;
                continue;
            }
            if let Err(e) = conn.flush() {
                if !matches!(&e, wayland_client::backend::WaylandError::Io(io) if io.kind() == io::ErrorKind::WouldBlock)
                {
                    log(&format!("clipboard: connection lost: {e}"));
                    wl = None;
                    continue;
                }
            }
            match queue.prepare_read() {
                Some(g) => guard = Some(g),
                None => continue,
            }
        }
        state.expire_pending();
        let mut fds = vec![libc::pollfd {
            fd: wake.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        }];
        let wayland_at = guard.as_ref().map(|g| {
            fds.push(libc::pollfd {
                fd: g.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
            fds.len() - 1
        });
        let pipe_at = state.pending.as_ref().map(|p| {
            fds.push(libc::pollfd {
                fd: p.pipe.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
            fds.len() - 1
        });
        let timeout_ms = state.pending.as_ref().map_or(-1, |p| {
            p.deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .min(i32::MAX as u128) as i32
                + 1
        });
        // SAFETY: `fds` is a valid array of `len` pollfds.
        let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
        if n < 0 {
            drop(guard);
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            log("clipboard: poll failed; stopping");
            return;
        }
        let ready = |at: Option<usize>| at.is_some_and(|i| fds[i].revents != 0);
        if let Some(g) = guard {
            if ready(wayland_at) {
                if let Err(e) = g.read() {
                    if !matches!(&e, wayland_client::backend::WaylandError::Io(io) if io.kind() == io::ErrorKind::WouldBlock)
                    {
                        log(&format!("clipboard: connection lost: {e}"));
                        wl = None;
                    }
                }
            }
        }
        if ready(pipe_at) {
            state.read_pending();
        }
        if fds[0].revents != 0 {
            drain_wake(&wake);
            while let Ok(cmd) = rx.try_recv() {
                if !state.command(cmd) {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::mime::Content;
    use super::*;

    fn state(tag: &str) -> (State, PathBuf) {
        let dir = std::env::temp_dir().join(format!("sextant-watch-{tag}-{}", std::process::id()));
        let state = State {
            store: Store::open(&dir).unwrap(),
            shared: Arc::new(Mutex::new(Shared::default())),
            qh: None,
            manager: None,
            device: None,
            offers: HashMap::new(),
            pending: None,
            own: None,
            finished: false,
            recording: true,
        };
        (state, dir)
    }

    fn text() -> Pick {
        Pick {
            content: Content::Text,
            mime: "text/plain".into(),
        }
    }

    fn listed(s: &State) -> Vec<String> {
        s.shared
            .lock()
            .unwrap()
            .entries
            .iter()
            .map(|e| e.preview.clone())
            .collect()
    }

    #[test]
    fn recording_off_ignores_new_copies_but_keeps_and_lists_the_history() {
        let (mut s, dir) = state("rec");
        s.record(&text(), b"before");
        assert!(s.command(Cmd::Recording(false)));
        s.record(&text(), b"while off");
        assert_eq!(listed(&s), ["before"]);
        assert!(s.command(Cmd::Recording(true)));
        s.record(&text(), b"after");
        assert_eq!(listed(&s), ["after", "before"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_retention_command_drops_old_entries_at_once_and_publishes() {
        let (mut s, dir) = state("ret");
        let now = now_ms();
        let day = 24 * 60 * 60 * 1000;
        s.store
            .add(Content::Text, "text/plain", b"old", now - 10 * day)
            .unwrap();
        s.store
            .add(Content::Text, "text/plain", b"new", now)
            .unwrap();
        s.store.set_pinned(1, true).unwrap();
        s.store
            .add(Content::Text, "text/plain", b"stale", now - 9 * day)
            .unwrap();
        s.publish();
        assert_eq!(listed(&s).len(), 3);
        assert!(s.command(Cmd::Retention {
            max_age_ms: Some(7 * day)
        }));
        assert_eq!(listed(&s), ["new", "old"], "pinned stays, stale goes");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
