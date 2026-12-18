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

use crate::ipc::{self, Command, log, now_us};

pub const APP_ID: &str = "io.github.prestonbrown.cosmic-ext-sextant";
const WIDTH: u32 = 760;
const HEIGHT: u32 = 480;

#[derive(Debug, Clone)]
pub enum Message {
    Control(Command),
    Query(String),
    Escape,
    Frame,
}

pub struct Sextant {
    core: Core,
    surface: Option<window::Id>,
    query: String,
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
        let app = Sextant { core, surface: None, query: String::new(), pending_show: None, trace };
        (app, Task::none())
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Control(Command::Show { sent_us }) => self.show(sent_us),
            Message::Control(Command::Toggle { sent_us }) => {
                if self.surface.is_some() { self.hide() } else { self.show(sent_us) }
            }
            Message::Control(Command::Hide) | Message::Escape => self.hide(),
            Message::Query(q) => {
                if self.trace {
                    log(&format!("query applied, {} chars", q.chars().count()));
                }
                self.query = q;
                Task::none()
            }
            Message::Frame => {
                let Some(sent) = self.pending_show.take() else { return Task::none() };
                let ms = now_us().saturating_sub(sent) as f64 / 1000.0;
                log(&format!("first frame {ms:.2} ms after the client sent show"));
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
            subs.push(window::frames().map(|_| Message::Frame));
        }
        Subscription::batch(subs)
    }

    fn view(&self) -> Element<'_, Message> {
        widget::text("").into()
    }

    fn view_window(&self, _id: window::Id) -> Element<'_, Message> {
        let input = text_input::search_input("Search apps, files, answers…", &self.query)
            .id(search_id())
            .on_input(Message::Query);
        widget::container(widget::Column::new().spacing(8).push(input))
            .padding(12)
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::style::Container::Background)
            .into()
    }
}

/// Keys the launcher handles whether or not the search field consumed them.
fn key_message(event: Event, _status: event::Status, _window: window::Id) -> Option<Message> {
    let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = event else {
        return None;
    };
    match key.as_ref() {
        Key::Named(Named::Escape) if modifiers.is_empty() => Some(Message::Escape),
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
            let path = ipc::socket_path();
            let _ = std::fs::remove_file(&path);
            let listener = match tokio::net::UnixListener::bind(&path) {
                Ok(l) => l,
                Err(e) => {
                    log(&format!("cannot bind {}: {e}", path.display()));
                    return;
                }
            };
            loop {
                let Ok((stream, _)) = listener.accept().await else { continue };
                let mut lines = BufReader::new(stream).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let Some(cmd) = Command::parse(&line) else { continue };
                    if output.send(Message::Control(cmd)).await.is_err() {
                        return;
                    }
                }
            }
        })
    })
}
