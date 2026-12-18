//! Sextant's settings, stored with cosmic-config so the settings window and the
//! resident service share them: the window writes, the service watches.

use cosmic::cosmic_config::{self, CosmicConfigEntry, cosmic_config_derive::CosmicConfigEntry};
use serde::{Deserialize, Serialize};

use crate::ai::Cli;
use crate::providers::ProviderId;

/// The cosmic-config id, shared by the service and the settings window.
pub const ID: &str = crate::app::APP_ID;

/// Which AI tool answers questions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AiTool {
    /// The first installed tool.
    #[default]
    Auto,
    Claude,
    Codex,
    Gemini,
    Off,
}

impl AiTool {
    /// The tool to run, given the tools installed in preference order. An
    /// explicit choice that is not installed resolves to none.
    pub fn resolve(self, installed: &[Cli]) -> Option<Cli> {
        let wanted = match self {
            AiTool::Auto => return installed.first().copied(),
            AiTool::Off => return None,
            AiTool::Claude => Cli::Claude,
            AiTool::Codex => Cli::Codex,
            AiTool::Gemini => Cli::Gemini,
        };
        installed.contains(&wanted).then_some(wanted)
    }

    pub fn of(cli: Cli) -> AiTool {
        match cli {
            Cli::Claude => AiTool::Claude,
            Cli::Codex => AiTool::Codex,
            Cli::Gemini => AiTool::Gemini,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, CosmicConfigEntry)]
#[version = 1]
pub struct Config {
    pub ai_tool: AiTool,
    /// The tool's model; empty means the tool's default.
    pub ai_model: String,
    /// Whether new copies are recorded.
    pub clipboard_enabled: bool,
    /// Days an unpinned clipboard entry is kept; 0 keeps them forever.
    pub clipboard_keep_days: u32,
    /// Providers switched off, by [`provider_name`].
    pub providers_off: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            ai_tool: AiTool::Auto,
            ai_model: String::new(),
            clipboard_enabled: true,
            clipboard_keep_days: 30,
            providers_off: Vec::new(),
        }
    }
}

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

impl Config {
    /// The saved settings, or the defaults when none are saved or the store
    /// cannot be opened.
    pub fn load() -> Config {
        match cosmic_config::Config::new(ID, Config::VERSION) {
            Ok(c) => Config::get_entry(&c).unwrap_or_else(|(_, partial)| partial),
            Err(_) => Config::default(),
        }
    }

    /// The model to pass to the tool, if the user named one.
    pub fn model(&self) -> Option<String> {
        let m = self.ai_model.trim();
        (!m.is_empty()).then(|| m.to_string())
    }

    /// The retention for the clipboard store: None keeps entries forever.
    pub fn retention_ms(&self) -> Option<i64> {
        (self.clipboard_keep_days > 0).then(|| i64::from(self.clipboard_keep_days) * DAY_MS)
    }

    pub fn provider_enabled(&self, id: ProviderId) -> bool {
        match provider_name(id) {
            Some(name) => !self.providers_off.iter().any(|n| n == name),
            None => true,
        }
    }

    pub fn set_provider(&mut self, id: ProviderId, on: bool) {
        let Some(name) = provider_name(id) else {
            return;
        };
        self.providers_off.retain(|n| n != name);
        if !on {
            self.providers_off.push(name.to_string());
        }
    }

    /// The providers switched off, for the engine's filter. Names this
    /// version does not know are ignored.
    pub fn disabled(&self) -> Vec<ProviderId> {
        TOGGLEABLE
            .iter()
            .map(|&(id, _)| id)
            .filter(|&id| !self.provider_enabled(id))
            .collect()
    }
}

/// The providers the user can switch off, with their labels. Apps is not
/// among them: a launcher with no apps is not one.
pub const TOGGLEABLE: &[(ProviderId, &str)] = &[
    (ProviderId::Windows, "Windows"),
    (ProviderId::Files, "Files"),
    (ProviderId::Contacts, "Contacts"),
    (ProviderId::Calendar, "Calendar events"),
    (ProviderId::Answers, "Answers"),
    (ProviderId::Actions, "Actions and COSMIC Settings pages"),
    (ProviderId::Web, "Web search"),
    (ProviderId::Clipboard, "Clipboard history"),
    (ProviderId::Ai, "Ask AI"),
];

/// The stored name of a provider; None for the ones that cannot be switched off.
pub fn provider_name(id: ProviderId) -> Option<&'static str> {
    Some(match id {
        ProviderId::Windows => "Windows",
        ProviderId::Files => "Files",
        ProviderId::Contacts => "Contacts",
        ProviderId::Calendar => "Calendar",
        ProviderId::Answers => "Answers",
        ProviderId::Actions => "Actions",
        ProviderId::Web => "Web",
        ProviderId::Clipboard => "Clipboard",
        ProviderId::Ai => "Ai",
        ProviderId::Apps | ProviderId::Paths => return None,
    })
}

/// The cosmic-config handle, for writes from the settings window.
pub fn handle() -> Option<cosmic_config::Config> {
    cosmic_config::Config::new(ID, Config::VERSION).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_keep_today_s_behavior() {
        let c = Config::default();
        assert_eq!(c.ai_tool, AiTool::Auto);
        assert_eq!(c.model(), None);
        assert!(c.clipboard_enabled);
        assert_eq!(c.retention_ms(), Some(30 * DAY_MS));
        assert!(c.disabled().is_empty());
    }

    #[test]
    fn zero_days_keeps_forever_and_a_blank_model_is_the_default() {
        let c = Config {
            clipboard_keep_days: 0,
            ai_model: "  ".into(),
            ..Config::default()
        };
        assert_eq!(c.retention_ms(), None);
        assert_eq!(c.model(), None);
        let c = Config {
            ai_model: " opus ".into(),
            ..Config::default()
        };
        assert_eq!(c.model().as_deref(), Some("opus"));
    }

    #[test]
    fn a_provider_switches_off_and_on_and_apps_never_off() {
        let mut c = Config::default();
        c.set_provider(ProviderId::Files, false);
        c.set_provider(ProviderId::Files, false);
        assert_eq!(c.providers_off, ["Files"]);
        assert!(!c.provider_enabled(ProviderId::Files));
        assert!(c.provider_enabled(ProviderId::Web));
        assert_eq!(c.disabled(), [ProviderId::Files]);
        c.set_provider(ProviderId::Files, true);
        assert!(c.providers_off.is_empty());
        c.set_provider(ProviderId::Apps, false);
        assert!(c.provider_enabled(ProviderId::Apps));
        assert!(c.providers_off.is_empty());
    }

    #[test]
    fn unknown_names_in_the_saved_list_are_ignored() {
        let c = Config {
            providers_off: vec!["Apps".into(), "Teleporter".into(), "Web".into()],
            ..Config::default()
        };
        assert_eq!(c.disabled(), [ProviderId::Web]);
    }

    #[test]
    fn ai_tool_resolution() {
        let both = [Cli::Codex, Cli::Gemini];
        assert_eq!(AiTool::Auto.resolve(&both), Some(Cli::Codex));
        assert_eq!(AiTool::Auto.resolve(&[]), None);
        assert_eq!(AiTool::Gemini.resolve(&both), Some(Cli::Gemini));
        assert_eq!(AiTool::Claude.resolve(&both), None, "not installed");
        assert_eq!(AiTool::Off.resolve(&both), None);
    }

    #[test]
    fn a_config_round_trips_through_cosmic_config() {
        let dir = std::env::temp_dir().join(format!("sextant-cfg-{}", std::process::id()));
        let handle =
            cosmic_config::Config::with_custom_path(ID, Config::VERSION, dir.clone()).unwrap();
        let c = Config {
            ai_tool: AiTool::Codex,
            ai_model: "gpt".into(),
            clipboard_enabled: false,
            clipboard_keep_days: 7,
            providers_off: vec!["Files".into()],
        };
        c.write_entry(&handle).unwrap();
        let back = Config::get_entry(&handle).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(back, c);
    }
}
