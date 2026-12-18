//! The resident service: a libcosmic app with no main window that creates the
//! launcher's layer surface on show and destroys it on hide.

use cosmic::app::{Core, Task};
use cosmic::iced::event::{self, Event};
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{
    IcedMargin, IcedOutput, SctkLayerSurfaceSettings,
};
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    self, Anchor, KeyboardInteractivity, Layer,
};
use cosmic::iced::{Length, Limits, Subscription, window};
use cosmic::widget::{self, text_input};
use cosmic::{Application, Element, executor};

use crate::engine::{Engine, Mode};
use crate::frecency::Frecency;
use crate::history::History;
use crate::ipc::{self, Command, log, now_us};
use crate::providers::files::Files;
use crate::providers::{Item, Kind, Outcome, Provider, ProviderId, apps::Apps};

pub const APP_ID: &str = "io.github.prestonbrown.cosmic-ext-sextant";
const WIDTH: u32 = 760;
const HEIGHT: u32 = 480;
/// Result rows drawn at once; the list scrolls past them.
const VISIBLE_ROWS: usize = 8;

#[derive(Debug, Clone)]
pub enum Message {
    Control(Command),
    Query(String),
    /// Up and Down move the selection by one, Page keys by a screen.
    Move(i32),
    Activate,
    /// Ctrl-Enter (Enter submits the field, so this checks the held keys).
    Reveal,
    Modifiers(keyboard::Modifiers),
    /// Ctrl-Y: preview the selected file.
    Preview,
    /// File rows for search number `.0`; None when a newer search superseded it.
    FileResults(u64, Option<Vec<Item>>),
    /// Ctrl-1..4: show only one kind of result; the same key again shows all.
    SetMode(Mode),
    Escape,
    /// A surface drew a frame.
    Frame(window::Id),
    Done,
    /// A provider finished loading in the background.
    Loaded(Loaded),
}

/// A provider handed from a loading task to the app. Taken once.
#[derive(Clone)]
pub struct Loaded(std::sync::Arc<std::sync::Mutex<Option<Box<dyn Provider + Send>>>>);

impl std::fmt::Debug for Loaded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Loaded")
    }
}

pub struct Sextant {
    core: Core,
    /// A permanent, invisible 1×1 surface; see [`anchor_surface`].
    anchor: window::Id,
    surface: Option<window::Id>,
    query: String,
    engine: Engine,
    results: Vec<Item>,
    selected: usize,
    mode: Mode,
    history: History,
    /// How far back Up has gone in the history, while recalling.
    recall: Option<usize>,
    files: Files,
    modifiers: keyboard::Modifiers,
    /// Numbers file searches, so a late answer to an old query is dropped.
    file_search: u64,
    /// The client's send time for the show in progress, until its first frame.
    pending_show: Option<u128>,
    /// `SEXTANT_TRACE=1`: log each applied keystroke, for the speed gate. Off by
    /// default so queries never reach a log file.
    trace: bool,
}

fn search_id() -> widget::Id {
    widget::Id::new("search")
}

impl Sextant {
    fn show(&mut self, sent_us: u128) -> Task<Message> {
        if self.surface.is_some() {
            return Task::none();
        }
        log(&format!("show, sent at {sent_us}"));
        let id = window::Id::unique();
        self.surface = Some(id);
        self.pending_show = Some(sent_us);
        self.query.clear();
        self.results.clear();
        self.selected = 0;
        self.mode = Mode::All;
        self.recall = None;
        self.modifiers = keyboard::Modifiers::empty();
        self.files.opened();
        layer_surface::get_layer_surface(SctkLayerSurfaceSettings {
            id,
            layer: Layer::Overlay,
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
            input_zone: None,
            anchor: Anchor::empty(),
            output: IcedOutput::Active,
            namespace: APP_ID.to_string(),
            margin: IcedMargin::default(),
            size: Some((Some(WIDTH), Some(HEIGHT))),
            exclusive_zone: 0,
            size_limits: Limits::NONE,
        })
    }

    /// Runs the current query: instant rows now, file rows when the worker answers.
    fn refresh(&mut self) -> Task<Message> {
        self.results = self.engine.search(&self.query, self.mode, now_secs());
        self.file_search += 1;
        let (_, text) = crate::engine::scope(&self.query, self.mode);
        // One letter matches most of home: wait for a second.
        if text.trim().chars().count() < 2
            || !crate::engine::searches(&self.query, self.mode, ProviderId::Files)
        {
            return Task::none();
        }
        let n = self.file_search;
        let rx = self.files.search(text);
        cosmic::task::future(async move { Message::FileResults(n, rx.await.ok()) })
    }

    fn hide(&mut self) -> Task<Message> {
        self.pending_show = None;
        match self.surface.take() {
            Some(id) => {
                log("hide");
                layer_surface::destroy_layer_surface(id)
            }
            None => Task::none(),
        }
    }
}

impl Application for Sextant {
    type Executor = executor::Default;
    type Flags = ();
    type Message = Message;
    const APP_ID: &'static str = APP_ID;

    fn core(&self) -> &Core {
        &self.core
    }
    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, _: ()) -> (Self, Task<Message>) {
        log("service ready");
        let trace = std::env::var_os("SEXTANT_TRACE").is_some_and(|v| v == "1");
        let rates = crate::providers::answers::RatesSlot::default();
        crate::providers::answers::start_rates(rates.clone());
        let answers = crate::providers::answers::Answers::new(rates);
        let windows = crate::providers::windows::Windows::start();
        let files = Files::start(
            std::env::var_os("HOME")
                .map(std::path::PathBuf::from)
                .unwrap_or_default(),
        );
        let engine = Engine::new(
            vec![
                Box::new(answers),
                Box::new(windows),
                Box::new(crate::providers::actions::Actions::new()),
                Box::new(crate::providers::web::Web::new()),
                Box::new(files.clone()),
            ],
            Frecency::load(Frecency::default_path()),
        );
        let anchor = window::Id::unique();
        let app = Sextant {
            core,
            anchor,
            surface: None,
            query: String::new(),
            engine,
            results: Vec::new(),
            selected: 0,
            mode: Mode::All,
            history: History::load(History::default_path()),
            recall: None,
            files,
            modifiers: keyboard::Modifiers::empty(),
            file_search: 0,
            pending_show: None,
            trace,
        };
        let load_apps = cosmic::task::future(async {
            let apps = tokio::task::spawn_blocking(|| {
                let started = std::time::Instant::now();
                let apps = Apps::from_system();
                log(&format!(
                    "loaded {} apps in {:.1} ms",
                    apps.len(),
                    started.elapsed().as_secs_f64() * 1000.0
                ));
                Box::new(apps) as Box<dyn Provider + Send>
            })
            .await;
            match apps {
                Ok(p) => {
                    Message::Loaded(Loaded(std::sync::Arc::new(std::sync::Mutex::new(Some(p)))))
                }
                Err(_) => Message::Done,
            }
        });
        (app, Task::batch([anchor_surface(anchor), load_apps]))
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Control(Command::Show { sent_us }) => self.show(sent_us),
            Message::Control(Command::Toggle { sent_us }) => {
                if self.surface.is_some() {
                    self.hide()
                } else {
                    self.show(sent_us)
                }
            }
            Message::Control(Command::Hide) | Message::Escape => self.hide(),
            Message::Query(q) => {
                let started = std::time::Instant::now();
                self.recall = None;
                self.query = q;
                let files = self.refresh();
                if self.trace {
                    let us = started.elapsed().as_micros();
                    log(&format!(
                        "query applied, {} chars, search {us} µs",
                        self.query.chars().count()
                    ));
                }
                self.selected = 0;
                files
            }
            Message::Move(-1)
                if self.selected == 0 && (self.query.is_empty() || self.recall.is_some()) =>
            {
                let back = self.recall.map_or(0, |r| r + 1);
                let Some(q) = self.history.get(back).map(str::to_string) else {
                    return Task::none();
                };
                self.recall = Some(back);
                self.query = q;
                Task::batch([self.refresh(), text_input::move_cursor_to_end(search_id())])
            }
            Message::SetMode(mode) => {
                self.mode = if self.mode == mode { Mode::All } else { mode };
                self.selected = 0;
                self.refresh()
            }
            Message::Move(by) => {
                self.recall = None;
                if !self.results.is_empty() {
                    let last = self.results.len() as i32 - 1;
                    self.selected = (self.selected as i32 + by).clamp(0, last) as usize;
                }
                Task::none()
            }
            Message::Modifiers(m) => {
                self.modifiers = m;
                Task::none()
            }
            Message::Activate if self.modifiers.control() => self.update(Message::Reveal),
            Message::Activate => {
                let Some(item) = self.results.get(self.selected).cloned() else {
                    return Task::none();
                };
                let outcome = self.engine.activate(&item, now_secs());
                self.history.push(&self.query);
                let act = run(outcome);
                Task::batch([act, self.hide()])
            }
            Message::FileResults(n, Some(items))
                if n == self.file_search && self.surface.is_some() =>
            {
                self.engine.merge(&mut self.results, items, now_secs());
                self.selected = self.selected.min(self.results.len().saturating_sub(1));
                Task::none()
            }
            Message::FileResults(..) => Task::none(),
            Message::Reveal | Message::Preview => {
                let Some(item) = self
                    .results
                    .get(self.selected)
                    .filter(|i| i.kind == Kind::File)
                else {
                    return Task::none();
                };
                let outcome = if matches!(message, Message::Reveal) {
                    crate::providers::files::reveal(item)
                } else {
                    crate::providers::files::preview(item)
                };
                if matches!(message, Message::Reveal) {
                    self.history.push(&self.query);
                    let act = run(outcome);
                    return Task::batch([act, self.hide()]);
                }
                run(outcome)
            }
            Message::Done => Task::none(),
            Message::Loaded(Loaded(slot)) => {
                if let Some(p) = slot.lock().ok().and_then(|mut s| s.take()) {
                    self.engine.add(p);
                    if !self.query.is_empty() {
                        return self.refresh();
                    }
                }
                Task::none()
            }
            Message::Frame(id) => {
                // Only the launcher's own first frame: the anchor surface draws too.
                if Some(id) != self.surface {
                    return Task::none();
                }
                let Some(sent) = self.pending_show.take() else {
                    return Task::none();
                };
                let ms = now_us().saturating_sub(sent) as f64 / 1000.0;
                log(&format!(
                    "first frame {ms:.2} ms after the client sent show"
                ));
                // Focus only once the surface exists; a focus task issued with
                // get_layer_surface runs before it and typed keys go nowhere.
                text_input::focus(search_id())
            }
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![control_socket()];
        if self.surface.is_some() {
            subs.push(event::listen_with(key_message));
        }
        if self.pending_show.is_some() {
            subs.push(window::frames().map(|(id, _)| Message::Frame(id)));
        }
        Subscription::batch(subs)
    }

    fn view(&self) -> Element<'_, Message> {
        widget::text("").into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        if id == self.anchor {
            return widget::Space::new().into();
        }
        let input = text_input::search_input("Search apps, files, answers…", &self.query)
            .id(search_id())
            .on_input(Message::Query)
            .on_submit(|_| Message::Activate);
        let first = self.selected.saturating_sub(VISIBLE_ROWS - 1);
        let mut list = widget::Column::new().spacing(2);
        for (i, item) in self
            .results
            .iter()
            .enumerate()
            .skip(first)
            .take(VISIBLE_ROWS)
        {
            list = list.push(row(item, i == self.selected));
        }
        let mut modes = widget::Row::new().spacing(6);
        for (n, m) in Mode::BROWSE.into_iter().enumerate() {
            let label = format!("{}  Ctrl {}", m.label(), n + 1);
            let b = if self.mode == m {
                widget::button::suggested(label)
            } else {
                widget::button::text(label)
            };
            modes = modes.push(b.on_press(Message::SetMode(m)));
        }
        widget::container(
            widget::Column::new()
                .spacing(8)
                .push(input)
                .push(modes)
                .push(list),
        )
        .padding(12)
        .width(Length::Fill)
        .height(Length::Fill)
        .class(cosmic::style::Container::Background)
        .into()
    }
}

/// Keys the launcher handles whether or not the search field consumed them.
fn key_message(event: Event, _status: event::Status, _window: window::Id) -> Option<Message> {
    let (key, modifiers) = match event {
        Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => (key, modifiers),
        Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => {
            return Some(Message::Modifiers(m));
        }
        _ => return None,
    };
    match key.as_ref() {
        Key::Named(Named::Escape) if modifiers.is_empty() => Some(Message::Escape),
        Key::Named(Named::ArrowDown) => Some(Message::Move(1)),
        Key::Named(Named::ArrowUp) => Some(Message::Move(-1)),
        Key::Named(Named::PageDown) => Some(Message::Move(VISIBLE_ROWS as i32)),
        Key::Named(Named::PageUp) => Some(Message::Move(-(VISIBLE_ROWS as i32))),
        Key::Character(c) if modifiers.control() && c == "n" => Some(Message::Move(1)),
        Key::Character(c) if modifiers.control() && c == "y" => Some(Message::Preview),
        Key::Character(c) if modifiers.control() && matches!(c, "1" | "2" | "3" | "4") => {
            let n: usize = c.parse().ok()?;
            Some(Message::SetMode(Mode::BROWSE[n - 1]))
        }
        Key::Character(c) if modifiers.control() && c == "p" => Some(Message::Move(-1)),
        _ => None,
    }
}

/// Serves the control socket for the service's lifetime.
fn control_socket() -> Subscription<Message> {
    use cosmic::iced::futures::SinkExt;
    use cosmic::iced::futures::channel::mpsc::Sender;
    use tokio::io::{AsyncBufReadExt, BufReader};
    struct Socket;
    Subscription::run_with(std::any::TypeId::of::<Socket>(), |_| {
        cosmic::iced::stream::channel(8, |mut output: Sender<Message>| async move {
            let listener = ipc::take_listener()
                .ok_or_else(|| std::io::Error::other("no claimed socket"))
                .and_then(|l| {
                    l.set_nonblocking(true)?;
                    tokio::net::UnixListener::from_std(l)
                });
            let listener = match listener {
                Ok(l) => l,
                Err(e) => {
                    log(&format!("control socket unavailable: {e}"));
                    return;
                }
            };
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    continue;
                };
                let mut lines = BufReader::new(stream).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let Some(cmd) = Command::parse(&line) else {
                        continue;
                    };
                    if output.send(Message::Control(cmd)).await.is_err() {
                        return;
                    }
                }
            }
        })
    })
}

fn now_secs() -> u64 {
    (now_us() / 1_000_000) as u64
}

/// Carries out what a provider decided Enter does.
fn run(outcome: Outcome) -> Task<Message> {
    match outcome {
        Outcome::Launch {
            exec,
            app_id,
            terminal,
        } => cosmic::task::future(async move {
            let env: [(&str, &str); 0] = [];
            cosmic::desktop::spawn_desktop_exec(exec, env, Some(&app_id), terminal).await;
            Message::Done
        }),
        Outcome::Copy(text) => cosmic::iced::clipboard::write(text),
        Outcome::Spawn(argv) => cosmic::task::future(async move {
            if let Some((program, args)) = argv.split_first() {
                let mut cmd = std::process::Command::new(program);
                cmd.args(args);
                if cosmic::process::spawn(cmd).await.is_none() {
                    log(&format!("could not start {program}"));
                }
            }
            Message::Done
        }),
        Outcome::Done | Outcome::Nothing => Task::none(),
    }
}

fn row(item: &Item, selected: bool) -> Element<'_, Message> {
    let mut line = widget::Row::new()
        .spacing(12)
        .align_y(cosmic::iced::Alignment::Center);
    line = match &item.icon {
        Some(h) => line.push(widget::icon(h.clone()).size(32)),
        None => line.push(widget::Space::new().width(32).height(32)),
    };
    let mut text = widget::Column::new().push(widget::text::body(item.title.as_str()));
    if let Some(sub) = &item.subtitle {
        text = text.push(widget::text::caption(sub.as_str()));
    }
    line = line.push(text);
    let style = if selected {
        cosmic::style::Container::Primary
    } else {
        cosmic::style::Container::Transparent
    };
    widget::container(line)
        .padding([6, 10])
        .width(Length::Fill)
        .class(style)
        .into()
}

/// iced connects the clipboard to the first surface that exists and drops it
/// with that surface. Without a lasting surface, every show connects a new
/// clipboard and every hide drops it: an answer copied with Enter vanishes when
/// the launcher closes, and a hide right after a show races the dropped
/// clipboard's Wayland objects and crashes the service. This 1×1 transparent
/// surface takes no input and keeps one clipboard for the service's lifetime.
fn anchor_surface(id: window::Id) -> Task<Message> {
    layer_surface::get_layer_surface(SctkLayerSurfaceSettings {
        id,
        layer: Layer::Background,
        keyboard_interactivity: KeyboardInteractivity::None,
        input_zone: Some(Vec::new()),
        anchor: Anchor::TOP | Anchor::LEFT,
        output: IcedOutput::Active,
        namespace: format!("{APP_ID}.anchor"),
        margin: IcedMargin::default(),
        size: Some((Some(1), Some(1))),
        exclusive_zone: 0,
        size_limits: Limits::NONE,
    })
}
