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

use crate::ai::Cli;
use crate::config::{AiTool, Config, TOGGLEABLE};
use crate::ipc::{self, Command, log};
use crate::superkey;

const TITLE: &str = "Sextant Settings";
/// How long Check waits for `<tool> --version`.
const CHECK_TIMEOUT: Duration = Duration::from_secs(5);
/// Offered clipboard retentions, in days; 0 is forever.
const KEEP_DAYS: [u32; 5] = [1, 7, 30, 90, 0];

#[derive(Debug, Clone)]
pub enum Message {
    /// The saved settings changed, here or elsewhere.
    Saved(Config),
    Tool(usize),
    Model(String),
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
    installed: Vec<Cli>,
    tools: Vec<(AiTool, String)>,
    tool_labels: Vec<String>,
    keep_labels: Vec<String>,
    /// The result line under Check, or under Clear history.
    check: Option<String>,
    cleared: Option<String>,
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

/// The AI tool choices: Automatic, each installed tool, Off, and the saved
/// tool when it is not installed (so the dropdown never shows a wrong value).
pub fn tool_options(installed: &[Cli], current: AiTool) -> Vec<(AiTool, String)> {
    let mut v = vec![(AiTool::Auto, "Automatic (first installed)".to_string())];
    for &c in installed {
        v.push((AiTool::of(c), c.label().to_string()));
    }
    v.push((AiTool::Off, "Off".to_string()));
    if !v.iter().any(|(t, _)| *t == current) {
        let name = Cli::ALL
            .into_iter()
            .find(|&c| AiTool::of(c) == current)
            .map_or("Unknown", Cli::label);
        v.push((current, format!("{name} (not installed)")));
    }
    v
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

    /// The tool Check runs: the chosen one, or the one Automatic picks.
    fn checked_tool(&self) -> Option<Cli> {
        self.config.ai_tool.resolve(&self.installed)
    }

    fn refresh_labels(&mut self) {
        self.tools = tool_options(&self.installed, self.config.ai_tool);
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
            installed: crate::ai::installed(),
            tools: Vec::new(),
            tool_labels: Vec::new(),
            keep_labels: Vec::new(),
            check: None,
            cleared: None,
            super_state: superkey::state(&superkey::config_home()),
            super_error: None,
        };
        app.refresh_labels();
        let title = match app.core.main_window_id() {
            Some(id) => app.set_window_title(TITLE.to_string(), id),
            None => Task::none(),
        };
        (app, title)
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
                    self.save(|c, h| c.set_ai_tool(h, tool));
                    self.refresh_labels();
                }
            }
            Message::Model(m) => self.save(|c, h| c.set_ai_model(h, m)),
            Message::Check => {
                let Some(cli) = self.checked_tool() else {
                    self.check = Some("No AI tool is selected or installed.".into());
                    return Task::none();
                };
                self.check = Some(format!("Checking {}…", cli.program()));
                return cosmic::task::future(async move {
                    Message::Checked(check_version(cli.program()).await)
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
            .position(|(t, _)| *t == self.config.ai_tool);
        let default_model = model_hint(self.checked_tool().and_then(|c| c.default_model()));
        let mut ai = settings::section()
            .title("AI")
            .add(settings::item(
                "Tool",
                widget::dropdown(self.tool_labels.clone(), tool_at, Message::Tool),
            ))
            .add(settings::item(
                "Model",
                widget::text_input(default_model, &self.config.ai_model)
                    .on_input(Message::Model)
                    .width(Length::Fixed(220.0)),
            ))
            .add(settings::item(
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

    #[test]
    fn tool_choices_list_installed_tools_between_automatic_and_off() {
        let v = tool_options(&[Cli::Claude, Cli::Gemini], AiTool::Auto);
        let labels: Vec<_> = v.iter().map(|(_, l)| l.as_str()).collect();
        assert_eq!(
            labels,
            ["Automatic (first installed)", "Claude", "Gemini", "Off"]
        );
    }

    #[test]
    fn a_saved_tool_that_is_not_installed_is_still_shown() {
        let v = tool_options(&[Cli::Claude], AiTool::Codex);
        assert_eq!(
            v.last().unwrap(),
            &(AiTool::Codex, "Codex (not installed)".to_string())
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
}
