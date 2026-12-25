//! The settings window: `cosmic-ext-sextant settings`, its own process. It
//! writes through cosmic-config; the resident service watches the same store
//! and applies each change as it is saved.

use std::io::Write;
use std::time::Duration;

use cosmic::app::context_drawer::{self, ContextDrawer};
use cosmic::app::{Core, Task};
use cosmic::cosmic_config;
use cosmic::iced::{Length, Size, Subscription};
use cosmic::widget::{self, about::About, settings};
use cosmic::{Application, ApplicationExt, Element, executor};

use crate::ai::api::Kind;
use crate::ai::keyring::{self, Key, Keyring, SecretService, Stored};
use crate::ai::{Backend, Found, ollama};
use crate::config::{AiTool, Config, TOGGLEABLE};
use crate::ipc::{self, Command, log};
use crate::providers::ProviderId;
use crate::superkey;

const TITLE: &str = "Sextant Settings";
const NAME: &str = "Sextant";
/// The app's id: the desktop file, the icon and the metainfo component.
const ICON: &str = "io.github.prestonbrown.cosmic-ext-sextant";
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
/// How long Check waits for `<tool> --version`.
const CHECK_TIMEOUT: Duration = Duration::from_secs(5);
/// How long Check waits for a written command to answer its test question.
const CUSTOM_CHECK_WAIT: Duration = Duration::from_secs(30);
/// How long Settings waits for the keyring.
const KEYRING_WAIT: Duration = Duration::from_secs(15);
/// Width of every text field, so their edges line up.
const FIELD_WIDTH: f32 = 320.0;
/// How long a toast with Undo stays. A cleared history is held a while longer by the service.
const TOAST_FOR: Duration = Duration::from_secs(5);
/// Offered clipboard retentions, in days; 0 is forever.
const KEEP_DAYS: [u32; 5] = [1, 7, 30, 90, 0];

#[derive(Debug, Clone)]
pub enum Message {
    /// The saved settings changed, here or elsewhere.
    Saved(Config),
    Tool(usize),
    Model(String),
    /// A choice in the list of Ollama's models.
    OllamaModel(usize),
    CustomName(String),
    CustomCommand(String),
    ApiKind(usize),
    ApiAddress(String),
    ApiModel(String),
    /// Opens the box for a new key.
    AddKey,
    /// The API key box changed.
    KeyText(String),
    KeyShown,
    SaveKey,
    RemoveKey,
    /// What the keyring holds for a host.
    KeyStored(String, Stored),
    /// The key taken out of the keyring for a host, to be put back by Undo.
    KeyRemoved(String, Result<Option<Key>, String>),
    UndoRemoveKey(widget::ToastId),
    LookForKey,
    /// What can answer questions, once the slow lookups finish.
    Found(Found),
    Check,
    Checked(String),
    Recording(bool),
    Keep(usize),
    ClearHistory,
    UndoClear(widget::ToastId),
    CloseToast(widget::ToastId),
    Provider(ProviderId, bool),
    SuperKey(bool),
    ToggleAbout,
    OpenUrl(String),
    /// The link was handed to the browser.
    Opened,
}

pub struct Settings {
    core: Core,
    config: Config,
    handle: Option<cosmic_config::Config>,
    found: Found,
    tools: Vec<(AiTool, String)>,
    tool_labels: Vec<String>,
    keep_labels: Vec<String>,
    /// What Check said, or why clearing the history did not work.
    check: Option<String>,
    cleared: Option<String>,
    /// The API key being typed. Never saved anywhere but the keyring.
    key_text: String,
    key_shown: bool,
    /// The box for a new key is open.
    adding_key: bool,
    /// The host the keyring was last asked about.
    asked_host: Option<String>,
    /// What the keyring holds for a host.
    key_stored: Option<(String, Stored)>,
    /// The key just removed, and its host, while Undo can put it back.
    removed_key: Option<(String, Key)>,
    toasts: widget::Toasts<Message>,
    super_state: superkey::State,
    super_error: Option<String>,
    about: About,
}

fn about() -> About {
    About::default()
        .name(NAME)
        .icon(widget::icon::from_name(ICON))
        .version(env!("CARGO_PKG_VERSION"))
        .author("Preston Brown")
        .comments("Keyboard launcher for the COSMIC™ desktop")
        .license("GPL-3.0-or-later")
        .license_url("https://spdx.org/licenses/GPL-3.0-or-later")
        .links([
            ("Source code", REPOSITORY.to_owned()),
            ("Support", format!("{REPOSITORY}/issues")),
        ])
}

/// The grayed text in the empty Model box: worded so it cannot be mistaken for a saved value.
fn model_hint(default: Option<&str>) -> String {
    match default {
        Some(model) => format!("Default: {model}"),
        None => "Optional".to_string(),
    }
}

/// Opens the settings window, with the About drawer showing when `open_about`.
pub fn run(open_about: bool) -> Result<(), Box<dyn std::error::Error>> {
    let settings = cosmic::app::Settings::default().size(Size::new(560.0, 760.0));
    cosmic::app::run::<Settings>(settings, open_about)?;
    Ok(())
}

/// The AI tool choices: Automatic, each installed tool, Ollama when it has
/// models, a written command, Off, and the saved tool when it is not available
/// (so the dropdown never shows a wrong value).
pub fn tool_options(found: &Found, current: &AiTool) -> Vec<(AiTool, String)> {
    let mut v = vec![(AiTool::Auto, "Automatic (first installed)".to_string())];
    for &t in &found.tools {
        v.push((AiTool::of(t), t.label.to_string()));
    }
    if !found.models.is_empty() {
        v.push((AiTool::Ollama, "Ollama (on this computer)".to_string()));
    }
    v.push((AiTool::Api, "Your own API key".to_string()));
    v.push((AiTool::Custom, "Another command".to_string()));
    v.push((AiTool::Off, "Off".to_string()));
    if !v
        .iter()
        .any(|(t, _)| t.normalized() == current.normalized())
    {
        let name = match current.tool_id().and_then(crate::ai::Tool::by_id) {
            Some(t) => format!("{} (not installed)", t.label),
            None if *current == AiTool::Ollama => "Ollama (not running)".to_string(),
            None => "Unknown tool".to_string(),
        };
        v.push((current.clone(), name));
    }
    v
}

/// The Ollama models' names for the dropdown.
fn model_labels(found: &Found) -> Vec<String> {
    found
        .models
        .iter()
        .map(|m| ollama::short_name(m).to_string())
        .collect()
}

/// The retention choices in days, with the saved value added when it is not one of them.
pub fn keep_options(current: u32) -> Vec<u32> {
    let mut v = KEEP_DAYS.to_vec();
    if !v.contains(&current) {
        v.insert(v.len() - 1, current);
        let n = v.len() - 1;
        v[..n].sort_unstable();
    }
    v
}

fn keep_label(days: u32) -> String {
    match days {
        0 => "Forever".to_string(),
        1 => "1 day".to_string(),
        n => format!("{n} days"),
    }
}

/// Runs `program --version` and says what came back, within [`CHECK_TIMEOUT`].
pub async fn check_version(program: &str) -> String {
    let child = tokio::process::Command::new(program)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(CHECK_TIMEOUT, child).await {
        Err(_) => format!(
            "{program} did not answer within {} s",
            CHECK_TIMEOUT.as_secs()
        ),
        Ok(Err(e)) => format!("Could not run {program}: {e}"),
        Ok(Ok(out)) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            let line = text.lines().next().unwrap_or("").trim();
            format!(
                "{program}: {}",
                if line.is_empty() { "works" } else { line }
            )
        }
        Ok(Ok(out)) => format!("{program} exited with {}", out.status),
    }
}

/// What Check says for the current choice, in plain words.
pub async fn check(config: Config, found: Found) -> String {
    let Some(backend) = config.backend(&found) else {
        return match config.ai_tool {
            AiTool::Custom => match crate::ai::custom::Template::parse(&config.ai_custom_command) {
                Err(e) => e,
                Ok(_) => "No AI tool is selected or installed.".to_string(),
            },
            AiTool::Ollama => "Ollama is not running on this computer, or has no models.".into(),
            AiTool::Api => "Set the API address and the model first.".into(),
            _ => "No AI tool is selected or installed.".to_string(),
        };
    };
    match backend {
        Backend::Tool { tool, .. } => check_version(tool.program).await,
        Backend::Ollama { model } => {
            let n = tokio::task::spawn_blocking(|| ollama::models(ollama::BASE).len())
                .await
                .unwrap_or(0);
            match n {
                0 => "Ollama is not running on this computer, or has no models.".into(),
                n => format!(
                    "Ollama is running with {n} model{}; using {}",
                    if n == 1 { "" } else { "s" },
                    ollama::short_name(&model)
                ),
            }
        }
        other @ (Backend::Custom { .. } | Backend::Api(_)) => {
            crate::ai::try_answer(other, CUSTOM_CHECK_WAIT).await
        }
    }
}

/// Tells the running service to empty the clipboard history (pinned stay), or to keep it.
fn send(command: Command) -> std::io::Result<()> {
    let mut s = std::os::unix::net::UnixStream::connect(ipc::socket_path())?;
    s.write_all(command.to_line().as_bytes())
}

impl Settings {
    fn save<T>(
        &mut self,
        set: impl FnOnce(&mut Config, &cosmic_config::Config) -> Result<T, cosmic_config::Error>,
    ) {
        let Some(handle) = &self.handle else {
            log("settings: the settings store is not available");
            return;
        };
        if let Err(e) = set(&mut self.config, handle) {
            log(&format!("settings: cannot save: {e}"));
        }
    }

    /// What answers questions now: the chosen one, or the one Automatic picks.
    fn backend(&self) -> Option<Backend> {
        self.config.backend(&self.found)
    }

    /// The rows for a web API: kind, address, model and key.
    fn api_rows<'a>(
        &'a self,
        mut ai: settings::Section<'a, Message>,
    ) -> settings::Section<'a, Message> {
        let spec = self.config.api_spec();
        let kind_at = Kind::ALL.iter().position(|k| *k == spec.kind);
        let kinds: Vec<String> = Kind::ALL.iter().map(|k| k.label().to_string()).collect();
        ai = ai
            .add(settings::item(
                "API",
                widget::dropdown(kinds, kind_at, Message::ApiKind),
            ))
            .add(settings::item(
                "Address",
                widget::text_input(spec.kind.address_hint(), &self.config.ai_api_address)
                    .on_input(Message::ApiAddress)
                    .on_submit(|_| Message::LookForKey)
                    .width(FIELD_WIDTH),
            ))
            .add(settings::item(
                "Model",
                widget::text_input("Model name", &self.config.ai_api_model)
                    .on_input(Message::ApiModel)
                    .width(FIELD_WIDTH),
            ));
        ai.add(self.key_row())
    }

    /// One row for the key: none or saved, with the button that changes that.
    fn key_row(&self) -> Element<'_, Message> {
        let host = self.key_host();
        let stored = self
            .key_stored
            .as_ref()
            .filter(|(of, _)| host.as_deref() == Some(of.as_str()))
            .map(|(_, s)| s);
        let item = settings::item::builder("API key");
        if self.adding_key {
            let field = widget::secure_input(
                "Paste the key",
                self.key_text.as_str(),
                Some(Message::KeyShown),
                !self.key_shown,
            )
            .id(key_field())
            .on_input(Message::KeyText)
            .on_submit(|_| Message::SaveKey)
            .width(FIELD_WIDTH);
            let save = widget::button::suggested("Save")
                .on_press_maybe(Key::new(&self.key_text).map(|_| Message::SaveKey));
            return item
                .control(
                    widget::row::with_capacity(2)
                        .spacing(8)
                        .align_y(cosmic::iced::Alignment::Center)
                        .push(field)
                        .push(save),
                )
                .into();
        }
        let add = |label| widget::button::standard(label).on_press(Message::AddKey);
        let (item, says, button) = match stored {
            Some(Stored::Saved) => (
                item,
                "Saved",
                widget::button::standard("Remove").on_press(Message::RemoveKey),
            ),
            Some(Stored::Empty) => (item, "None", add("Add…")),
            Some(Stored::Failed(why)) => (item.description(why.as_str()), "", add("Add…")),
            // Not asked yet, or no usable address to ask about.
            None => (item, "None", widget::button::standard("Add…")),
        };
        item.control(
            widget::row::with_capacity(2)
                .spacing(12)
                .align_y(cosmic::iced::Alignment::Center)
                .push(widget::text::body(says))
                .push(button),
        )
        .into()
    }

    /// The address the key box belongs to, when the address is usable.
    fn key_host(&self) -> Option<String> {
        self.config.api_spec().host()
    }

    /// Runs a keyring call off the UI thread and makes a message of its answer for `host`.
    fn keyring_task<T: Send + 'static>(
        &self,
        host: String,
        run: impl FnOnce(&dyn Keyring, &str) -> T + Send + 'static,
        late: impl FnOnce(String) -> T + Send + 'static,
        answer: impl FnOnce(String, T) -> Message + Send + 'static,
    ) -> Task<Message> {
        cosmic::task::future(async move {
            let asked = host.clone();
            let call = tokio::task::spawn_blocking(move || run(&SecretService::session(), &asked));
            // A keyring waiting on a person must not leave the row waiting forever.
            let done = match tokio::time::timeout(KEYRING_WAIT, call).await {
                Ok(Ok(done)) => done,
                _ => late("The keyring did not answer in time.".to_string()),
            };
            answer(host, done)
        })
    }

    fn look_for_key(&self) -> Task<Message> {
        let Some(host) = self.key_host() else {
            return Task::none();
        };
        self.keyring_task(host, keyring::look, Stored::Failed, Message::KeyStored)
    }

    fn save_key(&self, host: String, key: Key) -> Task<Message> {
        self.keyring_task(
            host,
            move |k, h| keyring::save(k, h, &key),
            Stored::Failed,
            Message::KeyStored,
        )
    }

    /// Asks about the key when the address has come to name another host.
    fn look_for_new_host(&mut self) -> Task<Message> {
        let host = self.key_host();
        if self.config.ai_tool != AiTool::Api || host == self.asked_host {
            return Task::none();
        }
        self.asked_host = host;
        self.look_for_key()
    }

    /// A toast with Undo, which `undo` makes the message of.
    fn say_undoable(&mut self, text: &str, undo: fn(widget::ToastId) -> Message) -> Task<Message> {
        let toast = widget::Toast::new(text)
            .action("Undo".to_string(), undo)
            .duration(TOAST_FOR);
        self.toasts.push(toast).map(cosmic::Action::App)
    }

    fn refresh_labels(&mut self) {
        self.tools = tool_options(&self.found, &self.config.ai_tool);
        self.tool_labels = self.tools.iter().map(|(_, l)| l.clone()).collect();
        self.keep_labels = keep_options(self.config.clipboard_keep_days)
            .into_iter()
            .map(keep_label)
            .collect();
    }
}

impl Application for Settings {
    type Executor = executor::Default;
    type Flags = bool;
    type Message = Message;
    const APP_ID: &'static str = "io.github.prestonbrown.cosmic-ext-sextant.settings";

    fn core(&self) -> &Core {
        &self.core
    }
    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(mut core: Core, open_about: bool) -> (Self, Task<Message>) {
        core.set_header_title(TITLE.to_string());
        let mut app = Settings {
            core,
            config: Config::load(),
            handle: crate::config::handle(),
            found: Found::quick(),
            tools: Vec::new(),
            tool_labels: Vec::new(),
            keep_labels: Vec::new(),
            check: None,
            cleared: None,
            key_text: String::new(),
            key_shown: false,
            adding_key: false,
            asked_host: None,
            key_stored: None,
            removed_key: None,
            toasts: widget::Toasts::new(Message::CloseToast),
            super_state: superkey::state(&superkey::config_home()),
            super_error: None,
            about: about(),
        };
        app.core.set_show_context(open_about);
        app.refresh_labels();
        let title = match app.core.main_window_id() {
            Some(id) => app.set_window_title(TITLE.to_string(), id),
            None => Task::none(),
        };
        let probe = cosmic::task::future(async { Message::Found(Found::probe().await) });
        let key = app.look_for_new_host();
        (app, Task::batch([title, probe, key]))
    }

    fn context_drawer(&self) -> Option<ContextDrawer<'_, Message>> {
        self.core.window.show_context.then(|| {
            context_drawer::about(
                &self.about,
                |url| Message::OpenUrl(url.to_owned()),
                Message::ToggleAbout,
            )
        })
    }

    fn on_escape(&mut self) -> Task<Message> {
        // The top thing only: the drawer, else the open key box.
        if self.core.window.show_context {
            self.core.set_show_context(false);
        } else {
            self.close_key_box();
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        self.core()
            .watch_config::<Config>(crate::config::ID)
            .map(|u| Message::Saved(u.config))
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Saved(config) => {
                self.config = config;
                self.refresh_labels();
                return self.look_for_new_host();
            }
            Message::Tool(i) => {
                if let Some((tool, _)) = self.tools.get(i).cloned() {
                    self.check = None;
                    // A model saved before models were kept per tool goes with
                    // the tool it was chosen with.
                    let models = self.config.models_migrated(&self.found);
                    self.save(|c, h| c.set_ai_models(h, models));
                    self.save(|c, h| c.set_ai_model(h, String::new()));
                    self.close_key_box();
                    // An "Ask AI" switched off among the results is on again with a tool.
                    let mut on = self.config.clone();
                    on.set_provider(ProviderId::Ai, true);
                    let off = on.providers_off;
                    self.save(|c, h| c.set_providers_off(h, off));
                    self.save(|c, h| c.set_ai_tool(h, tool));
                    self.refresh_labels();
                    return self.look_for_new_host();
                }
            }
            Message::Model(m) => {
                if let Some(key) = self.config.model_key(&self.found) {
                    let models = self.config.models_with(&self.found, &key, &m);
                    self.save(|c, h| c.set_ai_models(h, models));
                    self.save(|c, h| c.set_ai_model(h, String::new()));
                }
            }
            Message::OllamaModel(i) => {
                if let Some(m) = self.found.models.get(i).cloned() {
                    self.save(|c, h| c.set_ai_ollama_model(h, m));
                }
            }
            Message::ApiKind(i) => {
                if let Some(kind) = Kind::ALL.get(i) {
                    self.check = None;
                    self.save(|c, h| c.set_ai_api_kind(h, kind.id().to_string()));
                    return self.look_for_new_host();
                }
            }
            Message::ApiAddress(a) => {
                self.check = None;
                self.close_key_box();
                self.save(|c, h| c.set_ai_api_address(h, a));
                return self.look_for_new_host();
            }
            Message::ApiModel(m) => {
                self.check = None;
                self.save(|c, h| c.set_ai_api_model(h, m));
            }
            Message::AddKey => {
                self.adding_key = true;
                return widget::text_input::focus(key_field());
            }
            Message::KeyText(t) => self.key_text = t,
            Message::KeyShown => self.key_shown = !self.key_shown,
            Message::SaveKey => {
                let (Some(host), Some(key)) = (self.key_host(), Key::new(&self.key_text)) else {
                    return Task::none();
                };
                self.close_key_box();
                return self.save_key(host, key);
            }
            Message::RemoveKey => {
                let Some(host) = self.key_host() else {
                    return Task::none();
                };
                return self.keyring_task(host, keyring::take_out, Err, Message::KeyRemoved);
            }
            Message::KeyStored(host, stored) => self.key_stored = Some((host, stored)),
            Message::KeyRemoved(host, Ok(key)) => {
                self.key_stored = Some((host.clone(), Stored::Empty));
                if let Some(key) = key {
                    self.removed_key = Some((host, key));
                    return self.say_undoable("API key removed", Message::UndoRemoveKey);
                }
            }
            Message::KeyRemoved(host, Err(why)) => {
                self.key_stored = Some((host, Stored::Failed(why)));
            }
            Message::UndoRemoveKey(id) => {
                self.toasts.remove(id);
                if let Some((host, key)) = self.removed_key.take() {
                    return self.save_key(host, key);
                }
            }
            Message::CloseToast(id) => self.toasts.remove(id),
            Message::LookForKey => return self.look_for_key(),
            Message::CustomName(n) => self.save(|c, h| c.set_ai_custom_name(h, n)),
            Message::CustomCommand(t) => {
                self.check = None;
                self.save(|c, h| c.set_ai_custom_command(h, t));
            }
            Message::Found(found) => {
                self.found = found;
                self.refresh_labels();
            }
            Message::Check => {
                self.check = Some("Checking…".into());
                let (config, found) = (self.config.clone(), self.found.clone());
                return cosmic::task::future(async move {
                    Message::Checked(check(config, found).await)
                });
            }
            Message::Checked(line) => self.check = Some(line),
            // One switch: copies are recorded and listed, or neither.
            Message::Recording(on) => {
                let mut listed = self.config.clone();
                listed.set_provider(ProviderId::Clipboard, on);
                let off = listed.providers_off;
                self.save(|c, h| c.set_providers_off(h, off));
                self.save(|c, h| c.set_clipboard_enabled(h, on));
            }
            Message::Keep(i) => {
                if let Some(&days) = keep_options(self.config.clipboard_keep_days).get(i) {
                    self.save(|c, h| c.set_clipboard_keep_days(h, days));
                    self.refresh_labels();
                }
            }
            Message::ClearHistory => match send(Command::ClearClipboard) {
                Ok(()) => {
                    self.cleared = None;
                    return self.say_undoable("History cleared", Message::UndoClear);
                }
                Err(e) => self.cleared = Some(format!("Sextant is not running: {e}")),
            },
            Message::UndoClear(id) => {
                self.toasts.remove(id);
                if let Err(e) = send(Command::UndoClear) {
                    self.cleared = Some(format!("Sextant is not running: {e}"));
                }
            }
            Message::Provider(id, on) => {
                let mut off = self.config.clone();
                off.set_provider(id, on);
                let list = off.providers_off;
                self.save(|c, h| c.set_providers_off(h, list));
            }
            Message::SuperKey(take) => {
                let (config, state) = (superkey::config_home(), superkey::state_home());
                let done = if take {
                    superkey::take(&config, &state)
                } else {
                    superkey::give_back(&config, &state)
                };
                if done.is_ok() {
                    superkey::settled(&state);
                }
                self.super_error = done.err();
                self.super_state = superkey::state(&config);
            }
            Message::ToggleAbout => {
                let show = !self.core.window.show_context;
                self.core.set_show_context(show);
            }
            Message::OpenUrl(url) => {
                return cosmic::task::future(async move {
                    let mut cmd = std::process::Command::new("xdg-open");
                    cmd.arg(&url);
                    if cosmic::process::spawn(cmd).await.is_none() {
                        log("settings: could not start xdg-open");
                    }
                    Message::Opened
                });
            }
            Message::Opened => {}
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let shown = if self.config.provider_enabled(ProviderId::Ai) {
            self.config.ai_tool.clone()
        } else {
            AiTool::Off
        };
        let tool_at = self
            .tools
            .iter()
            .position(|(t, _)| t.normalized() == shown.normalized());
        let default_model = model_hint(match self.backend() {
            Some(Backend::Tool { tool, .. }) => tool.default_model,
            _ => None,
        });
        let mut ai = settings::section().title("AI").add(settings::item(
            "Tool",
            widget::dropdown(self.tool_labels.clone(), tool_at, Message::Tool),
        ));
        if self.config.ai_tool == AiTool::Ollama {
            let at = self
                .found
                .models
                .iter()
                .position(|m| *m == self.config.ai_ollama_model)
                .or(Some(0).filter(|_| !self.found.models.is_empty()));
            ai = ai.add(
                settings::item::builder("Model")
                    .description("Models on this computer only.")
                    .control(widget::dropdown(
                        model_labels(&self.found),
                        at,
                        Message::OllamaModel,
                    )),
            );
        } else if self.config.ai_tool == AiTool::Api {
            ai = self.api_rows(ai);
        } else {
            if self.config.ai_tool == AiTool::Custom {
                ai = ai
                    .add(settings::item(
                        "Name",
                        widget::text_input("Shown as “Ask NAME”", &self.config.ai_custom_name)
                            .on_input(Message::CustomName)
                            .width(FIELD_WIDTH),
                    ))
                    .add(
                        settings::item::builder("Command")
                            .description("Example: llm -m {model} {prompt}")
                            .control(
                                widget::text_input(
                                    "program --flag {prompt}",
                                    &self.config.ai_custom_command,
                                )
                                .on_input(Message::CustomCommand)
                                .width(FIELD_WIDTH),
                            ),
                    );
            }
            if self.config.model_key(&self.found).is_some() {
                ai = ai.add(settings::item(
                    "Model",
                    widget::text_input(default_model, self.config.model_text(&self.found))
                        .on_input(Message::Model)
                        .width(FIELD_WIDTH),
                ));
            }
        }
        // What Check said takes the title's place, so nothing below moves.
        let says = self.check.as_deref().unwrap_or("Check the tool runs");
        ai = ai.add(
            settings::item::builder(says)
                .control(widget::button::standard("Check").on_press(Message::Check)),
        );

        let keep_at = keep_options(self.config.clipboard_keep_days)
            .iter()
            .position(|&d| d == self.config.clipboard_keep_days);
        let mut clipboard = settings::section()
            .title("Clipboard")
            .add(settings::item::builder("Clipboard history").toggler(
                self.config.clipboard_enabled
                    && self.config.provider_enabled(ProviderId::Clipboard),
                Message::Recording,
            ))
            .add(settings::item(
                "Keep for",
                widget::dropdown(self.keep_labels.clone(), keep_at, Message::Keep),
            ))
            .add(
                settings::item::builder("Clear history")
                    .description("Copies and commands run with >.")
                    .control(widget::button::standard("Clear").on_press(Message::ClearHistory)),
            );
        if let Some(line) = &self.cleared {
            clipboard = clipboard.add(widget::text::caption(line.clone()));
        }

        let mut results = settings::section().title("Results");
        // The clipboard and Ask AI have their switches above.
        for &(id, label) in TOGGLEABLE
            .iter()
            .filter(|(id, _)| !matches!(id, ProviderId::Clipboard | ProviderId::Ai))
        {
            results = results.add(
                settings::item::builder(label)
                    .toggler(self.config.provider_enabled(id), move |on| {
                        Message::Provider(id, on)
                    }),
            );
        }

        let ours = self.super_state == superkey::State::Ours;
        let unreadable = self.super_state == superkey::State::Unreadable;
        let mut key = settings::section().title("Super key").add(
            settings::item::builder("Super opens Sextant")
                .description(if unreadable {
                    "COSMIC's shortcuts file has a format Sextant won't edit."
                } else {
                    "Off: Super opens COSMIC Launcher."
                })
                .toggler_maybe(ours, (!unreadable).then_some(Message::SuperKey)),
        );
        if let Some(e) = &self.super_error {
            key = key.add(widget::text::caption(format!("Not changed: {e}")));
        }

        let page = settings::view_column(vec![
            ai.into(),
            clipboard.into(),
            results.into(),
            key.into(),
            about_entry(),
        ]);
        let page = widget::container(widget::scrollable(
            widget::container(page).padding([0, 16, 16, 16]),
        ))
        .width(Length::Fill)
        .height(Length::Fill);
        widget::toaster(&self.toasts, page)
    }
}

impl Settings {
    fn close_key_box(&mut self) {
        self.adding_key = false;
        self.key_shown = false;
        self.key_text.clear();
    }
}

fn key_field() -> widget::Id {
    widget::Id::new("api-key")
}

/// The last row of the page: opens and closes the About drawer.
fn about_entry<'a>() -> Element<'a, Message> {
    settings::section()
        .add(
            widget::list::button(widget::text::body(format!("About {NAME}…")))
                .on_press(Message::ToggleAbout),
        )
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_empty_model_box_says_default_and_names_it() {
        assert_eq!(model_hint(Some("haiku")), "Default: haiku");
        assert_eq!(model_hint(None), "Optional");
    }

    fn found(ids: &[&str], models: &[&str]) -> Found {
        Found {
            tools: ids
                .iter()
                .map(|id| crate::ai::Tool::by_id(id).unwrap())
                .collect(),
            models: models.iter().map(|m| m.to_string()).collect(),
        }
    }

    fn labels(v: &[(AiTool, String)]) -> Vec<&str> {
        v.iter().map(|(_, l)| l.as_str()).collect()
    }

    #[test]
    fn tool_choices_list_installed_tools_between_automatic_and_off() {
        let v = tool_options(&found(&["claude", "gemini", "qwen"], &[]), &AiTool::Auto);
        assert_eq!(
            labels(&v),
            [
                "Automatic (first installed)",
                "Claude",
                "Gemini",
                "Qwen Code",
                "Your own API key",
                "Another command",
                "Off"
            ]
        );
    }

    #[test]
    fn ollama_is_offered_only_when_it_has_models() {
        let none = tool_options(&found(&["claude"], &[]), &AiTool::Auto);
        assert!(!labels(&none).contains(&"Ollama (on this computer)"));
        let some = tool_options(&found(&["claude"], &["llama3.2:latest"]), &AiTool::Auto);
        assert!(labels(&some).contains(&"Ollama (on this computer)"));
        assert_eq!(
            model_labels(&found(&[], &["llama3.2:latest", "qwen2.5:7b"])),
            ["llama3.2", "qwen2.5:7b"]
        );
    }

    #[test]
    fn a_saved_tool_that_is_not_installed_is_still_shown() {
        let v = tool_options(&found(&["claude"], &[]), &AiTool::Codex);
        assert_eq!(
            v.last().unwrap(),
            &(AiTool::Codex, "Codex (not installed)".to_string())
        );
        let v = tool_options(&found(&[], &[]), &AiTool::Tool("grok".into()));
        assert_eq!(v.last().unwrap().1, "Grok (not installed)");
        let v = tool_options(&found(&[], &[]), &AiTool::Ollama);
        assert_eq!(v.last().unwrap().1, "Ollama (not running)");
    }

    #[test]
    fn an_old_saved_name_matches_its_new_dropdown_row() {
        // Saved as "Gemini" by an earlier version; the list names it Tool("gemini").
        let v = tool_options(&found(&["gemini"], &[]), &AiTool::Gemini);
        assert_eq!(
            labels(&v).iter().filter(|l| l.contains("Gemini")).count(),
            1
        );
    }

    #[test]
    fn a_saved_retention_outside_the_offered_ones_is_added_before_forever() {
        assert_eq!(keep_options(30), [1, 7, 30, 90, 0]);
        assert_eq!(keep_options(14), [1, 7, 14, 30, 90, 0]);
        assert_eq!(keep_label(0), "Forever");
        assert_eq!(keep_label(1), "1 day");
    }

    fn block<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    fn script(tag: &str, body: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("sextant-check-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("tool");
        crate::test_util::write_script(&p, body);
        p
    }

    #[test]
    fn check_reports_the_version_line_a_failure_and_a_missing_tool() {
        let ok = script("ok", "echo '1.2.3 (Fake)'; echo second");
        assert!(block(check_version(ok.to_str().unwrap())).ends_with(": 1.2.3 (Fake)"));
        let bad = script("bad", "exit 3");
        assert!(block(check_version(bad.to_str().unwrap())).contains("exited with"));
        assert!(block(check_version("/nonexistent/sextant-tool")).starts_with("Could not run"));
    }

    #[test]
    fn the_api_choice_is_always_offered_and_check_without_settings_says_what_is_missing() {
        let f = found(&[], &[]);
        assert!(
            tool_options(&f, &AiTool::Auto)
                .iter()
                .any(|(t, l)| *t == AiTool::Api && l == "Your own API key")
        );
        let c = Config {
            ai_tool: AiTool::Api,
            ..Config::default()
        };
        assert_eq!(
            block(check(c, f)),
            "Set the API address and the model first."
        );
    }

    fn window() -> Settings {
        Settings {
            core: Core::default(),
            config: Config::default(),
            handle: None,
            found: found(&[], &[]),
            tools: Vec::new(),
            tool_labels: Vec::new(),
            keep_labels: Vec::new(),
            check: None,
            cleared: None,
            key_text: String::new(),
            key_shown: false,
            adding_key: false,
            asked_host: None,
            key_stored: None,
            removed_key: None,
            toasts: widget::Toasts::new(Message::CloseToast),
            super_state: superkey::State::Unreadable,
            super_error: None,
            about: about(),
        }
    }

    #[test]
    fn the_about_entry_opens_and_closes_the_drawer() {
        let mut w = window();
        assert!(!w.core.window.show_context);
        let _ = w.update(Message::ToggleAbout);
        assert!(w.core.window.show_context);
        let _ = w.update(Message::ToggleAbout);
        assert!(!w.core.window.show_context);
        let _ = w.update(Message::ToggleAbout);
        let _ = w.on_escape();
        assert!(!w.core.window.show_context);
    }

    #[test]
    fn about_shows_the_version_in_cargo_toml() {
        let manifest = include_str!("../Cargo.toml");
        let package = manifest.split("[package]").nth(1).unwrap();
        let version = package
            .lines()
            .find_map(|l| l.strip_prefix("version = "))
            .unwrap();
        let shown = format!("{:?}", about());
        assert!(
            shown.contains(&format!("version: Some({version})")),
            "{shown}"
        );
    }
}
