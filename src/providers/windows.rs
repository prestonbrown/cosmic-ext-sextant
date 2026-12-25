//! Open windows, matched by title and app, and raised on Enter.
//!
//! A background thread keeps its own Wayland connection and tracks windows
//! through `ext_foreign_toplevel_list_v1` plus COSMIC's toplevel info and
//! management protocols. Queries read a snapshot and never wait on it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use cosmic::cctk::cosmic_protocols::toplevel_info::v1::client::zcosmic_toplevel_handle_v1::ZcosmicToplevelHandleV1;
use cosmic::cctk::cosmic_protocols::toplevel_management::v1::client::zcosmic_toplevel_manager_v1;
use cosmic::cctk::sctk::output::{OutputHandler, OutputState};
use cosmic::cctk::sctk::registry::{ProvidesRegistryState, RegistryState};
use cosmic::cctk::sctk::seat::{Capability, SeatHandler, SeatState};
use cosmic::cctk::toplevel_info::{ToplevelInfoHandler, ToplevelInfoState};
use cosmic::cctk::toplevel_management::{ToplevelManagerHandler, ToplevelManagerState};
use cosmic::cctk::wayland_client::globals::registry_queue_init;
use cosmic::cctk::wayland_client::protocol::{wl_output, wl_seat};
use cosmic::cctk::wayland_client::{Connection, QueueHandle, WEnum};
use cosmic::cctk::wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1;
use cosmic::cctk::{self, sctk};
use cosmic::widget::icon;

use super::apps::{self, App};
use super::{Item, Kind, Outcome, Provider, ProviderId};
use crate::fuzzy::{Fuzzy, is_typo};
use crate::ipc::log;

#[derive(Debug, Clone)]
pub struct Window {
    /// The compositor's stable identifier for the window.
    pub id: String,
    pub title: String,
    /// The app's display name when a desktop entry matches, else its app ID.
    pub app: String,
    pub app_id: String,
    pub icon: Option<icon::Handle>,
    handle: Option<ZcosmicToplevelHandleV1>,
}

#[derive(Default)]
struct Shared {
    windows: Vec<Window>,
    /// Bumped on every change, so the provider copies only when needed.
    version: u64,
    control: Option<Control>,
}

struct Control {
    conn: Connection,
    manager: zcosmic_toplevel_manager_v1::ZcosmicToplevelManagerV1,
    seat: Option<wl_seat::WlSeat>,
}

/// The tracked windows, for closing a program's from a worker.
#[derive(Clone)]
pub struct Handle(Arc<Mutex<Shared>>);

impl Handle {
    /// One app ID per open window.
    pub fn app_ids(&self) -> Vec<String> {
        self.0.lock().map_or_else(
            |_| Vec::new(),
            |s| s.windows.iter().map(|w| w.app_id.clone()).collect(),
        )
    }

    /// How many open windows carry one of `app_ids`.
    pub fn open_among(&self, app_ids: &[String]) -> usize {
        self.app_ids()
            .iter()
            .filter(|id| app_ids.contains(id))
            .count()
    }

    /// Raises the first window with one of `app_ids`.
    pub fn show(&self, app_ids: &[String]) {
        let Ok(shared) = self.0.lock() else {
            return;
        };
        let Some(control) = &shared.control else {
            return;
        };
        let window = shared.windows.iter().find(|w| app_ids.contains(&w.app_id));
        if let (Some(handle), Some(seat)) = (window.and_then(|w| w.handle.as_ref()), &control.seat)
        {
            control.manager.activate(handle, seat);
            let _ = control.conn.flush();
        }
    }

    /// Asks the compositor to close the windows with one of `app_ids`, as their close
    /// button would.
    pub fn close(&self, app_ids: &[String]) {
        let Ok(shared) = self.0.lock() else {
            return;
        };
        let Some(control) = &shared.control else {
            log("cannot close windows: the compositor offers no way");
            return;
        };
        for w in shared
            .windows
            .iter()
            .filter(|w| app_ids.contains(&w.app_id))
        {
            if let Some(handle) = &w.handle {
                control.manager.close(handle);
            }
        }
        let _ = control.conn.flush();
    }
}

pub struct Windows {
    shared: Arc<Mutex<Shared>>,
    snapshot: Vec<Window>,
    version: u64,
    fuzzy: Fuzzy,
}

impl Windows {
    /// Starts the tracking thread. Without the protocols (not COSMIC) the
    /// provider stays empty.
    pub fn start() -> Windows {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let for_thread = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("windows".into())
            .spawn(move || {
                if let Err(e) = track(for_thread) {
                    log(&format!("window list unavailable: {e}"));
                }
            });
        if let Err(e) = spawned {
            log(&format!("cannot start window tracking: {e}"));
        }
        Windows::with_shared(shared)
    }

    pub fn handle(&self) -> Handle {
        Handle(self.shared.clone())
    }

    /// A list nothing fills.
    #[cfg(test)]
    pub fn empty() -> Windows {
        Windows::with_shared(Arc::default())
    }

    fn with_shared(shared: Arc<Mutex<Shared>>) -> Windows {
        Windows {
            shared,
            snapshot: Vec::new(),
            version: 0,
            fuzzy: Fuzzy::default(),
        }
    }

    /// Copies the tracker's list if it changed. A lock held by the tracker at
    /// this instant means one keystroke searches the previous list.
    fn refresh(&mut self) {
        if let Ok(shared) = self.shared.try_lock()
            && shared.version != self.version
        {
            self.snapshot = shared.windows.clone();
            self.version = shared.version;
        }
    }
}

impl Provider for Windows {
    fn id(&self) -> ProviderId {
        ProviderId::Windows
    }

    fn query(&mut self, query: &str) -> Vec<Item> {
        self.refresh();
        let Some(q) = self.fuzzy.prepare(query) else {
            return Vec::new();
        };
        let mut items = Vec::new();
        for w in &self.snapshot {
            let mut score = self
                .fuzzy
                .name_score(&q, &w.title)
                .max(self.fuzzy.score(&q, &w.app));
            if score.is_none_or(is_typo) {
                score = score.max(self.fuzzy.typo_score(&q, &w.app));
            }
            let Some(score) = score else { continue };
            items.push(Item {
                provider: ProviderId::Windows,
                key: format!("window:{}", w.id),
                title: w.title.clone(),
                subtitle: Some(format!("{} · open window", w.app)),
                icon: w.icon.clone(),
                score,
                kind: Kind::Window,
            });
        }
        items
    }

    fn activate(&self, item: &Item) -> Outcome {
        let id = item.key.strip_prefix("window:").unwrap_or(&item.key);
        let Some(handle) = self
            .snapshot
            .iter()
            .find(|w| w.id == id)
            .and_then(|w| w.handle.clone())
        else {
            return Outcome::Nothing;
        };
        let Ok(shared) = self.shared.lock() else {
            return Outcome::Nothing;
        };
        let Some(control) = &shared.control else {
            return Outcome::Nothing;
        };
        let Some(seat) = &control.seat else {
            return Outcome::Nothing;
        };
        control.manager.activate(&handle, seat);
        let _ = control.conn.flush();
        Outcome::Done
    }
}

/// Runs the tracker until the connection ends.
fn track(shared: Arc<Mutex<Shared>>) -> Result<(), Box<dyn std::error::Error>> {
    let conn = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init(&conn)?;
    let qh = queue.handle();
    let registry_state = RegistryState::new(&globals);
    let info = ToplevelInfoState::try_new(&registry_state, &qh)
        .ok_or("no ext_foreign_toplevel_list_v1")?;
    let manager = ToplevelManagerState::try_new(&registry_state, &qh);
    let locales = cosmic::desktop::fde::get_languages_from_env();
    let desktops = cosmic::desktop::fde::current_desktop().unwrap_or_default();
    let mut state = Tracker {
        registry_state,
        output_state: OutputState::new(&globals, &qh),
        seat_state: SeatState::new(&globals, &qh),
        info,
        manager_state: None,
        apps: apps::load(cosmic::desktop::fde::default_paths(), &locales, &desktops),
        icons: HashMap::new(),
        shared: shared.clone(),
    };
    queue.roundtrip(&mut state)?;
    if let Some(m) = manager {
        let seat = state.seat_state.seats().next();
        shared.lock().unwrap().control = Some(Control {
            conn: conn.clone(),
            manager: m.manager.clone(),
            seat,
        });
        state.manager_state = Some(m);
    }
    loop {
        queue.blocking_dispatch(&mut state)?;
    }
}

struct Tracker {
    registry_state: RegistryState,
    output_state: OutputState,
    seat_state: SeatState,
    info: ToplevelInfoState,
    manager_state: Option<ToplevelManagerState>,
    apps: Vec<App>,
    /// Resolved per app ID once: icon lookups touch the disk.
    icons: HashMap<String, (String, Option<icon::Handle>)>,
    shared: Arc<Mutex<Shared>>,
}

impl Tracker {
    fn publish(&mut self) {
        let mut windows = Vec::new();
        for t in self.info.toplevels() {
            if !self.icons.contains_key(&t.app_id) {
                let resolved = resolve_app(&self.apps, &t.app_id);
                self.icons.insert(t.app_id.clone(), resolved);
            }
            let (app, icon) = self.icons[&t.app_id].clone();
            windows.push(Window {
                id: t.identifier.clone(),
                title: t.title.clone(),
                app,
                app_id: t.app_id.clone(),
                icon,
                handle: t.cosmic_toplevel.clone(),
            });
        }
        if let Ok(mut shared) = self.shared.lock() {
            shared.windows = windows;
            shared.version += 1;
        }
    }
}

/// The app's name and icon for a window's app ID: the desktop entry with that
/// ID (or whose program has that name), else the ID itself as an icon name.
pub fn resolve_app(apps: &[App], app_id: &str) -> (String, Option<icon::Handle>) {
    let found = apps
        .iter()
        .find(|a| a.id.eq_ignore_ascii_case(app_id))
        .or_else(|| {
            apps.iter().find(|a| {
                a.exec
                    .split_whitespace()
                    .next()
                    .and_then(|p| p.rsplit('/').next())
                    .is_some_and(|bin| bin.eq_ignore_ascii_case(app_id))
            })
        });
    match found {
        Some(a) => (a.name.clone(), a.icon.as_deref().map(apps::icon_handle)),
        None if app_id.is_empty() => (String::from("Window"), None),
        None => (app_id.to_string(), Some(apps::icon_handle(app_id))),
    }
}

impl ToplevelInfoHandler for Tracker {
    fn toplevel_info_state(&mut self) -> &mut ToplevelInfoState {
        &mut self.info
    }
    fn new_toplevel(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &ExtForeignToplevelHandleV1,
    ) {
    }
    fn update_toplevel(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &ExtForeignToplevelHandleV1,
    ) {
    }
    fn toplevel_closed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &ExtForeignToplevelHandleV1,
    ) {
        self.publish();
    }
    fn info_done(&mut self, _: &Connection, _: &QueueHandle<Self>) {
        self.publish();
    }
}

impl ToplevelManagerHandler for Tracker {
    fn toplevel_manager_state(&mut self) -> &mut ToplevelManagerState {
        self.manager_state
            .as_mut()
            .expect("manager events arrive only after it is bound")
    }
    fn capabilities(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: Vec<WEnum<zcosmic_toplevel_manager_v1::ZcosmicToplelevelManagementCapabilitiesV1>>,
    ) {
    }
}

impl SeatHandler for Tracker {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        _: Capability,
    ) {
    }
    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        _: Capability,
    ) {
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl OutputHandler for Tracker {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl ProvidesRegistryState for Tracker {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    sctk::registry_handlers!(OutputState, SeatState);
}

sctk::delegate_output!(Tracker);
sctk::delegate_seat!(Tracker);
sctk::delegate_registry!(Tracker);
cctk::delegate_toplevel_info!(Tracker);
cctk::delegate_toplevel_manager!(Tracker);

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: &str, title: &str, app: &str) -> Window {
        Window {
            id: id.into(),
            title: title.into(),
            app: app.into(),
            app_id: app.to_lowercase(),
            icon: None,
            handle: None,
        }
    }

    fn provider(windows: Vec<Window>) -> Windows {
        let shared = Arc::new(Mutex::new(Shared {
            windows,
            version: 1,
            control: None,
        }));
        Windows::with_shared(shared)
    }

    #[test]
    fn finds_a_window_by_title_or_by_app() {
        let mut p = provider(vec![
            window("1", "Pull request #455 — Mozilla Firefox", "Firefox"),
            window("2", "user@host: ~/Code", "Ghostty"),
        ]);
        let titles =
            |p: &mut Windows, q| p.query(q).into_iter().map(|i| i.title).collect::<Vec<_>>();
        assert_eq!(
            titles(&mut p, "pull request"),
            vec!["Pull request #455 — Mozilla Firefox"]
        );
        assert_eq!(titles(&mut p, "ghostty"), vec!["user@host: ~/Code"]);
        assert!(titles(&mut p, "zzz").is_empty());
    }

    #[test]
    fn a_typo_finds_a_window_by_title_or_by_app() {
        let mut p = provider(vec![window("1", "Inbox", "Thunderbird")]);
        assert_eq!(p.query("inbix").len(), 1);
        assert_eq!(p.query("thundrebird").len(), 1);
    }

    #[test]
    fn a_windows_whole_app_name_counts_above_the_beginning_of_a_title_word() {
        let mut p = provider(vec![window("1", "Dentists nearby", "Dentist")]);
        assert_eq!(p.query("dentsit")[0].score, 40);
    }

    #[test]
    fn a_changed_window_list_is_picked_up_on_the_next_query() {
        let mut p = provider(vec![window("1", "Old title", "App")]);
        assert_eq!(p.query("old").len(), 1);
        {
            let mut s = p.shared.lock().unwrap();
            s.windows = vec![window("1", "New title", "App")];
            s.version += 1;
        }
        assert!(p.query("old").is_empty());
        assert_eq!(p.query("new").len(), 1);
    }

    #[test]
    fn activating_without_a_compositor_does_nothing() {
        let mut p = provider(vec![window("1", "Editor", "App")]);
        let item = p.query("editor").remove(0);
        assert_eq!(p.activate(&item), Outcome::Nothing);
    }

    #[test]
    fn an_app_id_resolves_to_the_desktop_entry_name() {
        let entry = |id: &str, body: &str| {
            let text = format!("[Desktop Entry]\nType=Application\n{body}");
            let de = cosmic::desktop::fde::DesktopEntry::from_str(
                std::path::PathBuf::from(format!("/x/{id}.desktop")),
                &text,
                None::<&[&str]>,
            )
            .unwrap();
            App::from_entry(&de, &[], &[]).unwrap()
        };
        let apps = vec![
            entry("org.mozilla.firefox", "Name=Firefox\nExec=firefox %u"),
            entry(
                "com.mitchellh.ghostty",
                "Name=Ghostty\nExec=/usr/local/bin/ghostty",
            ),
        ];
        assert_eq!(resolve_app(&apps, "org.mozilla.firefox").0, "Firefox");
        assert_eq!(resolve_app(&apps, "ghostty").0, "Ghostty");
        assert_eq!(resolve_app(&apps, "unknown.app").0, "unknown.app");
        assert_eq!(resolve_app(&apps, "").0, "Window");
    }

    #[test]
    fn open_windows_are_counted_by_app_id() {
        let p = provider(vec![
            window("1", "a", "Editor"),
            window("2", "b", "Editor"),
            window("3", "c", "Terminal"),
        ]);
        let handle = p.handle();
        assert_eq!(handle.app_ids(), ["editor", "editor", "terminal"]);
        assert_eq!(handle.open_among(&["editor".into()]), 2);
        assert_eq!(handle.open_among(&["gone".into()]), 0);
    }
}
