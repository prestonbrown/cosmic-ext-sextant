//! The settings window: `cosmic-ext-sextant settings`, its own process. It
//! writes through cosmic-config; the resident service watches the same store
//! and applies each change as it is saved.

use std::io::Write;
use std::time::Duration;

use cosmic::app::{Core, Task};
use cosmic::cosmic_config;
use cosmic::iced::{Length, Size, Subscription};
use cosmic::widget::{self, settings};
use cosmic::{Application, ApplicationExt, Element, executor};

use crate::ai::api::Kind;
use crate::ai::keyring::{Key, Keyring, SecretService};
use crate::ai::{Backend, Found, ollama};
use crate::config::{AiTool, Config, TOGGLEABLE};
use crate::ipc::{self, Command, log};
use crate::superkey;

const TITLE: &str = "Sextant Settings";
/// How long Check waits for `<tool> --version`.
const CHECK_TIMEOUT: Duration = Duration::from_secs(5);
/// How long Check waits for a written command to answer its test question.
const CUSTOM_CHECK_WAIT: Duration = Duration::from_secs(30);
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
    /// The API key box changed.
    KeyText(String),
    KeyShown,
    SaveKey,
    RemoveKey,
    /// What the keyring says about the key for an address.
    KeyLine(String, String),
    LookForKey,
    /// What can answer questions, once the slow lookups finish.
    Found(Found),
    Check,
    Checked(String),
    Recording(bool),
    Keep(usize),
    ClearHistory,
    Provider(crate::providers::ProviderId, bool),
    SuperKey(bool),
}

pub struct Settings {
    core: Core,
    config: Config,
    handle: Option<cosmic_config::Config>,
    found: Found,
    tools: Vec<(AiTool, String)>,
    tool_labels: Vec<String>,
    keep_labels: Vec<String>,
    /// The result line under Check, or under Clear history.
    check: Option<String>,
    cleared: Option<String>,
    /// The API key being typed. Never saved anywhere but the keyring.
    key_text: String,
    key_shown: bool,
    /// The keyring's answer for an address.
    key_line: Option<(String, String)>,
    super_state: superkey::State,
    super_error: Option<String>,
}

/// The grayed text in the empty Model box: worded so it cannot be mistaken for a saved value.
fn model_hint(default: Option<&str>) -> String {
    match default {
        Some(model) => format!("Default: {model}"),
        None => "Default: the tool's own".to_string(),
    }
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let settings = cosmic::app::Settings::default().size(Size::new(560.0, 760.0));
    cosmic::app::run::<Settings>(settings, ())?;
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

/// What the keyring holds for `host`, in one line.
pub fn key_status(keyring: &dyn Keyring, host: &str) -> String {
    match keyring.get(host) {
        Ok(Some(_)) => format!("A key is saved for {host}."),
        Ok(None) => format!("No key is saved for {host}."),
        Err(e) => e.message(),
    }
}

/// Saves the typed key for `host` and says what happened.
pub fn save_key(keyring: &dyn Keyring, host: Option<&str>, typed: &str) -> String {
    let Some(host) = host else {
        return "Set a valid API address first.".into();
    };
    let Some(key) = Key::new(typed) else {
        return "Paste the key first.".into();
    };
    match keyring.set(host, &key) {
        Ok(()) => format!("Key saved for {host}."),
        Err(e) => e.message(),
    }
}

/// Deletes the key for `host` and says what happened.
pub fn remove_key(keyring: &dyn Keyring, host: Option<&str>) -> String {
    let Some(host) = host else {
        return "Set a valid API address first.".into();
    };
    match keyring.remove(host) {
        Ok(()) => format!("Key removed for {host}."),
        Err(e) => e.message(),
    }
}

/// Asks the running service to empty the clipboard history (pinned stay).
pub fn send_clear() -> std::io::Result<()> {
    let mut s = std::os::unix::net::UnixStream::connect(ipc::socket_path())?;
    s.write_all(Command::ClearClipboard.to_line().as_bytes())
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

    /// The rows for a web API: kind, address, model, and the key box.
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
                    .width(Length::Fill),
            ))
            .add(settings::item(
                "Model",
                widget::text_input("Model name", &self.config.ai_api_model)
                    .on_input(Message::ApiModel)
                    .width(Length::Fill),
            ))
            .add(settings::item(
                "Key",
                widget::secure_input(
                    "Paste the key",
                    self.key_text.as_str(),
                    Some(Message::KeyShown),
                    !self.key_shown,
                )
                .on_input(Message::KeyText)
                .on_submit(|_| Message::SaveKey)
                .width(Length::Fill),
            ))
            .add(settings::item(
                "",
                widget::row::with_capacity(2)
                    .spacing(8)
                    .push(widget::button::standard("Save key").on_press(Message::SaveKey))
                    .push(widget::button::destructive("Remove key").on_press(Message::RemoveKey)),
            ));
        let host = self.key_host();
        if let Some((for_host, line)) = &self.key_line
            && host.as_deref() == Some(for_host.as_str())
            && !line.is_empty()
        {
            ai = ai.add(widget::text::caption(line.clone()));
        }
        ai.add(widget::text::caption(
            "The key is kept in your keyring, never in a settings file.\n\
             Each address has its own key.\n\
             Questions go to this address when you press Enter.",
        ))
    }

    /// The address the key box belongs to, when the address is usable.
    fn key_host(&self) -> Option<String> {
        self.config.api_spec().host()
    }

    /// Runs a keyring call off the UI thread; its line goes under the key box.
    fn keyring_task(
        &self,
        run: impl FnOnce(&dyn Keyring, Option<&str>) -> String + Send + 'static,
    ) -> Task<Message> {
        let host = self.key_host();
        let label = host.clone().unwrap_or_default();
        cosmic::task::future(async move {
            let line = tokio::task::spawn_blocking(move || {
                run(&SecretService::session(), host.as_deref())
            })
            .await
            .unwrap_or_default();
            Message::KeyLine(label, line)
        })
    }

    fn look_for_key(&self) -> Task<Message> {
        self.keyring_task(|k, host| match host {
            Some(h) => key_status(k, h),
            None => String::new(),
        })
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
    type Flags = ();
    type Message = Message;
    const APP_ID: &'static str = "io.github.prestonbrown.cosmic-ext-sextant.settings";

    fn core(&self) -> &Core {
        &self.core
    }
    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(mut core: Core, _: ()) -> (Self, Task<Message>) {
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
            key_line: None,
            super_state: superkey::state(&superkey::config_home()),
            super_error: None,
        };
        app.refresh_labels();
        let title = match app.core.main_window_id() {
            Some(id) => app.set_window_title(TITLE.to_string(), id),
            None => Task::none(),
        };
        let probe = cosmic::task::future(async { Message::Found(Found::probe().await) });
        let key = if app.config.ai_tool == AiTool::Api {
            app.look_for_key()
        } else {
            Task::none()
        };
        (app, Task::batch([title, probe, key]))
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
            }
            Message::Tool(i) => {
                if let Some((tool, _)) = self.tools.get(i).cloned() {
                    self.check = None;
                    // A model saved before models were kept per tool goes with
                    // the tool it was chosen with.
                    let models = self.config.models_migrated(&self.found);
                    self.save(|c, h| c.set_ai_models(h, models));
                    self.save(|c, h| c.set_ai_model(h, String::new()));
                    let api = tool == AiTool::Api;
                    self.save(|c, h| c.set_ai_tool(h, tool));
                    self.refresh_labels();
                    if api {
                        return self.look_for_key();
                    }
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
                }
            }
            Message::ApiAddress(a) => {
                self.check = None;
                self.save(|c, h| c.set_ai_api_address(h, a));
            }
            Message::ApiModel(m) => {
                self.check = None;
                self.save(|c, h| c.set_ai_api_model(h, m));
            }
            Message::KeyText(t) => self.key_text = t,
            Message::KeyShown => self.key_shown = !self.key_shown,
            Message::SaveKey => {
                let typed = std::mem::take(&mut self.key_text);
                return self.keyring_task(move |k, host| save_key(k, host, &typed));
            }
            Message::RemoveKey => return self.keyring_task(|k, host| remove_key(k, host)),
            Message::KeyLine(host, line) => self.key_line = Some((host, line)),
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
            Message::Recording(on) => self.save(|c, h| c.set_clipboard_enabled(h, on)),
            Message::Keep(i) => {
                if let Some(&days) = keep_options(self.config.clipboard_keep_days).get(i) {
                    self.save(|c, h| c.set_clipboard_keep_days(h, days));
                    self.refresh_labels();
                }
            }
            Message::ClearHistory => {
                self.cleared = Some(match send_clear() {
                    Ok(()) => "History cleared. Pinned entries stay.".into(),
                    Err(e) => format!("Sextant is not running: {e}"),
                });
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
                self.super_error = done.err();
                self.super_state = superkey::state(&config);
            }
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let tool_at = self
            .tools
            .iter()
            .position(|(t, _)| t.normalized() == self.config.ai_tool.normalized());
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
            ai = ai
                .add(settings::item(
                    "Model",
                    widget::dropdown(model_labels(&self.found), at, Message::OllamaModel),
                ))
                .add(widget::text::caption(
                    "Runs on this computer. Models that run in Ollama's cloud are not listed.",
                ));
        } else if self.config.ai_tool == AiTool::Api {
            ai = self.api_rows(ai);
        } else {
            if self.config.ai_tool == AiTool::Custom {
                ai = ai
                    .add(settings::item(
                        "Name",
                        widget::text_input("Shown as “Ask NAME”", &self.config.ai_custom_name)
                            .on_input(Message::CustomName)
                            .width(Length::Fill),
                    ))
                    .add(settings::item(
                        "Command",
                        widget::text_input(
                            "program --flag {prompt}",
                            &self.config.ai_custom_command,
                        )
                        .on_input(Message::CustomCommand)
                        .width(Length::Fill),
                    ))
                    .add(widget::text::caption(
                        "{prompt} is the question, {model} the model below.\n\
                         Without {prompt}, the question goes to the program's standard input.\n\
                         Run directly, not through a shell. Check sends one short test question.",
                    ));
            }
            if self.config.model_key(&self.found).is_some() {
                ai = ai.add(settings::item(
                    "Model",
                    widget::text_input(default_model, self.config.model_text(&self.found))
                        .on_input(Message::Model)
                        .width(Length::Fill),
                ));
            }
        }
        ai = ai.add(settings::item(
            "Check the tool runs",
            widget::button::standard("Check").on_press(Message::Check),
        ));
        if let Some(line) = &self.check {
            ai = ai.add(widget::text::caption(line.clone()));
        }

        let keep_at = keep_options(self.config.clipboard_keep_days)
            .iter()
            .position(|&d| d == self.config.clipboard_keep_days);
        let mut clipboard = settings::section()
            .title("Clipboard")
            .add(
                settings::item::builder("Record copies")
                    .description("Existing history stays searchable while off.")
                    .toggler(self.config.clipboard_enabled, Message::Recording),
            )
            .add(settings::item(
                "Keep for",
                widget::dropdown(self.keep_labels.clone(), keep_at, Message::Keep),
            ))
            .add(settings::item(
                "Clear history",
                widget::button::destructive("Clear").on_press(Message::ClearHistory),
            ));
        if let Some(line) = &self.cleared {
            clipboard = clipboard.add(widget::text::caption(line.clone()));
        }

        let mut results = settings::section().title("Results");
        for &(id, label) in TOGGLEABLE {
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
                .description("Off: Super opens COSMIC Launcher.")
                .toggler_maybe(ours, (!unreadable).then_some(Message::SuperKey)),
        );
        if unreadable {
            key = key.add(widget::text::caption(
                "COSMIC's shortcuts file has a format Sextant won't edit.",
            ));
        }
        if let Some(e) = &self.super_error {
            key = key.add(widget::text::caption(format!("Not changed: {e}")));
        }

        let page = settings::view_column(vec![
            ai.into(),
            clipboard.into(),
            results.into(),
            key.into(),
        ]);
        widget::container(widget::scrollable(
            widget::container(page).padding([0, 16, 16, 16]),
        ))
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_empty_model_box_says_default_and_names_it() {
        assert_eq!(model_hint(Some("haiku")), "Default: haiku");
        assert_eq!(model_hint(None), "Default: the tool's own");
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

    #[test]
    fn key_lines_say_what_the_keyring_holds_and_never_the_key() {
        use crate::ai::keyring::{KeyringError, MemoryKeyring};
        let k = MemoryKeyring::default();
        assert_eq!(key_status(&k, "a.test"), "No key is saved for a.test.");
        assert_eq!(save_key(&k, Some("a.test"), "  "), "Paste the key first.");
        assert_eq!(
            save_key(&k, None, "sk-test-1"),
            "Set a valid API address first."
        );
        assert_eq!(
            save_key(&k, Some("a.test"), " sk-test-1 "),
            "Key saved for a.test."
        );
        assert_eq!(key_status(&k, "a.test"), "A key is saved for a.test.");
        assert_eq!(k.get("a.test").unwrap().unwrap().expose(), "sk-test-1");
        assert_eq!(key_status(&k, "b.test"), "No key is saved for b.test.");
        assert_eq!(remove_key(&k, Some("a.test")), "Key removed for a.test.");
        assert_eq!(key_status(&k, "a.test"), "No key is saved for a.test.");
        let locked = MemoryKeyring::failing(KeyringError::Locked);
        assert_eq!(
            key_status(&locked, "a.test"),
            "The keyring is locked. Unlock it, then try again."
        );
        assert_eq!(
            save_key(&locked, Some("a.test"), "sk-test-1"),
            "The keyring is locked. Unlock it, then try again."
        );
    }
}
