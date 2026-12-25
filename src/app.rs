//! The resident service: a libcosmic app with no main window that creates the
//! launcher's layer surface on show and destroys it on hide.

use cosmic::app::{Core, Task};
use cosmic::iced::event::{self, Event};
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::mouse;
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
use crate::layout::{self, Entry};
use crate::open_with::{OpenWith, Search};
use crate::panel_area::PanelArea;
use crate::providers::commands::{self, Commands};
use crate::providers::files::Files;
use crate::providers::programs::{self, Programs};
use crate::providers::{Item, Kind, Outcome, Provider, ProviderId, apps::Apps};
use crate::removal::Held;
use crate::thumb_image::{PanePicture, Thumb};
use crate::thumbnails::{ThumbSize, Want};
use crate::view;

pub const APP_ID: &str = "io.github.prestonbrown.cosmic-ext-sextant";
/// Where the panel's top edge sits below the top of the screen.
const PANEL_TOP: i32 = 140;

#[derive(Debug, Clone)]
pub enum Message {
    Control(Command),
    /// The saved settings changed (the settings window wrote them).
    Settings(crate::config::Config),
    Query(String),
    /// Up and Down move the selection by one, Page keys by a screen.
    Move(i32),
    /// A page up (-1) or down (1): as many rows as are in view.
    Page(i32),
    Activate,
    /// Shift-Enter: a command runs without a terminal; any other row as with Enter.
    RunQuiet,
    /// The running programs were read. The rows are for whatever the query is by then.
    ProgramsRead,
    /// Ctrl-Enter: a file's folder, a contact's address copied; any other row
    /// activates as with Enter.
    Reveal,
    /// Ctrl-O: open the selected row, when opening is what Enter does with it.
    Open,
    /// Ctrl-Shift-O on a file: list the apps that open it.
    OpenWith,
    /// A click on row `.0`.
    Select(usize),
    /// The wheel moved by this many rows, down being positive.
    Wheel(f32),
    /// The search field lost the keyboard (a click outside it, Escape).
    Unfocused,
    /// The apps registered for the file in row `.1`, for lookup number `.0`.
    Openers(u64, Box<Item>, crate::open_with::Openers),
    /// The preview key: preview the selected file and hide.
    Preview,
    /// `cosmic-ext-sextant preview`: the same, and the client is told whether it happened.
    PreviewRequest(PreviewReply),
    /// The preview key as bound now, read when Sextant was shown.
    PreviewKey(crate::previewer::PreviewKey, std::time::Duration),
    /// A thumbnail for a file, or none was found.
    Thumbnail(FileThumb),
    /// The scale of the screen the launcher is on.
    Scale(f32),
    /// Rows that arrived late for search number `.0` (files, a slow answer);
    /// None when a newer search superseded it.
    LateResults(u64, Option<Vec<Item>>),
    /// The offered force quit's time or its processes ran out.
    OfferGone,
    /// The file provider's answer, possibly empty, which replaces its earlier rows.
    LateFiles(u64, Option<Vec<Item>>),
    /// Ctrl-D on a clipboard row: forget it. (The field consumes Delete and
    /// types Alt+letters, so neither can carry these.)
    ClipDelete,
    /// Ctrl-Shift-P on a clipboard row: pin or unpin it.
    ClipPin,
    /// Part of the AI answer, or its end.
    Ai(u64, crate::ai::Event),
    /// What can answer questions, once the slow lookups finish.
    AiFound(crate::ai::Found),
    /// Ctrl-1..4: show only one kind of result; the same key again shows all.
    SetMode(Mode),
    Escape,
    /// Takes back what the line with Undo is about.
    Undo,
    /// The time to undo what line number `.0` says is over.
    NoticeExpired(u64),
    /// The time to undo the history cleared from Settings, clearing number `.0`, is over.
    ClearExpired(u64),
    /// The compositor configured a new surface.
    Configured(window::Id),
    /// The address of the toolkit's Wayland display.
    Display(usize),
    /// The compositor turned text input on for the launcher.
    TextInputEntered,
    /// A surface drew a frame.
    Frame(window::Id),
    /// Pane content that took a worker to find (file metadata, related
    /// conversions) for the row with this key: body lines and facts.
    /// The key and fill generation it was started for travel with it.
    PaneMore(String, u64, crate::pane::Extra),
    /// A copied image decoded and scaled for its row and the pane, for the row with this key;
    /// none when the stored image could not be read.
    Picture(String, u64, Option<Thumb>),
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

/// How long the launcher's line with Undo stays.
const UNDO_FOR: std::time::Duration = std::time::Duration::from_secs(8);
/// How long a history cleared from Settings is held; longer than the toast there.
const CLEAR_HELD_FOR: std::time::Duration = std::time::Duration::from_secs(10);

/// What the line with Undo is about.
enum Notice {
    /// What `Sextant::deleted` holds.
    Removed,
    /// Super was pointed at Sextant (true) or back.
    SuperKey(bool),
    /// Super could not be changed.
    SuperKeyFailed,
}

pub struct AiAnswer {
    n: u64,
    question: String,
    text: String,
    done: bool,
    error: Option<String>,
}

/// Finds the pane's slower content on a worker: body lines and facts.
type PaneJob = Box<dyn FnOnce() -> crate::pane::Extra + Send>;

pub struct Sextant {
    core: Core,
    /// When the app list was last read, to notice new or removed apps.
    apps_read_at: std::time::SystemTime,
    /// A permanent, invisible 1×1 surface; see [`anchor_surface`].
    anchor: window::Id,
    surface: Option<window::Id>,
    query: String,
    engine: Engine,
    results: Vec<Item>,
    selected: usize,
    /// The user moved the selection since the results were last replaced.
    moved: bool,
    mode: Mode,
    history: History,
    /// How far back Up has gone in the history, while recalling.
    recall: Option<usize>,
    files: Files,
    slow_answers: crate::providers::answers::SlowAnswers,
    /// The commands run before.
    commands: commands::Store,
    /// Reads the running programs for "quit" and "kill".
    programs: programs::Reader,
    clip: crate::clipboard::Controls,
    /// Re-reads contacts and calendars when they are stale.
    accounts: crate::accounts::Handle,
    /// The AI tools and local models available.
    found: crate::ai::Found,
    /// The tool Ask AI runs now; shared with its result row.
    ai_tool: crate::ai::Current,
    /// When the AI tools and models were last looked for, and whether a look is under way.
    ai_probed_at: std::time::Instant,
    ai_probing: bool,
    config: crate::config::Config,
    /// The file an app is being chosen for; the list then holds apps.
    open_with: Option<OpenWith>,
    /// The AI answer shown in place of the list, while one is.
    ai: Option<AiAnswer>,
    /// Stops the running question when the answer is dismissed.
    ai_task: Option<cosmic::iced::task::Handle>,
    /// The line under the search field that says what was just done, and its number.
    notice: Option<Notice>,
    notice_n: u64,
    /// Removed in the launcher: deleted when its line goes.
    deleted: Held,
    /// A history cleared from Settings, which shows its own Undo, and the clearing's number.
    clearing: Held,
    clearing_n: u64,
    /// Numbers searches, so late rows for an old query are dropped.
    file_search: u64,
    /// Numbers the lookups of a file's apps; a new search makes one under way stale.
    openers_asked: u64,
    /// The client's send time for the show in progress, until its first frame.
    pending_show: Option<u128>,
    /// The first list line drawn; the list scrolls to keep the selection in view.
    list_top: usize,
    /// The panel's height as the compositor was last told.
    panel_area: PanelArea,
    /// Whether the compositor's text input "enter" is listened for yet.
    listening: bool,
    /// Set while the search field's text input is being turned on again (`view::search_field`).
    reenter_text_input: std::cell::Cell<bool>,
    /// The pane as last filled. It is filled after the frame that drew the list,
    /// so it may be for the previous selection for one frame.
    pane: crate::pane::PaneSlot,
    /// Finds file thumbnails off the UI thread; `None` unless the previewer is installed
    /// to make them.
    thumbs: Option<crate::thumbnails::Thumbnails>,
    /// Thumbnails found since Sextant was shown.
    found_thumbs: view::Thumbs,
    /// Pane pictures of copied images, so moving over the same entry again decodes nothing.
    pictures: crate::thumb_image::PictureCache,
    /// The clipboard rows whose picture or "none" is in `found_thumbs`, newest last.
    clip_thumb_keys: crate::thumb_image::RecentKeys,
    /// Clipboard rows whose picture a worker is making.
    asking_pictures: std::collections::HashSet<String>,
    /// The files asked for and not answered yet, in order.
    asked_thumbs: Vec<(String, Want)>,
    /// The file whose large picture came in last: the pane has it while that row is selected.
    large_for: Option<String>,
    /// Counts up to have the next frame painted as a whole; see [`Sextant::paint_whole`].
    paint_count: u8,
    /// The scale of the screen the launcher was last on; large pictures are made for it, once
    /// it is known.
    scale: Option<f32>,
    /// The row selected by a click, until something else selects. The list does
    /// not scroll for it, so a second click lands on the same row.
    clicked: Option<usize>,
    /// Part of a row the wheel has moved but the list has not.
    wheel: f32,
    /// The key that previews a file, when the previewer is installed; read again on each
    /// show, in case the user moved it.
    preview_key: Option<crate::previewer::PreviewKey>,
    /// The pane hint for `preview_key`.
    preview_label: Option<String>,
    /// When the last query was applied, for the pane's trace line.
    applied_at: Option<std::time::Instant>,
    /// `SEXTANT_TRACE=1`: log each applied keystroke, for the speed gate. Off by
    /// default so queries never reach a log file.
    trace: bool,
}

fn search_id() -> widget::Id {
    widget::Id::new("search")
}

impl Sextant {
    fn show(&mut self, sent_us: u128) -> Task<Message> {
        self.show_with(sent_us, None)
    }

    /// Shows the launcher; with `only`, that row and nothing else.
    fn show_with(&mut self, sent_us: u128, only: Option<Item>) -> Task<Message> {
        if self.surface.is_some() {
            return Task::none();
        }
        log(&format!("show, sent at {sent_us}"));
        let reload_apps = if crate::providers::apps::changed_since(self.apps_read_at) {
            self.apps_read_at = std::time::SystemTime::now();
            load_apps()
        } else {
            Task::none()
        };
        let id = window::Id::unique();
        self.surface = Some(id);
        self.pending_show = Some(sent_us);
        self.query.clear();
        self.results.clear();
        self.selected = 0;
        self.moved = false;
        self.mode = Mode::All;
        self.recall = None;
        self.files.opened();
        self.programs.forget();
        self.wheel = 0.0;
        self.accounts.poke();
        if crate::superkey::offer_due(
            &crate::superkey::config_home(),
            &crate::superkey::state_home(),
        ) {
            self.results = vec![crate::providers::actions::super_offer()];
        }
        // Last time's recent files now, this time's when the worker has read the list.
        let saved = if self.engine.enabled(ProviderId::Files) {
            self.files.recent()
        } else {
            Vec::new()
        };
        self.file_search += 1;
        let recent = only
            .is_none()
            .then(|| self.file_rows(self.file_search))
            .flatten();
        let stuck = self.accounts.stuck();
        let sign_in = (!stuck.is_empty()
            && (self.engine.enabled(ProviderId::Contacts)
                || self.engine.enabled(ProviderId::Calendar)))
        .then(|| crate::accounts::sign_in_row(&stuck));
        self.results = first_rows(std::mem::take(&mut self.results), saved, sign_in);
        if let Some(row) = only {
            self.results = vec![row];
        }
        self.list_top = 0;
        self.clicked = None;
        self.pane.reset();
        let height = self.panel_height();
        self.panel_area.created(height);
        let surface = layer_surface::get_layer_surface(SctkLayerSurfaceSettings {
            id,
            layer: Layer::Overlay,
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
            input_zone: Some(vec![input_area(height)]),
            anchor: Anchor::TOP,
            output: IcedOutput::Active,
            namespace: APP_ID.to_string(),
            margin: IcedMargin {
                top: PANEL_TOP - layout::SHADOW_PAD as i32,
                ..IcedMargin::default()
            },
            size: Some((Some(surface_width()), Some(layout::surface_height()))),
            exclusive_zone: 0,
            size_limits: Limits::NONE,
        });
        let probe = if crate::ai::probe_due(self.ai_probed_at.elapsed(), self.ai_probing) {
            self.probe_ai()
        } else {
            Task::none()
        };
        Task::batch([
            surface.chain(panel_shape(id, height)),
            reload_apps,
            self.reload_preview_key(),
            probe,
            recent.unwrap_or_else(Task::none),
        ])
    }

    /// Shows the launcher with one row: the force quit a card was clicked for.
    fn show_offered(&mut self, sent_us: u128) -> Task<Message> {
        let Some(row) = self.programs.offer_row() else {
            return Task::none();
        };
        // Closed first when open, so nothing of what it was doing stays.
        let hide = if self.surface.is_some() {
            self.hide()
        } else {
            Task::none()
        };
        let show = self.show_with(sent_us, Some(row));
        let offer = self.programs.clone();
        let gone = cosmic::task::future(async move {
            while offer.offer_row().is_some() {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            Message::OfferGone
        });
        Task::batch([hide, show, gone])
    }

    /// Runs the current query: instant rows now, file rows when the worker answers.
    fn refresh(&mut self) -> Task<Message> {
        if let Some(choosing) = &self.open_with {
            self.results = self.engine.open_with_rows(&self.query, &choosing.openers);
            self.selected = 0;
            self.list_top = 0;
            self.clicked = None;
            self.moved = false;
            return Task::none();
        }
        self.openers_asked += 1;
        let mut ranked = self.engine.search(&self.query, self.mode, now_secs());
        ranked.retain(|i| !self.deleted.hides(i) && !self.clearing.hides(i));
        // The row Enter acts on is chosen from the ranking, then found again
        // among the grouped rows.
        let default = ranked
            .get(default_selection(&ranked))
            .map(|i| i.key.clone());
        self.results = layout::group(ranked);
        self.selected = default
            .and_then(|k| self.results.iter().position(|i| i.key == k))
            .unwrap_or(0);
        self.list_top = 0;
        self.clicked = None;
        self.moved = false;
        self.file_search += 1;
        let n = self.file_search;
        let slow = self.slow_answers.clone();
        let answer = slow
            .take()
            .filter(|_| self.engine.enabled(ProviderId::Answers))
            .map(|(q, calc)| {
                cosmic::task::future(async move {
                    let item = tokio::task::spawn_blocking(move || slow.finish(&q, &calc))
                        .await
                        .ok()
                        .flatten();
                    Message::LateResults(n, item.map(|i| vec![i]))
                })
            });
        let files = self.file_rows(n);
        let running = self.program_rows();
        Task::batch(answer.into_iter().chain(files).chain(running))
    }

    /// Has the next frame painted as a whole if the listed rows are others than `before`
    /// ([`row_keys`]). The renderer paints each changed rectangle on its
    /// own, and overlapping ones several times, which for a new list takes longer than one
    /// pass over everything. It makes that pass when the background color changes, so
    /// [`Application::style`] has many that look the same: with two, a second change before the
    /// frame would undo the first.
    fn paint_whole(&mut self, before: u64) {
        if row_keys(&self.results) != before {
            self.paint_count = self.paint_count.wrapping_add(1);
        }
    }

    /// Merges rows that arrived late from `from`; while choosing an app they
    /// belong to the search behind the list.
    fn merge_late_rows(&mut self, from: ProviderId, items: Vec<Item>) {
        let (results, selected, moved) = match &mut self.open_with {
            Some(choosing) => {
                let back = &mut choosing.back;
                (&mut back.results, &mut back.selected, back.moved)
            }
            None => (&mut self.results, &mut self.selected, self.moved),
        };
        merge_late(
            &self.engine,
            results,
            selected,
            moved,
            from,
            items,
            now_secs(),
        );
    }

    /// Reads the running programs on a worker when the query asks for them and the last
    /// reading is old; nothing else makes Sextant look.
    fn program_rows(&mut self) -> Option<Task<Message>> {
        programs::parse(&self.query)?;
        if !self.programs.claim() {
            return None;
        }
        let reader = self.programs.clone();
        Some(cosmic::task::future(async move {
            let _ = tokio::task::spawn_blocking(move || reader.read()).await;
            Message::ProgramsRead
        }))
    }

    fn file_rows(&mut self, n: u64) -> Option<Task<Message>> {
        let (_, text) = crate::engine::scope(&self.query, self.mode);
        if !wants_file_rows(text)
            || !self.engine.enabled(ProviderId::Files)
            || !crate::engine::searches(&self.query, self.mode, ProviderId::Files)
        {
            return None;
        }
        let text_empty = text.trim().is_empty();
        let rx = self.files.search(text);
        Some(cosmic::task::future(async move {
            if text_empty {
                Message::LateFiles(n, rx.await.ok())
            } else {
                Message::LateResults(n, rx.await.ok())
            }
        }))
    }

    /// Makes the service behave as `config` says; runs at start and on every change.
    fn apply_config(&mut self, config: crate::config::Config) {
        *self.ai_tool.lock().unwrap() = config.backend(&self.found);
        self.engine.set_disabled(config.disabled());
        self.clip.set_retention(config.retention_ms());
        self.clip.set_recording(config.clipboard_enabled);
        self.config = config;
    }

    /// Looks for AI tools and Ollama's models again in the background; the
    /// result arrives as [`Message::AiFound`].
    fn probe_ai(&mut self) -> Task<Message> {
        if self.ai_probing {
            return Task::none();
        }
        self.ai_probing = true;
        cosmic::task::future(async { Message::AiFound(crate::ai::Found::probe().await) })
    }

    fn start_ai(&mut self) -> Task<Message> {
        let Some(backend) = self.ai_tool.lock().unwrap().clone() else {
            return Task::none();
        };
        self.stop_ai();
        self.file_search += 1;
        let n = self.file_search;
        let (_, question) = crate::engine::scope(&self.query, self.mode);
        let question = question.trim().to_string();
        self.ai = Some(AiAnswer {
            n,
            question: question.clone(),
            text: String::new(),
            done: false,
            error: None,
        });
        use cosmic::iced::futures::StreamExt;
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        let start = cosmic::iced::futures::stream::once(async move {
            tokio::spawn(crate::ai::ask(backend, question, tx));
        })
        .filter_map(|_| async { None::<crate::ai::Event> });
        let events = cosmic::iced::futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|e| (e, rx))
        });
        let stream = start.chain(events).map(move |e| Message::Ai(n, e));
        let (task, handle) = cosmic::task::stream(stream).abortable();
        self.ai_task = Some(handle);
        task
    }

    /// Asks which apps open the selected file; nothing for other rows.
    fn find_openers(&mut self) -> Task<Message> {
        let Some(file) = self
            .results
            .get(self.selected)
            .filter(|i| self.ai.is_none() && crate::providers::paths::is_file_row(i))
            .cloned()
        else {
            return Task::none();
        };
        self.openers_asked += 1;
        let n = self.openers_asked;
        cosmic::task::future(async move {
            let path = std::path::PathBuf::from(&file.key);
            let openers = tokio::task::spawn_blocking(move || crate::open_with::openers(&path))
                .await
                .unwrap_or_default();
            Message::Openers(n, Box::new(file), openers)
        })
    }

    /// Lists the apps for `file` with an empty field, keeping the search to
    /// come back to.
    fn choose_app(&mut self, file: Item, openers: crate::open_with::Openers) -> Task<Message> {
        self.recall = None;
        self.open_with = Some(OpenWith {
            file,
            openers,
            back: Search {
                query: std::mem::take(&mut self.query),
                results: std::mem::take(&mut self.results),
                selected: self.selected,
                // The user chose this file: late rows must not move off it.
                moved: true,
            },
        });
        self.refresh()
    }

    /// Puts the search back that the app list replaced.
    fn leave_apps(&mut self) {
        let Some(OpenWith { back, .. }) = self.open_with.take() else {
            return;
        };
        self.openers_asked += 1;
        self.query = back.query;
        self.results = back.results;
        self.selected = back.selected;
        self.moved = back.moved;
    }

    /// Hands the selected file to the previewer and hides the launcher, as Ctrl-Enter's
    /// actions do. None when there is nothing to preview.
    fn preview_selected(&mut self) -> Option<Task<Message>> {
        // An AI answer covers the list, so its selected row is out of sight.
        let path = preview_target(
            self.surface.is_some() && self.ai.is_none(),
            self.preview_key.is_some(),
            self.results.get(self.selected),
        )?
        .to_string();
        self.history.push(&self.query);
        Some(Task::batch([preview_task(path), self.hide()]))
    }

    /// Reads the preview key again, off the UI thread, so a shortcut the user moved is
    /// the one shown and matched.
    fn reload_preview_key(&self) -> Task<Message> {
        if self.preview_key.is_none() {
            return Task::none();
        }
        cosmic::task::future(async move {
            tokio::task::spawn_blocking(|| {
                let started = std::time::Instant::now();
                let key = crate::previewer::preview_key();
                Message::PreviewKey(key, started.elapsed())
            })
            .await
            .unwrap_or(Message::Done)
        })
    }

    /// Shows the line with Undo, for a while.
    fn say(&mut self, notice: Notice) -> Task<Message> {
        self.notice = Some(notice);
        self.notice_n += 1;
        let n = self.notice_n;
        cosmic::task::future(async move {
            tokio::time::sleep(UNDO_FOR).await;
            Message::NoticeExpired(n)
        })
    }

    /// Takes the line away: what it could undo is final.
    fn end_notice(&mut self) {
        self.notice = None;
        let held = std::mem::take(&mut self.deleted);
        self.delete_held(held);
    }

    fn delete_held(&mut self, held: Held) {
        if held.is_empty() {
            return;
        }
        held.delete(
            |key| self.clip.time_of(key),
            |key| {
                self.clip.delete(key);
                self.pictures.remove(key);
                self.found_thumbs.remove(key);
                self.clip_thumb_keys.forget(key);
            },
            |command| self.commands.remove(command),
        );
    }

    /// Takes the selected row off the list, to be deleted when the line with Undo goes.
    fn remove_selected(&mut self, hold: impl FnOnce(&mut Held)) -> Task<Message> {
        if !matches!(self.notice, Some(Notice::Removed)) {
            self.end_notice();
        }
        hold(&mut self.deleted);
        self.results.remove(self.selected);
        self.selected = self.selected.min(self.results.len().saturating_sub(1));
        self.say(Notice::Removed)
    }

    /// Lists the query's rows again, when there is a list to show them in.
    fn relist(&mut self) -> Task<Message> {
        if self.surface.is_none() || self.ai.is_some() || self.open_with.is_some() {
            return Task::none();
        }
        self.refresh()
    }

    /// Dismisses the AI answer and stops its tool.
    fn stop_ai(&mut self) {
        if let Some(h) = self.ai_task.take() {
            h.abort();
        }
        self.ai = None;
    }

    fn hide(&mut self) -> Task<Message> {
        self.end_notice();
        self.stop_ai();
        self.open_with = None;
        self.pending_show = None;
        self.found_thumbs.clear();
        self.clip_thumb_keys = Default::default();
        // Entries the store pruned meanwhile.
        self.pictures.retain(|k| self.clip.has(k));
        self.asked_thumbs.clear();
        self.large_for = None;
        if let Some(thumbs) = &self.thumbs {
            thumbs.request([]);
        }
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
        let slow_answers = answers.slow();
        let found = crate::ai::Found::quick();
        let config = crate::config::Config::load();
        let ai_backend = config.backend(&found);
        let clipboard = crate::clipboard::Clipboard::start();
        // Brings in the old clipboard applet's history, once ever, on its own thread.
        clipboard.import_applet_once();
        let clip = clipboard.controls();
        let windows = crate::providers::windows::Windows::start();
        let running = Programs::new(windows.handle());
        let programs = running.reader();
        let commands = commands::Store::load(commands::Store::default_path());
        crate::superkey::ask_once_in_background();
        let accounts = crate::accounts::Accounts::start();
        let accounts_refresh = accounts.handle();
        let files = Files::start(
            std::env::var_os("HOME")
                .map(std::path::PathBuf::from)
                .unwrap_or_default(),
        );
        let ask = crate::ai::AskRow::new(ai_backend);
        let ai_tool = ask.current();
        let engine = Engine::new(
            vec![
                Box::new(answers),
                Box::new(windows),
                Box::new(crate::providers::actions::Actions::new()),
                Box::new(crate::providers::web::Web::new()),
                Box::new(crate::providers::paths::Paths::new()),
                Box::new(files.clone()),
                Box::new(ask),
                Box::new(clipboard),
                Box::new(accounts.contacts),
                Box::new(accounts.calendar),
                Box::new(Commands::new(commands.clone())),
                Box::new(running),
            ],
            Frecency::load(Frecency::default_path()),
        );
        let anchor = window::Id::unique();
        let previewer = crate::previewer::installed();
        let preview_key = previewer.then(crate::previewer::preview_key);
        let thumbs = start_thumbnails();
        let mut app = Sextant {
            core,
            anchor,
            surface: None,
            query: String::new(),
            engine,
            results: Vec::new(),
            selected: 0,
            moved: false,
            mode: Mode::All,
            history: History::load(History::default_path()),
            recall: None,
            files,
            slow_answers,
            commands,
            programs,
            clip,
            accounts: accounts_refresh,
            found,
            ai_tool,
            ai_probed_at: std::time::Instant::now(),
            ai_probing: true,
            config: config.clone(),
            open_with: None,
            openers_asked: 0,
            ai: None,
            ai_task: None,
            notice: None,
            notice_n: 0,
            deleted: Held::default(),
            clearing: Held::default(),
            clearing_n: 0,
            file_search: 0,
            pending_show: None,
            list_top: 0,
            panel_area: PanelArea::default(),
            listening: false,
            reenter_text_input: Default::default(),
            pane: crate::pane::PaneSlot::default(),
            preview_label: preview_key.as_ref().map(|k| k.label()),
            preview_key,
            thumbs,
            found_thumbs: view::Thumbs::new(),
            pictures: crate::thumb_image::PictureCache::default(),
            asking_pictures: std::collections::HashSet::new(),
            clip_thumb_keys: crate::thumb_image::RecentKeys::default(),
            asked_thumbs: Vec::new(),
            large_for: None,
            scale: None,
            paint_count: 0,
            clicked: None,
            wheel: 0.0,
            applied_at: None,
            trace,
            apps_read_at: std::time::SystemTime::now(),
        };
        app.apply_config(config);
        let load_apps = load_apps();
        // Programs that need `--help` to confirm and Ollama's model list take
        // a moment: they arrive after the first frame.
        let probe =
            cosmic::task::future(async { Message::AiFound(crate::ai::Found::probe().await) });
        (app, Task::batch([anchor_surface(anchor), load_apps, probe]))
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let rows = row_keys(&self.results);
        let task = self.handle(message);
        self.paint_whole(rows);
        let fit = self.fit_panel();
        self.ask_thumbnails();
        let pictures = self.ask_pictures();
        Task::batch([task, fit, pictures])
    }

    fn subscription(&self) -> Subscription<Message> {
        self.subscriptions()
    }

    fn view(&self) -> Element<'_, Message> {
        widget::text("").into()
    }

    /// The toolkit's own style with one of 256 transparent backgrounds.
    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        let text: cosmic::iced::Color = cosmic::theme::active().cosmic().on_bg_color().into();
        let red = f32::from(self.paint_count) / 255.0;
        Some(cosmic::iced::theme::Style {
            background_color: cosmic::iced::Color::from_rgba(red, 0.0, 0.0, 0.0),
            icon_color: text,
            text_color: text,
        })
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        self.window_view(id)
    }
}

impl Sextant {
    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Control(Command::Show { sent_us }) => self.show(sent_us),
            Message::Control(Command::Offered { sent_us }) => self.show_offered(sent_us),
            Message::OfferGone => {
                if self.programs.offer_row().is_none() {
                    self.results
                        .retain(|i| !crate::providers::programs::offered(i));
                    self.selected = 0;
                }
                Task::none()
            }
            Message::Control(Command::Toggle { sent_us }) => {
                if self.surface.is_some() {
                    self.hide()
                } else {
                    self.show(sent_us)
                }
            }
            Message::Escape if self.ai.is_some() => {
                self.stop_ai();
                Task::none()
            }
            Message::Escape if self.open_with.is_some() => {
                self.leave_apps();
                text_input::move_cursor_to_end(search_id())
            }
            Message::Control(Command::Quit) => {
                log("quit requested");
                self.stop_ai();
                crate::ai::stop_all();
                cosmic::iced::exit()
            }
            Message::Control(Command::ClearClipboard) => {
                log("clearing the clipboard history, pinned entries kept");
                // One cleared before and not yet deleted goes now.
                let held = std::mem::take(&mut self.clearing);
                self.delete_held(held);
                self.clearing = Held::cleared(self.clip.unpinned(), self.commands.newest_first());
                self.clearing_n += 1;
                let n = self.clearing_n;
                let listed = self.relist();
                let later = cosmic::task::future(async move {
                    tokio::time::sleep(CLEAR_HELD_FOR).await;
                    Message::ClearExpired(n)
                });
                Task::batch([listed, later])
            }
            Message::Control(Command::UndoClear) => {
                self.clearing = Held::default();
                self.relist()
            }
            Message::ClearExpired(n) => {
                if n == self.clearing_n {
                    let held = std::mem::take(&mut self.clearing);
                    self.delete_held(held);
                }
                Task::none()
            }
            Message::NoticeExpired(n) => {
                if n == self.notice_n {
                    self.end_notice();
                }
                Task::none()
            }
            Message::Undo => match self.notice.take() {
                Some(Notice::Removed) => {
                    self.deleted = Held::default();
                    self.relist()
                }
                Some(Notice::SuperKey(take)) => {
                    let done = set_super_key(!take);
                    let listed = self.relist();
                    match done {
                        Ok(()) => listed,
                        Err(e) => {
                            log(&format!("cannot change the Super key: {e}"));
                            Task::batch([listed, self.say(Notice::SuperKeyFailed)])
                        }
                    }
                }
                other => {
                    self.notice = other;
                    Task::none()
                }
            },
            Message::Settings(config) => {
                if config != self.config {
                    log("settings changed");
                    // A tool installed or an Ollama model pulled since the last
                    // look is what the choice may be about.
                    let probe = if config.ai_tool != self.config.ai_tool {
                        self.probe_ai()
                    } else {
                        Task::none()
                    };
                    self.apply_config(config);
                    self.leave_apps();
                    if self.surface.is_some() {
                        return Task::batch([probe, self.refresh()]);
                    }
                    return probe;
                }
                Task::none()
            }
            Message::Control(Command::Hide) | Message::Escape => self.hide(),
            Message::Control(Command::Preview) => Task::none(),
            Message::ClipDelete
                if chosen(&self.results, self.selected, self.moved)
                    .is_some_and(|i| commands::is_past(&self.results[i])) =>
            {
                let Some(command) = commands::command_of(&self.results[self.selected]) else {
                    return Task::none();
                };
                let command = command.to_string();
                self.remove_selected(|held| held.command(&command))
            }
            Message::ProgramsRead => {
                if self.surface.is_some() && self.ai.is_none() {
                    let rows = self.engine.query_one(ProviderId::Programs, &self.query);
                    self.merge_late_rows(ProviderId::Programs, rows);
                }
                Task::none()
            }
            Message::RunQuiet => {
                let command = self
                    .results
                    .get(self.selected)
                    .filter(|_| self.ai.is_none() && self.open_with.is_none())
                    .filter(|_| chosen(&self.results, self.selected, self.moved).is_some())
                    .and_then(commands::command_of)
                    .map(str::to_string);
                let Some(command) = command else {
                    return self.handle(Message::Activate);
                };
                let private = self.record_command(&command);
                crate::command_run::run_quiet(command, private);
                self.hide()
            }
            Message::ClipDelete | Message::ClipPin => {
                let Some(item) = self
                    .results
                    .get(self.selected)
                    .filter(|i| i.kind == Kind::Clip)
                    .cloned()
                else {
                    return Task::none();
                };
                if matches!(message, Message::ClipDelete) {
                    let Some(time) = self.clip.time_of(&item.key) else {
                        return Task::none();
                    };
                    return self.remove_selected(|held| held.clip(&item.key, time));
                } else {
                    let pinned = !crate::clipboard::is_pinned(&item);
                    self.clip.pin(&item.key, pinned);
                    self.results[self.selected] = crate::clipboard::with_pin(&item, pinned);
                }
                Task::none()
            }
            Message::AiFound(found) => {
                self.ai_probing = false;
                self.ai_probed_at = std::time::Instant::now();
                self.found = found;
                self.apply_config(self.config.clone());
                Task::none()
            }
            Message::Ai(n, event) => {
                let Some(ai) = self.ai.as_mut().filter(|a| a.n == n) else {
                    return Task::none();
                };
                match event {
                    crate::ai::Event::Text(t) => ai.text.push_str(&t),
                    crate::ai::Event::Finished => ai.done = true,
                    crate::ai::Event::Failed(e) => {
                        ai.done = true;
                        ai.error = Some(e);
                    }
                }
                Task::none()
            }
            // The field reports some keys (Ctrl-Delete at the end of the text)
            // without a change; re-searching would move the selection.
            Message::Query(q) if q == self.query => Task::none(),
            Message::Query(q) => {
                let started = std::time::Instant::now();
                self.recall = None;
                self.query = q;
                self.stop_ai();
                let files = self.refresh();
                if self.trace {
                    self.applied_at = Some(started);
                    let us = started.elapsed().as_micros();
                    log(&format!(
                        "query applied, {} chars, search {us} µs",
                        self.query.chars().count()
                    ));
                }
                files
            }
            Message::Move(-1)
                if self.selected == 0
                    && self.open_with.is_none()
                    && (self.query.is_empty() || self.recall.is_some()) =>
            {
                let back = self.recall.map_or(0, |r| r + 1);
                let Some(q) = self.history.get(back).map(str::to_string) else {
                    return Task::none();
                };
                self.recall = Some(back);
                self.query = q;
                Task::batch([self.refresh(), text_input::move_cursor_to_end(search_id())])
            }
            Message::SetMode(_) if self.open_with.is_some() => Task::none(),
            Message::SetMode(mode) => {
                self.mode = if self.mode == mode { Mode::All } else { mode };
                self.refresh()
            }
            Message::Move(by) => {
                let to = step(&self.results, self.selected, self.moved, by);
                self.move_selection(to as i32 - self.selected as i32);
                Task::none()
            }
            // An answer covers the list.
            Message::Wheel(_) if self.ai.is_some() => Task::none(),
            Message::Wheel(rows) => {
                let (by, rest) = layout::wheel_rows(self.wheel, rows);
                self.wheel = rest;
                if by != 0 {
                    let to = step(&self.results, self.selected, self.moved, by);
                    self.move_selection(to as i32 - self.selected as i32);
                }
                Task::none()
            }
            Message::Select(row) => {
                self.move_selection(row as i32 - self.selected as i32);
                self.clicked = Some(self.selected);
                Task::none()
            }
            Message::Unfocused if self.surface.is_some() => text_input::focus(search_id()),
            Message::Unfocused => Task::none(),
            Message::Page(dir) => {
                let (entries, heights) = self.lines();
                let avail = layout::area_height(self.list_area());
                let rows = layout::rows_in_view(&entries, &heights, self.list_top, avail);
                self.handle(Message::Move(dir * rows as i32))
            }
            Message::Open => {
                let opens = self.ai.is_none()
                    && self
                        .results
                        .get(self.selected)
                        .is_some_and(|i| layout::enter_hint(i) == Some("Open"));
                if !opens {
                    return Task::none();
                }
                self.handle(Message::Activate)
            }
            Message::OpenWith => self.find_openers(),
            Message::Openers(n, file, openers) => {
                // The user moved on while the apps were looked up.
                let current = n == self.openers_asked
                    && self.surface.is_some()
                    && self.ai.is_none()
                    && self.open_with.is_none()
                    && self
                        .results
                        .get(self.selected)
                        .is_some_and(|i| i.key == file.key);
                if !current {
                    return Task::none();
                }
                self.choose_app(*file, openers)
            }
            Message::Activate | Message::Reveal if self.open_with.is_some() => {
                let (Some(choosing), Some(app)) =
                    (&self.open_with, self.results.get(self.selected))
                else {
                    return Task::none();
                };
                let outcome = self.engine.open_with(app, &choosing.file, now_secs());
                if outcome == Outcome::Nothing {
                    return Task::none();
                }
                self.history.push(&choosing.back.query);
                Task::batch([run(outcome), self.hide()])
            }
            Message::Activate if self.ai.is_some() => {
                // Enter on a finished answer copies it.
                let Some(ai) = self.ai.as_ref().filter(|a| a.done && a.error.is_none()) else {
                    return Task::none();
                };
                let text = ai.text.trim().to_string();
                self.history.push(&self.query);
                Task::batch([run(Outcome::Copy(text)), self.hide()])
            }
            Message::Activate
                if self
                    .results
                    .get(self.selected)
                    .is_some_and(|i| i.kind == Kind::Ask) =>
            {
                self.start_ai()
            }
            Message::Activate => {
                let Some(item) = self.results.get(self.selected).cloned() else {
                    return Task::none();
                };
                // "kill" may be on its way to "killer": such a row waits to be chosen.
                if chosen(&self.results, self.selected, self.moved).is_none() {
                    return Task::none();
                }
                let outcome = self.engine.activate(&item, now_secs());
                // Nothing to do (a hint row, a window that just closed): stay open.
                if outcome == Outcome::Nothing {
                    return Task::none();
                }
                // These two stay open: the line with Undo is where they are taken back.
                match outcome {
                    Outcome::ClearClipboard => {
                        self.end_notice();
                        self.deleted = Held::cleared(self.clip.unpinned(), Vec::new());
                        let said = self.say(Notice::Removed);
                        return Task::batch([said, self.relist()]);
                    }
                    Outcome::SuperKey(take) => {
                        let notice = match set_super_key(take) {
                            Ok(()) => Notice::SuperKey(take),
                            Err(e) => {
                                log(&format!("cannot change the Super key: {e}"));
                                Notice::SuperKeyFailed
                            }
                        };
                        self.end_notice();
                        let said = self.say(notice);
                        return Task::batch([said, self.relist()]);
                    }
                    _ => {}
                }
                let act = match outcome {
                    Outcome::Command(command) => {
                        self.record_command(&command);
                        run(Outcome::Command(command))
                    }
                    Outcome::Stop { force, program } => {
                        crate::providers::programs::stop::start(
                            force,
                            *program,
                            self.programs.clone(),
                        );
                        Task::none()
                    }
                    outcome => {
                        self.history.push(&self.query);
                        run(outcome)
                    }
                };
                Task::batch([act, self.hide()])
            }
            Message::LateFiles(n, Some(items))
                if n == self.file_search && self.surface.is_some() =>
            {
                self.merge_late_rows(ProviderId::Files, items);
                Task::none()
            }
            Message::LateResults(n, Some(items))
                if n == self.file_search && self.surface.is_some() && !items.is_empty() =>
            {
                let from = items[0].provider;
                self.merge_late_rows(from, items);
                Task::none()
            }
            Message::LateFiles(..) | Message::LateResults(..) => Task::none(),
            Message::PreviewKey(key, took) => {
                if self.trace {
                    log(&format!("preview key read in {} µs", took.as_micros()));
                }
                if self.preview_key.is_some() {
                    self.preview_label = Some(key.label());
                    self.preview_key = Some(key);
                }
                Task::none()
            }
            Message::Preview => self.preview_selected().unwrap_or_else(Task::none),
            Message::PreviewRequest(reply) => {
                if !reply.awaited() {
                    return Task::none();
                }
                reply.send(self.surface.is_some());
                self.preview_selected().unwrap_or_else(Task::none)
            }
            Message::Thumbnail(found) => {
                let key = found.path.to_string_lossy().into_owned();
                if self.surface.is_none() {
                    return Task::none();
                }
                let generation = self.pane.generation_of(&key);
                match (&found.thumb, generation) {
                    (Some(t), _) => {
                        let picture = found.large.unwrap_or_else(|| t.pane.clone());
                        self.pane.accept_thumbnail(&key, picture);
                    }
                    (None, Some(generation)) => {
                        self.pane.accept_picture(&key, generation, None);
                    }
                    (None, None) => {}
                }
                if found.last {
                    self.asked_thumbs
                        .retain(|asked| *asked != (key.clone(), found.want));
                    if matches!(found.want, Want::Pane(..)) {
                        self.large_for = Some(key.clone());
                    }
                }
                self.found_thumbs.insert(key, found.thumb);
                Task::none()
            }
            Message::Scale(scale) => {
                if self.scale.replace(scale).is_some_and(|old| old != scale) {
                    self.pictures.clear();
                }
                Task::none()
            }
            Message::Reveal => {
                let Some(item) = self
                    .results
                    .get(self.selected)
                    .filter(|i| crate::providers::paths::is_file_row(i))
                else {
                    let second = self
                        .results
                        .get(self.selected)
                        .and_then(|item| self.engine.secondary(item));
                    let Some(outcome) = second else {
                        return self.update(Message::Activate);
                    };
                    self.history.push(&self.query);
                    let act = run(outcome);
                    return Task::batch([act, self.hide()]);
                };
                let outcome = crate::providers::files::reveal(item);
                self.history.push(&self.query);
                let act = run(outcome);
                Task::batch([act, self.hide()])
            }
            Message::Done => Task::none(),
            Message::Loaded(Loaded(slot)) => {
                if let Some(p) = slot.lock().ok().and_then(|mut s| s.take()) {
                    self.engine.add(p);
                    if self.open_with.is_some() {
                        let key = self.results.get(self.selected).map(|i| i.key.clone());
                        let task = self.refresh();
                        self.selected = key
                            .and_then(|k| self.results.iter().position(|i| i.key == k))
                            .unwrap_or(0);
                        return task;
                    }
                    if !self.query.is_empty() {
                        return self.refresh();
                    }
                }
                Task::none()
            }
            Message::Picture(key, epoch, picture) => {
                self.asking_pictures.remove(&key);
                // Not kept when the entry was deleted, cleared or pruned while it decoded.
                if self.clip.has(&key) && self.pictures.accept(key.clone(), epoch, picture.clone())
                {
                    self.apply_picture(key, picture);
                }
                Task::none()
            }
            Message::PaneMore(key, generation, extra) => {
                self.pane.accept(&key, generation, extra);
                Task::none()
            }
            Message::Configured(id) => {
                if Some(id) != self.surface {
                    return Task::none();
                }
                self.panel_area.configured();
                // The display is reached through a surface, so through the first one.
                if std::mem::replace(&mut self.listening, true) {
                    return Task::none();
                }
                window::run(id, display_address)
                    .map(|address| cosmic::Action::App(Message::Display(address)))
            }
            Message::Display(0) => Task::none(),
            // SAFETY: the toolkit's display lasts as long as the service does.
            Message::Display(address) => {
                let enters =
                    unsafe { crate::text_input_enter::enters(address as *mut std::ffi::c_void) };
                cosmic::task::stream(cosmic::iced::futures::StreamExt::map(enters, |()| {
                    cosmic::Action::App(Message::TextInputEntered)
                }))
            }
            Message::TextInputEntered => {
                self.reenter_text_input.set(true);
                Task::none()
            }
            Message::Frame(id) => {
                // Only the launcher's own frames: the anchor surface draws too.
                if Some(id) != self.surface {
                    return Task::none();
                }
                let pane = self.fill_pane();
                let Some(sent) = self.pending_show.take() else {
                    return pane;
                };
                let ms = now_us().saturating_sub(sent) as f64 / 1000.0;
                log(&format!(
                    "first frame {ms:.2} ms after the client sent show"
                ));
                // Focus only once the surface exists; a focus task issued with
                // get_layer_surface runs before it and typed keys go nowhere.
                Task::batch([
                    text_input::focus(search_id()),
                    pane,
                    window::scale_factor(id)
                        .map(|scale| cosmic::Action::App(Message::Scale(scale))),
                ])
            }
        }
    }

    fn subscriptions(&self) -> Subscription<Message> {
        let mut subs = vec![
            control_socket(),
            // Always on: a new surface may be configured before anything else is subscribed.
            window::open_events().map(Message::Configured),
            self.core()
                .watch_config::<crate::config::Config>(crate::config::ID)
                .map(|update| Message::Settings(update.config)),
        ];
        if self.surface.is_some() {
            subs.push(event::listen_with(input_message));
        }
        if self.thumbs.is_some() {
            subs.push(thumbnail_results());
        }
        if self.pending_show.is_some() || self.pane_stale() {
            subs.push(window::frames().map(|(id, _)| Message::Frame(id)));
        }
        Subscription::batch(subs)
    }

    /// Whether the pane shows something other than the selected row.
    fn pane_stale(&self) -> bool {
        if self.ai.is_some() {
            return false;
        }
        let row = chosen(&self.results, self.selected, self.moved);
        self.pane.stale(row.map(|i| &self.results[i]))
    }

    /// Builds the pane for the selected row, once a frame has shown the list.
    /// What the provider holds comes now; file metadata and related
    /// conversions follow from a worker.
    fn fill_pane(&mut self) -> Task<Message> {
        if !self.pane_stale() {
            return Task::none();
        }
        let row = chosen(&self.results, self.selected, self.moved);
        let Some(item) = row.map(|i| &self.results[i]) else {
            self.pane.reset();
            return Task::none();
        };
        let key = item.key.clone();
        let mut preview = self.engine.preview(item);
        // Keeps the place of a file's picture free from the start.
        let path = std::path::Path::new(&key);
        if crate::providers::paths::is_file_row(item)
            && self.thumbs.as_ref().is_some_and(|t| t.expects(path))
        {
            preview.picture_source = Some(path.to_path_buf());
        }
        let generation = self.pane.fill(item.clone(), preview);
        if let Some(at) = self.applied_at.filter(|_| self.trace) {
            let ms = at.elapsed().as_secs_f64() * 1000.0;
            log(&format!(
                "pane filled {ms:.2} ms after the query was applied"
            ));
        }
        let known = match self.found_thumbs.get(&key) {
            Some(t) => Some(t.clone()),
            None => self.pictures.get(&key),
        };
        match known {
            Some(Some(t)) => {
                self.pane.accept_thumbnail(&key, t.pane.clone());
            }
            // Already found to have no picture: no place is kept for it.
            Some(None) => {
                self.pane.accept_picture(&key, generation, None);
            }
            None => {}
        }
        let mut tasks = Vec::new();
        let more: Option<PaneJob> = if crate::providers::paths::is_file_row(item) {
            let path = std::path::PathBuf::from(&item.key);
            Some(Box::new(move || {
                let now_ms = (now_us() / 1000) as i64;
                (
                    Vec::new(),
                    crate::providers::files::metadata_facts(&path, now_ms),
                )
            }))
        } else if item.kind == Kind::Answer {
            let slow = self.slow_answers.clone();
            let (query, answer) = (self.query.trim().to_string(), item.title.clone());
            Some(Box::new(move || {
                (slow.related(&query, &answer), Vec::new())
            }))
        } else {
            None
        };
        if let Some(job) = more {
            tasks.push(cosmic::task::future(async move {
                match tokio::task::spawn_blocking(job).await {
                    Ok(extra) => Message::PaneMore(key, generation, extra),
                    Err(_) => Message::Done,
                }
            }));
        }
        Task::batch(tasks)
    }

    /// Keeps `command` in the command history unless it was typed to be left out, and says
    /// whether it was. Commands never enter the search history.
    fn record_command(&mut self, command: &str) -> bool {
        self.commands.record_typed(&self.query, command)
    }

    fn move_selection(&mut self, by: i32) {
        self.recall = None;
        self.moved = true;
        self.clicked = None;
        if !self.results.is_empty() {
            let last = self.results.len() as i32 - 1;
            self.selected = (self.selected as i32 + by).clamp(0, last) as usize;
        }
    }

    /// Asks for the thumbnails of the files in view that have none yet, the
    /// selected one first and, for the pane, large.
    fn ask_thumbnails(&mut self) {
        let Some(thumbs) = self.thumbs.as_ref().filter(|_| self.surface.is_some()) else {
            return;
        };
        let (entries, heights) = self.lines();
        let height = layout::area_height(layout::list_height(&heights));
        let wanted = wanted_thumbnails(
            &self.results,
            self.selected,
            &layout::rows_drawn(&entries, self.list_top, height),
            // The selected file's large picture, unless it has none at all.
            |key| match self.found_thumbs.get(key) {
                Some(None) => None,
                _ if self.large_for.as_deref() == Some(key) => None,
                _ => self.scale.map(|scale| Want::Pane(large_size(scale), scale)),
            },
            |key| self.found_thumbs.contains_key(key),
        );
        if wanted == self.asked_thumbs {
            return;
        }
        thumbs.request(wanted.iter().map(|(key, want)| (key.into(), *want)));
        self.asked_thumbs = wanted;
    }

    /// Records a copied image's picture (none: unreadable) for its row and, if the pane shows
    /// that row, for the pane.
    fn apply_picture(&mut self, key: String, picture: Option<Thumb>) {
        if let Some(generation) = self.pane.generation_of(&key) {
            match &picture {
                Some(t) => {
                    self.pane.accept_thumbnail(&key, t.pane.clone());
                }
                None => {
                    self.pane.accept_picture(&key, generation, None);
                }
            }
        }
        self.note_clip_thumb(key, picture);
    }

    /// Keeps a clipboard row's picture in `found_thumbs`, dropping the oldest past the cache's
    /// capacity so it stays as bounded as the cache while the launcher is open.
    fn note_clip_thumb(&mut self, key: String, picture: Option<Thumb>) {
        for old in self.clip_thumb_keys.note(&key) {
            self.found_thumbs.remove(&old);
        }
        self.found_thumbs.insert(key, picture);
    }

    /// Makes the pictures of the copied images in view and in the pane that have none yet: from
    /// the cache at once, else from one worker decode that serves row and pane.
    fn ask_pictures(&mut self) -> Task<Message> {
        let Some(scale) = self.scale.filter(|_| self.surface.is_some()) else {
            return Task::none();
        };
        let (entries, heights) = self.lines();
        let height = layout::area_height(layout::list_height(&heights));
        let drawn = layout::rows_drawn(&entries, self.list_top, height);
        let mut wanted = Vec::new();
        for i in std::iter::once(self.selected).chain(drawn) {
            let Some(item) = self.results.get(i).filter(|i| i.kind == Kind::Clip) else {
                continue;
            };
            if self.found_thumbs.contains_key(&item.key) {
                continue;
            }
            let key = item.key.clone();
            if let Some(known) = self.pictures.get(&key) {
                self.apply_picture(key, known);
                continue;
            }
            let Some(path) = self.engine.preview(item).picture_source else {
                // Text and file entries have no picture; remember that.
                self.note_clip_thumb(key, None);
                continue;
            };
            if !wanted.iter().any(|(k, _)| *k == key) {
                wanted.push((key, path));
            }
        }
        let keys: Vec<String> = wanted.iter().map(|(k, _)| k.clone()).collect();
        let start = pictures_to_start(&keys, &self.asking_pictures, MAX_DECODES);
        let epoch = self.pictures.epoch();
        let mut tasks = Vec::new();
        for (key, path) in wanted.into_iter().filter(|(k, _)| start.contains(k)) {
            self.asking_pictures.insert(key.clone());
            tasks.push(cosmic::task::future(async move {
                let decoded =
                    tokio::task::spawn_blocking(move || crate::thumb_image::picture(&path, scale))
                        .await;
                Message::Picture(key, epoch, decoded.ok().flatten())
            }));
        }
        Task::batch(tasks)
    }

    /// The panel's height for what is listed now.
    fn panel_height(&self) -> u32 {
        layout::panel_height(self.list_area())
    }

    /// The height of what is under the chips' line. Choosing an app keeps that of the search
    /// it replaced, so the panel stays as it was however few apps match.
    fn list_area(&self) -> u32 {
        if self.ai.is_some() {
            return layout::AI_LIST_HEIGHT;
        }
        let rows = match &self.open_with {
            Some(choosing) => &choosing.back.results,
            None => &self.results,
        };
        let heights = layout::entries(rows).into_iter().map(layout::entry_height);
        layout::list_height(&heights.collect::<Vec<_>>())
    }

    /// The list's lines and their heights.
    fn lines(&self) -> (Vec<Entry>, Vec<u32>) {
        let entries = layout::entries(&self.results);
        let heights = entries.iter().map(|e| layout::entry_height(*e)).collect();
        (entries, heights)
    }

    /// After a change: scroll the list to the selection and tell the compositor
    /// the panel's height if it changed. See [`PanelArea`] for when that is possible.
    fn fit_panel(&mut self) -> Task<Message> {
        let Some(id) = self.surface else {
            return Task::none();
        };
        if self.ai.is_none() && !self.results.is_empty() {
            let (entries, heights) = self.lines();
            let selected = self.selected.min(self.results.len() - 1);
            if let Some(row) = layout::entry_of_row(&entries, selected) {
                // A section's first row scrolls its header into view too.
                let first = match row.checked_sub(1).map(|h| entries[h]) {
                    Some(Entry::Header(_)) if self.clicked != Some(selected) => row - 1,
                    _ => row,
                };
                let avail = layout::area_height(self.list_area());
                self.list_top = layout::keep_visible(&heights, self.list_top, first, row, avail);
            }
        } else {
            self.list_top = 0;
        }
        let Some(height) = self.panel_area.change(self.panel_height()) else {
            return Task::none();
        };
        // Both take effect with the surface's next frame, the one with the new height.
        Task::batch([
            set_input_area(id, height),
            cosmic_blur_shape::set_padding(id, blur_padding(height)),
        ])
    }

    fn window_view(&self, id: window::Id) -> Element<'_, Message> {
        if id == self.anchor {
            return widget::Space::new().into();
        }
        let pal = view::Palette::current();
        let hint = if self.open_with.is_some() {
            "Search apps…"
        } else {
            "Search apps, files, answers…"
        };
        let input = text_input::text_input(hint, &self.query)
            .padding([0, layout::INPUT_PAD_X])
            .leading_icon(view::search_glyph(pal))
            .id(search_id())
            .style(view::field_style(pal))
            .size(view::field_text_size())
            // Enter is read from the key event (key_message), which knows
            // whether Ctrl was held at that moment.
            .on_input(Message::Query)
            // Tab would move the keyboard to the pane's buttons, which take
            // Enter as well as the list.
            .on_tab(Message::Done)
            .on_unfocus(Message::Unfocused);
        let field = view::search_field(input, self.preview_key.clone(), &self.reenter_text_input);
        let mut body = widget::Column::new()
            .height(Length::Fill)
            .push(view::field(field));
        if let Some(ai) = &self.ai {
            let height = layout::panel_height(layout::AI_LIST_HEIGHT);
            body = body.push(view::separator(pal)).push(
                widget::container(ai_panel(ai))
                    .padding([layout::LIST_PAD_TOP as u16, layout::AI_PAD_X])
                    .height(Length::Fill),
            );
            return view::panel(pal, height, body);
        }
        let (entries, _) = self.lines();
        let list = self.list_area();
        let notice = self.notice.as_ref().map(|n| match n {
            Notice::Removed => (self.deleted.label(), true),
            Notice::SuperKey(true) => ("Super opens Sextant".to_string(), true),
            Notice::SuperKey(false) => ("Super opens COSMIC Launcher".to_string(), true),
            Notice::SuperKeyFailed => ("Could not change the Super key".to_string(), false),
        });
        body = body.push(match &self.open_with {
            _ if notice.is_some() => {
                let (text, undo) = notice.unwrap_or_default();
                view::notice_line(pal, text, undo)
            }
            Some(choosing) => {
                view::open_with_line(pal, choosing.file_name(), !self.results.is_empty())
            }
            None => view::chips(pal, self.mode),
        });
        if list > 0 {
            let rows = view::list(
                pal,
                &self.results,
                &entries,
                self.list_top,
                layout::area_height(list),
                // No row is highlighted while none is chosen.
                chosen(&self.results, self.selected, self.moved).unwrap_or(usize::MAX),
                &self.query,
                &self.found_thumbs,
            );
            // The pane is drawn for the row it was last filled for, which
            // may be a row no longer listed, until the frame after the list
            // draws fills it for the selected row.
            let shown = self.pane.shown();
            let pane = view::pane(
                pal,
                shown.map(|(i, _)| i),
                shown.map(|(_, p)| p),
                self.preview_label.as_deref(),
            );
            body = body
                .push(view::separator(pal))
                .push(view::split(pal, rows, pane));
        }
        view::panel(pal, layout::panel_height(list), body)
    }
}

/// A number that differs when other rows are listed, or the same ones in another order.
fn row_keys(rows: &[Item]) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    for row in rows {
        row.key.hash(&mut hasher);
    }
    hasher.finish()
}

fn surface_width() -> u32 {
    layout::PANEL_WIDTH + 2 * layout::SHADOW_PAD
}

/// The part of the surface that takes clicks: a panel `height` tall and its shadow. The rest
/// of the surface lets them through to what is under it.
fn input_area(height: u32) -> cosmic::iced::Rectangle {
    cosmic::iced::Rectangle {
        x: 0.0,
        y: 0.0,
        width: surface_width() as f32,
        height: (height + 2 * layout::SHADOW_PAD) as f32,
    }
}

fn set_input_area(id: window::Id, height: u32) -> Task<Message> {
    use cosmic::iced::platform_specific::runtime::wayland::{Action, layer_surface};
    cosmic::iced::runtime::task::effect(cosmic::iced::runtime::Action::PlatformSpecific(
        cosmic::iced::platform_specific::runtime::Action::Wayland(Action::LayerSurface(
            layer_surface::Action::InputZone {
                id,
                zone: Some(vec![input_area(height)]),
            },
        )),
    ))
}

/// Tells COSMIC where the rounded panel, `height` tall, sits inside the surface: what is around
/// it as padding, the panel's corners as radii. With a frosted theme the
/// compositor blurs the background behind the surface, and these keep that
/// blur inside the rounded panel instead of the whole surface rectangle.
fn panel_shape(id: window::Id, height: u32) -> Task<Message> {
    cosmic_blur_shape::shape(id, layout::PANEL_RADIUS as u32, blur_padding(height))
}

fn blur_padding(height: u32) -> cosmic_blur_shape::Padding {
    let shadow = layout::SHADOW_PAD as i32;
    cosmic_blur_shape::Padding {
        bottom: layout::surface_height() as i32 - shadow - height as i32,
        ..cosmic_blur_shape::Padding::uniform(shadow)
    }
}

/// Keys and wheel movements, wherever the pointer is. A widget that scrolls by
/// itself keeps its own.
fn input_message(event: Event, status: event::Status, window: window::Id) -> Option<Message> {
    match event {
        Event::Mouse(mouse::Event::WheelScrolled { delta }) => (status == event::Status::Ignored)
            .then(|| {
                Message::Wheel(match delta {
                    mouse::ScrollDelta::Lines { y, .. } => -y,
                    mouse::ScrollDelta::Pixels { y, .. } => -y / layout::ROW_HEIGHT as f32,
                })
            }),
        event => key_message(event, status, window),
    }
}

/// Keys the launcher handles whether or not the search field consumed them.
fn key_message(event: Event, _status: event::Status, _window: window::Id) -> Option<Message> {
    let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = event else {
        return None;
    };
    match key.as_ref() {
        Key::Named(Named::Escape) if modifiers.is_empty() => Some(Message::Escape),
        Key::Named(Named::ArrowDown) => Some(Message::Move(1)),
        Key::Named(Named::ArrowUp) => Some(Message::Move(-1)),
        Key::Named(Named::PageDown) => Some(Message::Page(1)),
        Key::Named(Named::PageUp) => Some(Message::Page(-1)),
        Key::Character(c) if modifiers.control() && c == "n" => Some(Message::Move(1)),
        Key::Named(Named::Enter) if modifiers.control() => Some(Message::Reveal),
        Key::Named(Named::Enter) if modifiers.shift() => Some(Message::RunQuiet),
        Key::Named(Named::Enter) => Some(Message::Activate),
        Key::Character(c) if modifiers.control() && c.eq_ignore_ascii_case("o") => {
            Some(if modifiers.shift() {
                Message::OpenWith
            } else {
                Message::Open
            })
        }
        Key::Character(c) if modifiers.control() && c.eq_ignore_ascii_case("d") => {
            Some(Message::ClipDelete)
        }
        Key::Character(c)
            if modifiers.control() && modifiers.shift() && c.eq_ignore_ascii_case("p") =>
        {
            Some(Message::ClipPin)
        }
        Key::Character(c) if modifiers.control() && matches!(c, "1" | "2" | "3" | "4") => {
            let n: usize = c.parse().ok()?;
            Some(Message::SetMode(Mode::BROWSE[n - 1]))
        }
        Key::Character(c) if modifiers.control() && c == "p" => Some(Message::Move(-1)),
        Key::Character(c) if modifiers.control() && c.eq_ignore_ascii_case("z") => {
            Some(Message::Undo)
        }
        _ => None,
    }
}

/// Shows the file at `path` in the previewer, off the UI thread.
fn preview_task(path: String) -> Task<Message> {
    cosmic::task::future(async move {
        let _ = tokio::task::spawn_blocking(move || {
            crate::previewer::show(std::path::Path::new(&path))
        })
        .await;
        Message::Done
    })
}

/// The file a preview would show: the selected row when Sextant is showing, the previewer
/// is installed and the row is a file.
fn preview_target(showing: bool, previewer: bool, selected: Option<&Item>) -> Option<&str> {
    selected
        .filter(|i| showing && previewer && crate::providers::paths::is_file_row(i))
        .map(|i| i.key.as_str())
}

/// How long the app has to take a `preview` request. Shorter than the client's own wait
/// (`PREVIEW_TIMEOUT` in main.rs), so a request the client gave up on is never acted on.
const PREVIEW_DECISION: std::time::Duration = std::time::Duration::from_millis(200);

/// The control socket's `preview` request: the answer goes back to the waiting client once
/// the app has decided.
#[derive(Clone)]
pub struct PreviewReply(
    std::sync::Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<bool>>>>,
);

impl std::fmt::Debug for PreviewReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PreviewReply")
    }
}

impl PreviewReply {
    fn new() -> (Self, tokio::sync::oneshot::Receiver<bool>) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        (
            Self(std::sync::Arc::new(std::sync::Mutex::new(Some(tx)))),
            rx,
        )
    }

    /// Whether the client still waits. One that gave up has moved on to its own handling of
    /// the key, so acting on the request now would make one press do two things.
    fn awaited(&self) -> bool {
        self.0
            .lock()
            .is_ok_and(|t| t.as_ref().is_some_and(|tx| !tx.is_closed()))
    }

    fn send(&self, handled: bool) {
        if let Some(tx) = self.0.lock().ok().and_then(|mut t| t.take()) {
            let _ = tx.send(handled);
        }
    }
}

/// A thumbnail result with its pictures decoded.
#[derive(Debug, Clone)]
pub struct FileThumb {
    path: std::path::PathBuf,
    want: Want,
    /// The small pictures; none when the file has no thumbnail.
    thumb: Option<Thumb>,
    /// The pane's picture, when that was asked for and is ready.
    large: Option<PanePicture>,
    /// Whether this answers the request.
    last: bool,
}

/// The thumbnail size with enough pixels for the pane's picture at `scale`.
fn large_size(scale: f32) -> ThumbSize {
    let (width, _) = layout::pane_picture_size();
    ThumbSize::at_least((width as f32 * scale).ceil() as u32)
}

/// Thumbnail results, decoded on the thumbnail worker and waiting for the subscription.
static THUMBNAILS: std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<FileThumb>>> =
    std::sync::Mutex::new(None);

/// Starts the thumbnail worker when the previewer is installed. Results are decoded on the
/// worker (once per unchanged file) and handed to [`thumbnail_results`].
fn start_thumbnails() -> Option<crate::thumbnails::Thumbnails> {
    if !crate::previewer::installed() {
        return None;
    }
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    *THUMBNAILS.lock().ok()? = Some(rx);
    let cache = std::sync::Mutex::new(crate::thumb_image::ThumbCache::default());
    Some(crate::thumbnails::Thumbnails::new(
        crate::thumbnails::Config::from_system(),
        move |result| {
            let pictures = result.thumbnail.and_then(|png| {
                let mut cache = cache.lock().ok()?;
                match result.want {
                    Want::Pane(_, scale) if result.last => {
                        let (thumb, large) = cache.with_large(&png, scale)?;
                        Some((thumb, Some(large)))
                    }
                    _ => Some((cache.thumb(&png)?, None)),
                }
            });
            let (thumb, large) = pictures.unzip();
            let _ = tx.send(FileThumb {
                path: result.path,
                want: result.want,
                thumb,
                large: large.flatten(),
                last: result.last,
            });
        },
    ))
}

/// Delivers thumbnail results to the app as messages.
fn thumbnail_results() -> Subscription<Message> {
    use cosmic::iced::futures::SinkExt;
    use cosmic::iced::futures::channel::mpsc::Sender;
    struct Results;
    Subscription::run_with(std::any::TypeId::of::<Results>(), |_| {
        cosmic::iced::stream::channel(8, |mut output: Sender<Message>| async move {
            let Some(mut rx) = THUMBNAILS.lock().ok().and_then(|mut r| r.take()) else {
                return;
            };
            while let Some(found) = rx.recv().await {
                if output.send(Message::Thumbnail(found)).await.is_err() {
                    return;
                }
            }
        })
    })
}

/// Serves the control socket for the service's lifetime.
fn control_socket() -> Subscription<Message> {
    use cosmic::iced::futures::SinkExt;
    use cosmic::iced::futures::channel::mpsc::Sender;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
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
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                // Clients write their line at once; one that connects and stays
                // silent is dropped after a second rather than blocking the next.
                let next = std::time::Duration::from_secs(1);
                while let Ok(Ok(Some(line))) = tokio::time::timeout(next, lines.next_line()).await {
                    let Some(cmd) = Command::parse(&line) else {
                        continue;
                    };
                    if cmd == Command::Preview {
                        let (reply, answer) = PreviewReply::new();
                        if output.send(Message::PreviewRequest(reply)).await.is_err() {
                            return;
                        }
                        let handled = tokio::time::timeout(PREVIEW_DECISION, answer)
                            .await
                            .is_ok_and(|r| r.unwrap_or(false));
                        let _ = write
                            .write_all(ipc::preview_reply(handled).as_bytes())
                            .await;
                        continue;
                    }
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
        Outcome::Command(command) => cosmic::task::future(async move {
            crate::command_run::open(command).await;
            Message::Done
        }),
        // Carried out by the app, which holds the window list.
        Outcome::Stop { .. }
        | Outcome::ClearClipboard
        | Outcome::SuperKey(_)
        | Outcome::Done
        | Outcome::Nothing => Task::none(),
    }
}

fn set_super_key(take: bool) -> Result<(), String> {
    let (config, state) = (
        crate::superkey::config_home(),
        crate::superkey::state_home(),
    );
    crate::providers::actions::set_super_key(take, &config, &state)?;
    log(if take {
        "Super now opens Sextant"
    } else {
        "Super given back"
    });
    Ok(())
}

/// The row Enter acts on before the user moves: the first one, except that
/// the Ask AI row is never chosen for them while anything else is listed, so a
/// reflex Enter never sends the query to an AI service.
/// The row that is chosen: none while the selection rests, unmoved, on a row that waits.
pub fn chosen(results: &[Item], selected: usize, moved: bool) -> Option<usize> {
    let waits = |i: &Item| !moved && crate::providers::cautious(i);
    results
        .get(selected)
        .filter(|i| !waits(i))
        .map(|_| selected)
}

/// The row a move of `by` lands on. With nothing chosen, the first step down chooses the
/// row the selection rests on.
fn step(results: &[Item], selected: usize, moved: bool, by: i32) -> usize {
    let resting = by > 0 && !moved && chosen(results, selected, moved).is_none();
    let last = results.len().saturating_sub(1) as i32;
    (selected as i32 + by - i32::from(resting)).clamp(0, last) as usize
}

pub fn default_selection(results: &[Item]) -> usize {
    // Under "quit" and "kill" the web search is no stand-in for a program row.
    let stopping = results.iter().any(|i| i.provider == ProviderId::Programs);
    results
        .iter()
        .position(|i| {
            i.kind != Kind::Ask
                && !crate::providers::cautious(i)
                && !(stopping && i.provider == ProviderId::Web)
        })
        .or_else(|| results.iter().position(crate::providers::cautious))
        .unwrap_or(0)
}

/// Pictures decoded at once; a screenshot is tens of milliseconds of work.
const MAX_DECODES: usize = 2;

/// Which of the `wanted` keys (selected row first, then the rows in view) to start decoding:
/// those not already running, as many as leave `limit` running. Rows no longer wanted are
/// simply not started, so holding Down over big screenshots decodes the ones in view.
fn pictures_to_start(
    wanted: &[String],
    running: &std::collections::HashSet<String>,
    limit: usize,
) -> Vec<String> {
    wanted
        .iter()
        .filter(|k| !running.contains(*k))
        .take(limit.saturating_sub(running.len()))
        .cloned()
        .collect()
}

/// The files whose thumbnails to look for: the selected row, then the others in
/// `drawn`, leaving out rows that aren't files and files already looked up. `large` is what
/// the pane still needs for the selected row, which brings its small picture too.
fn wanted_thumbnails(
    results: &[Item],
    selected: usize,
    drawn: &[usize],
    large: impl Fn(&str) -> Option<Want>,
    known: impl Fn(&str) -> bool,
) -> Vec<(String, Want)> {
    std::iter::once(selected)
        .chain(drawn.iter().copied().filter(|&i| i != selected))
        .filter_map(|i| Some((i, results.get(i)?)))
        .filter(|(_, item)| crate::providers::paths::is_file_row(item))
        .filter_map(|(i, item)| {
            let small = || (!known(&item.key)).then_some(Want::Row);
            let want = if i == selected {
                large(&item.key).or_else(small)
            } else {
                small()
            };
            Some((item.key.clone(), want?))
        })
        .collect()
}

/// Adds late rows to `results` and keeps `selected` on the row it should be on.
/// Merges late rows from `from` into `results`. A row the user has not moved
/// off keeps the selection when the batch replaces it and still lists it, so a
/// refreshed list never changes what Enter would open.
fn merge_late(
    engine: &Engine,
    results: &mut Vec<Item>,
    selected: &mut usize,
    moved: bool,
    from: ProviderId,
    items: Vec<Item>,
    now: u64,
) {
    let key = results.get(*selected).map(|i| i.key.clone());
    let on_replaced = results.get(*selected).is_some_and(|i| i.provider == from);
    engine.merge_from(results, from, items, now);
    // The target row is chosen from the ranking, then found again among the
    // grouped rows.
    let kept = key
        .as_deref()
        .filter(|_| on_replaced)
        .and_then(|k| results.iter().position(|i| i.key == k));
    let target = results
        .get(kept.unwrap_or_else(|| selection_after_late_rows(results, key.as_deref(), moved)))
        .map(|i| i.key.clone());
    *results = layout::group(std::mem::take(results));
    *selected = target
        .and_then(|k| results.iter().position(|i| i.key == k))
        .unwrap_or(0);
}

/// The rows a fresh show starts with: the sign-in row, then whatever hint is
/// due, then the saved recent files, grouped.
fn first_rows(offer: Vec<Item>, saved: Vec<Item>, sign_in: Option<Item>) -> Vec<Item> {
    let mut rows: Vec<Item> = sign_in.into_iter().chain(offer).collect();
    rows.extend(saved);
    layout::group(rows)
}

/// Whether the file provider is asked for `text`: one letter matches most of
/// home, so it waits for a second; nothing typed lists the recent files.
fn wants_file_rows(text: &str) -> bool {
    text.trim().chars().count() != 1
}

/// Where the selection goes when late rows are merged in. Until the user
/// moves it, it follows [`default_selection`], so a file found a moment after
/// the instant rows wins over the web fallback; after a move it stays on the
/// row the user chose.
pub fn selection_after_late_rows(results: &[Item], previous: Option<&str>, moved: bool) -> usize {
    if !moved {
        return default_selection(results);
    }
    previous
        .and_then(|k| results.iter().position(|i| i.key == k))
        .unwrap_or(0)
}

fn ai_panel(ai: &AiAnswer) -> Element<'_, Message> {
    let body: Element<'_, Message> = match (&ai.error, ai.text.is_empty(), ai.done) {
        (Some(e), true, _) => widget::text::body(format!("Couldn’t get an answer: {e}")).into(),
        // What arrived stays readable above the error that cut it short.
        (Some(e), false, _) => widget::Column::new()
            .spacing(8)
            .push(widget::text::body(ai.text.as_str()))
            .push(widget::text::caption(format!("Stopped: {e}")))
            .into(),
        (None, true, false) => widget::text::body("Thinking…").into(),
        (None, true, true) => widget::text::body("No answer came back.").into(),
        (None, false, _) => widget::text::body(ai.text.as_str()).into(),
    };
    let hint = if ai.done && ai.error.is_none() {
        "Enter copies the answer · Escape goes back"
    } else {
        "Escape goes back"
    };
    widget::Column::new()
        .spacing(8)
        .push(widget::text::caption(format!("Asked: {}", ai.question)))
        .push(widget::scrollable(widget::container(body).padding([4, 10])).height(Length::Fill))
        .push(widget::text::caption(hint))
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

/// The `wl_display` behind a surface as a number, which a message can carry; 0 without one.
fn display_address(surface: &dyn window::Window) -> usize {
    use window::raw_window_handle::RawDisplayHandle;
    match surface.display_handle().map(|h| h.as_raw()) {
        Ok(RawDisplayHandle::Wayland(display)) => display.display.as_ptr() as usize,
        _ => 0,
    }
}

/// Reads the installed apps off the UI thread; `Message::Loaded` puts them in
/// the engine, replacing any earlier list.
fn load_apps() -> Task<Message> {
    cosmic::task::future(async {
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
            Ok(p) => Message::Loaded(Loaded(std::sync::Arc::new(std::sync::Mutex::new(Some(p))))),
            Err(_) => Message::Done,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::keyboard::{Location, Modifiers, key};

    fn press(key: Key, modifiers: Modifiers) -> Option<Message> {
        let event = Event::Keyboard(keyboard::Event::KeyPressed {
            modified_key: key.clone(),
            key,
            physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
            location: Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        });
        key_message(event, event::Status::Ignored, window::Id::unique())
    }

    #[test]
    fn enter_and_ctrl_enter_are_told_apart_by_the_press_itself() {
        let enter = || Key::Named(Named::Enter);
        assert!(matches!(
            press(enter(), Modifiers::empty()),
            Some(Message::Activate)
        ));
        assert!(matches!(
            press(enter(), Modifiers::CTRL),
            Some(Message::Reveal)
        ));
    }

    #[test]
    fn clipboard_keys_use_chords_the_field_does_not_consume() {
        let ch = |c: &str| Key::Character(c.into());
        assert!(matches!(
            press(ch("d"), Modifiers::CTRL),
            Some(Message::ClipDelete)
        ));
        assert!(matches!(
            press(ch("P"), Modifiers::CTRL | Modifiers::SHIFT),
            Some(Message::ClipPin)
        ));
        assert!(matches!(
            press(ch("p"), Modifiers::CTRL),
            Some(Message::Move(-1))
        ));
        assert!(press(ch("p"), Modifiers::empty()).is_none());
        assert!(press(ch("p"), Modifiers::SHIFT).is_none());
    }

    #[test]
    fn chords_the_field_ignores_make_no_message() {
        let ch = |c: &str| Key::Character(c.into());
        assert!(press(ch(" "), Modifiers::ALT).is_none());
        assert!(press(Key::Named(Named::Delete), Modifiers::CTRL).is_none());
        assert!(press(ch("a"), Modifiers::CTRL).is_none());
        assert!(press(ch("p"), Modifiers::ALT).is_none());
        assert!(press(ch(" "), Modifiers::LOGO).is_none());
    }

    fn row(kind: Kind) -> Item {
        Item {
            provider: ProviderId::Web,
            key: format!("{kind:?}"),
            title: String::new(),
            subtitle: None,
            icon: None,
            score: 0,
            kind,
        }
    }

    #[test]
    fn the_ask_row_is_never_the_default_while_anything_else_is_listed() {
        assert_eq!(default_selection(&[row(Kind::Ask), row(Kind::Web)]), 1);
        assert_eq!(default_selection(&[row(Kind::App), row(Kind::Ask)]), 0);
        assert_eq!(default_selection(&[row(Kind::Ask)]), 0);
        assert_eq!(default_selection(&[]), 0);
    }

    #[test]
    fn a_late_file_row_above_the_web_fallback_takes_the_selection_until_the_user_moves() {
        // Instant rows: Ask, Web; Web was the default. The file row lands on top.
        let merged = [row(Kind::File), row(Kind::Ask), row(Kind::Web)];
        assert_eq!(selection_after_late_rows(&merged, Some("Web"), false), 0);
        // After a move, the selection stays on the row the user chose.
        assert_eq!(selection_after_late_rows(&merged, Some("Web"), true), 2);
        assert_eq!(selection_after_late_rows(&merged, Some("Gone"), true), 0);
    }

    #[test]
    fn late_rows_join_the_search_and_leave_a_chosen_row_selected() {
        let engine = Engine::new(Vec::new(), crate::frecency::Frecency::default());
        let keyed = |kind, provider, key: &str| Item {
            key: key.to_string(),
            provider,
            ..row(kind)
        };
        let path = keyed(Kind::Path, ProviderId::Paths, "/a/notes.txt");
        let web = keyed(Kind::Web, ProviderId::Web, "web:notes");
        let late = keyed(Kind::File, ProviderId::Files, "/b/notes.txt");
        let keys = |rows: &[Item]| rows.iter().map(|i| i.key.clone()).collect::<Vec<_>>();

        let mut results = vec![path.clone(), web.clone()];
        let mut selected = 1;
        merge_late(
            &engine,
            &mut results,
            &mut selected,
            true,
            ProviderId::Files,
            vec![late.clone()],
            0,
        );
        assert_eq!(
            keys(&results),
            ["/a/notes.txt", "/b/notes.txt", "web:notes"]
        );
        assert_eq!(selected, 2);

        let mut results = vec![path, web];
        let mut selected = 1;
        merge_late(
            &engine,
            &mut results,
            &mut selected,
            false,
            ProviderId::Files,
            vec![late],
            0,
        );
        assert_eq!(selected, 0);
    }

    #[test]
    fn a_late_file_matching_as_typed_takes_the_selection_from_a_typo_app() {
        let engine = Engine::new(Vec::new(), crate::frecency::Frecency::default());
        let merged = |file_score, moved| {
            let app = Item {
                provider: ProviderId::Apps,
                score: crate::fuzzy::TYPO_WHOLE,
                ..row(Kind::App)
            };
            let file = Item {
                score: file_score,
                ..files_row("/a/paint.txt")
            };
            let mut results = vec![app, row(Kind::Web)];
            let mut selected = 0;
            let from = ProviderId::Files;
            merge_late(
                &engine,
                &mut results,
                &mut selected,
                moved,
                from,
                vec![file],
                0,
            );
            results[selected].kind
        };
        assert_eq!(merged(1500, false), Kind::File);
        assert_eq!(merged(1500, true), Kind::App);
        // A file that is itself a typo match stays below the app.
        assert_eq!(merged(40, false), Kind::App);
    }

    fn files_row(key: &str) -> Item {
        Item {
            key: key.to_string(),
            provider: ProviderId::Files,
            ..row(Kind::File)
        }
    }

    #[test]
    fn an_empty_fresh_list_removes_the_saved_rows() {
        let engine = Engine::new(Vec::new(), crate::frecency::Frecency::default());
        let mut results = vec![files_row("/gone1"), files_row("/gone2")];
        let mut selected = 0;
        let from = ProviderId::Files;
        merge_late(&engine, &mut results, &mut selected, false, from, vec![], 0);
        assert!(results.is_empty());
    }

    #[test]
    fn a_fresh_list_keeps_the_selection_on_the_same_file() {
        let engine = Engine::new(Vec::new(), crate::frecency::Frecency::default());
        let scored = |key: &str, score| Item {
            score,
            ..files_row(key)
        };
        let from = ProviderId::Files;
        // Saved: a above b, a selected. Fresh: b is now newer than a.
        let mut results = vec![scored("/a", 2000), scored("/b", 1000)];
        let mut selected = 0;
        let fresh = vec![scored("/b", 2000), scored("/a", 1000)];
        merge_late(&engine, &mut results, &mut selected, false, from, fresh, 0);
        assert_eq!(results[0].key, "/b");
        assert_eq!(results[selected].key, "/a");
        // The selected file left the list: the selection falls back to the top.
        let mut results = vec![scored("/a", 2000), scored("/b", 1000)];
        let mut selected = 1;
        merge_late(
            &engine,
            &mut results,
            &mut selected,
            false,
            from,
            vec![scored("/c", 5)],
            0,
        );
        assert_eq!(results[selected].key, "/c");
    }

    #[test]
    fn a_show_draws_the_saved_recent_files_with_the_other_first_rows() {
        let keys = |rows: &[Item]| rows.iter().map(|i| i.key.clone()).collect::<Vec<_>>();
        let hint = Item {
            key: "hint".into(),
            provider: ProviderId::Actions,
            ..row(Kind::Action)
        };
        let sign_in = Item {
            key: "sign-in".into(),
            provider: ProviderId::Contacts,
            ..row(Kind::Contact)
        };
        let saved = vec![files_row("/a"), files_row("/b")];
        assert_eq!(keys(&first_rows(vec![], saved.clone(), None)), ["/a", "/b"]);
        assert_eq!(
            keys(&first_rows(vec![hint.clone()], vec![], None)),
            ["hint"]
        );
        let all = first_rows(vec![hint], saved, Some(sign_in));
        assert_eq!(keys(&all), ["sign-in", "hint", "/a", "/b"]);
    }

    #[test]
    fn the_file_provider_is_asked_for_nothing_typed_and_for_two_letters_but_not_one() {
        assert!(wants_file_rows(""));
        assert!(wants_file_rows("  "));
        assert!(!wants_file_rows("a"));
        assert!(!wants_file_rows(" a "));
        assert!(wants_file_rows("ab"));
    }

    #[test]
    fn at_most_two_pictures_decode_at_once_the_selected_row_first_and_none_twice() {
        use std::collections::HashSet;
        let keys = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let none = HashSet::new();
        // Selected clip:5, then the rows in view.
        let wanted = keys(&["clip:5", "clip:4", "clip:3", "clip:2"]);
        assert_eq!(
            pictures_to_start(&wanted, &none, 2),
            keys(&["clip:5", "clip:4"])
        );
        // One running (the old selection): the new selected row takes the free slot.
        let running: HashSet<String> = keys(&["clip:9"]).into_iter().collect();
        assert_eq!(pictures_to_start(&wanted, &running, 2), keys(&["clip:5"]));
        // The selected row is already running: the other slot goes to the next.
        let running: HashSet<String> = keys(&["clip:5"]).into_iter().collect();
        assert_eq!(pictures_to_start(&wanted, &running, 2), keys(&["clip:4"]));
        // Full: nothing starts.
        let running: HashSet<String> = keys(&["clip:5", "clip:9"]).into_iter().collect();
        assert!(pictures_to_start(&wanted, &running, 2).is_empty());
    }

    #[test]
    fn thumbnails_are_wanted_for_files_in_view_the_selected_one_first() {
        let file = |key: &str| Item {
            key: key.to_string(),
            ..row(Kind::File)
        };
        let results = [
            file("/a"),
            file("/b"),
            row(Kind::Web),
            file("/c"),
            file("/d"),
        ];
        let known = |k: &str| k == "/a";
        let keyed = |v: &[(&str, Want)]| -> Vec<(String, Want)> {
            v.iter().map(|(k, w)| (k.to_string(), *w)).collect()
        };
        let pane = Want::Pane(ThumbSize::XLarge, 1.0);
        // The scale is not known yet, or the large picture is there: small ones only.
        assert_eq!(
            wanted_thumbnails(&results, 1, &[0, 1, 2, 3], |_| None, known),
            keyed(&[("/b", Want::Row), ("/c", Want::Row)])
        );
        // Large for the selected row alone.
        assert_eq!(
            wanted_thumbnails(&results, 1, &[0, 1, 2, 3], |_| Some(pane), known),
            keyed(&[("/b", pane), ("/c", Want::Row)])
        );
        // Also when its small one is known already.
        assert_eq!(
            wanted_thumbnails(&results, 0, &[0, 1], |_| Some(pane), known),
            keyed(&[("/a", pane), ("/b", Want::Row)])
        );
    }

    #[test]
    fn the_panes_picture_is_made_of_a_thumbnail_with_enough_pixels() {
        // 355 logical pixels wide.
        assert_eq!(large_size(1.0), ThumbSize::XLarge);
        assert_eq!(large_size(1.25), ThumbSize::XLarge);
        assert_eq!(large_size(1.5), ThumbSize::XxLarge);
        assert_eq!(large_size(2.0), ThumbSize::XxLarge);
    }

    #[test]
    fn the_wheel_moves_down_for_down_and_leaves_scrolling_widgets_alone() {
        let wheel = |delta, status| {
            let event = Event::Mouse(mouse::Event::WheelScrolled { delta });
            match input_message(event, status, window::Id::unique()) {
                Some(Message::Wheel(rows)) => Some(rows),
                _ => None,
            }
        };
        let ignored = event::Status::Ignored;
        let notch_down = mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 };
        assert_eq!(wheel(notch_down, ignored), Some(1.0));
        // A row is 46 px.
        let up_half_a_row = mouse::ScrollDelta::Pixels { x: 0.0, y: 23.0 };
        assert_eq!(wheel(up_half_a_row, ignored), Some(-0.5));
        assert_eq!(wheel(notch_down, event::Status::Captured), None);
    }

    #[test]
    fn ctrl_o_opens_and_with_shift_it_lists_the_apps() {
        let o = |c: &str, m| press(Key::Character(c.into()), m);
        assert!(matches!(o("o", Modifiers::CTRL), Some(Message::Open)));
        assert!(matches!(
            o("O", Modifiers::CTRL | Modifiers::SHIFT),
            Some(Message::OpenWith)
        ));
        assert!(o("o", Modifiers::empty()).is_none());
    }

    fn file_row() -> Item {
        let mut item = row(Kind::File);
        item.key = "/home/p/report.pdf".to_string();
        item
    }

    #[test]
    fn a_preview_needs_a_shown_launcher_the_previewer_and_a_file_row() {
        let file = file_row();
        assert_eq!(
            preview_target(true, true, Some(&file)),
            Some("/home/p/report.pdf")
        );
        assert_eq!(preview_target(false, true, Some(&file)), None);
        assert_eq!(preview_target(true, false, Some(&file)), None);
        assert_eq!(preview_target(true, true, Some(&row(Kind::App))), None);
        assert_eq!(preview_target(true, true, None), None);
    }

    #[tokio::test]
    async fn a_reply_reaches_the_client_once() {
        let (reply, answer) = PreviewReply::new();
        reply.send(true);
        reply.send(false);
        assert_eq!(answer.await, Ok(true));
        let (dropped, answer) = PreviewReply::new();
        drop(dropped);
        assert!(answer.await.is_err());
    }

    #[test]
    fn a_request_is_dropped_once_the_client_gives_up() {
        let (reply, answer) = PreviewReply::new();
        assert!(reply.awaited());
        drop(answer);
        assert!(!reply.awaited());
    }

    /// With web search off there may be nothing but rows that wait.
    #[test]
    fn a_row_that_waits_is_never_chosen_until_the_user_moves() {
        let item = |key: &str, provider, kind| Item {
            provider,
            key: key.into(),
            ..row(kind)
        };
        let stop = item("stop?:kill:a", ProviderId::Programs, Kind::ForceQuit);
        let next = item("stop?:kill:b", ProviderId::Programs, Kind::ForceQuit);
        let past = item("ran?:make", ProviderId::Commands, Kind::Command);
        let web = item("web:kill", ProviderId::Web, Kind::Web);
        // Under "quit" and "kill", nothing is chosen rather than the web search.
        assert_eq!(default_selection(&[stop.clone(), web.clone()]), 0);
        let app = item("app:killer", ProviderId::Apps, Kind::App);
        assert_eq!(default_selection(&[stop.clone(), app, web.clone()]), 1);
        assert_eq!(default_selection(&[past.clone(), web.clone()]), 1);
        for waiting in [stop.clone(), past] {
            assert_eq!(default_selection(std::slice::from_ref(&waiting)), 0);
            assert_eq!(chosen(std::slice::from_ref(&waiting), 0, false), None);
            assert_eq!(chosen(&[waiting], 0, true), Some(0));
        }
        let rows = [stop, next];
        assert_eq!(chosen(&rows, 0, false), None);
        // The first Down chooses the first row; after that rows are stepped through.
        assert_eq!(step(&rows, 0, false, 1), 0);
        assert_eq!(step(&rows, 0, true, 1), 1);
        assert_eq!(step(&rows, 1, true, -1), 0);
        // A row chosen for the user is stepped past as always.
        assert_eq!(step(&[web.clone(), web], 0, false, 1), 1);
    }

    #[test]
    fn shift_enter_is_its_own_key() {
        use cosmic::iced::keyboard::Modifiers;
        let press = |modifiers| {
            key_message(
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key: Key::Named(Named::Enter),
                    modified_key: Key::Named(Named::Enter),
                    physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Enter),
                    location: keyboard::Location::Standard,
                    modifiers,
                    text: None,
                    repeat: false,
                }),
                event::Status::Ignored,
                window::Id::unique(),
            )
        };
        assert!(matches!(press(Modifiers::SHIFT), Some(Message::RunQuiet)));
        assert!(matches!(press(Modifiers::empty()), Some(Message::Activate)));
    }
}
