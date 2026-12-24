//! Sextant's settings, stored with cosmic-config so the settings window and the
//! resident service share them: the window writes, the service watches.

use cosmic::cosmic_config::{self, CosmicConfigEntry, cosmic_config_derive::CosmicConfigEntry};
use serde::{Deserialize, Serialize};

use crate::ai::{Backend, Found, Tool, custom};
use crate::providers::ProviderId;

/// The cosmic-config id, shared by the service and the settings window.
pub const ID: &str = crate::app::APP_ID;

/// Which AI tool answers questions. The first three are how earlier versions
/// stored their choice; they still load, and mean the same as `Tool(id)`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AiTool {
    /// The first installed tool, else a local model.
    #[default]
    Auto,
    Claude,
    Codex,
    Gemini,
    Off,
    /// A known tool, by [`Tool::id`].
    Tool(String),
    /// A model installed in Ollama.
    Ollama,
    /// The command written in settings.
    Custom,
    /// A web API with a key from the keyring.
    Api,
}

impl AiTool {
    /// The id of the known tool this names, if it names one.
    pub fn tool_id(&self) -> Option<&str> {
        match self {
            AiTool::Claude => Some("claude"),
            AiTool::Codex => Some("codex"),
            AiTool::Gemini => Some("gemini"),
            AiTool::Tool(id) => Some(id),
            _ => None,
        }
    }

    /// The saved form for a known tool.
    pub fn of(tool: &Tool) -> AiTool {
        AiTool::Tool(tool.id.to_string())
    }

    /// The same choice in one form, so old and new saved values compare equal.
    pub fn normalized(&self) -> AiTool {
        match self.tool_id() {
            Some(id) => AiTool::Tool(id.to_string()),
            None => self.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, CosmicConfigEntry)]
#[version = 1]
pub struct Config {
    pub ai_tool: AiTool,
    /// The model of the tool chosen when this was saved, by versions that kept
    /// one for all tools. Read only for that tool; settings move it to `ai_models`.
    pub ai_model: String,
    /// The model typed for each tool, as "key=model" with a tool's id or "custom"
    /// as the key. A tool without one uses its default.
    pub ai_models: Vec<String>,
    /// The Ollama model; empty means the first one installed.
    pub ai_ollama_model: String,
    /// Which API the address speaks: a [`crate::ai::api::Kind`] id.
    pub ai_api_kind: String,
    /// The API's address, such as `https://api.openai.com/v1`.
    pub ai_api_address: String,
    /// The model the API is asked for.
    pub ai_api_model: String,
    /// The label in "Ask NAME" for the written command.
    pub ai_custom_name: String,
    /// The written command, with `{prompt}` and `{model}` placeholders.
    pub ai_custom_command: String,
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
            ai_models: Vec::new(),
            ai_ollama_model: String::new(),
            ai_api_kind: String::new(),
            ai_api_address: String::new(),
            ai_api_model: String::new(),
            ai_custom_name: String::new(),
            ai_custom_command: String::new(),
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

    /// The key the model box edits for the current choice: a tool's id (for
    /// Automatic, the tool it picks) or "custom". None where there is no box.
    pub fn model_key(&self, found: &Found) -> Option<String> {
        match &self.ai_tool {
            AiTool::Auto => found.tools.first().map(|t| t.id.to_string()),
            AiTool::Ollama | AiTool::Api | AiTool::Off => None,
            AiTool::Custom => Some("custom".to_string()),
            named => named.tool_id().map(String::from),
        }
    }

    /// The model the user named for the tool `key`, if any; an older single
    /// model counts for the current choice, which is asked for by its key.
    fn model_of(&self, key: &str) -> Option<String> {
        let saved = self
            .ai_models
            .iter()
            .find_map(|e| e.split_once('=').filter(|(k, _)| *k == key).map(|(_, m)| m))
            .unwrap_or(self.ai_model.as_str());
        let m = saved.trim();
        (!m.is_empty()).then(|| m.to_string())
    }

    /// The model box's text for the current choice.
    pub fn model_text(&self, found: &Found) -> String {
        let key = self.model_key(found);
        key.and_then(|k| self.model_of(&k)).unwrap_or_default()
    }

    /// The per-tool models with `key`'s set to `model` (removed when blank), and
    /// an older single model moved to the tool it was chosen with.
    pub fn models_with(&self, found: &Found, key: &str, model: &str) -> Vec<String> {
        let mut out = self.models_migrated(found);
        out.retain(|e| e.split_once('=').is_none_or(|(k, _)| k != key));
        if !model.trim().is_empty() {
            out.push(format!("{key}={model}"));
        }
        out
    }

    /// The per-tool models with an older single model moved to the tool it was
    /// chosen with; what to save before the choice changes.
    pub fn models_migrated(&self, found: &Found) -> Vec<String> {
        let mut out = self.ai_models.clone();
        let legacy = self.ai_model.trim();
        if let (false, Some(key)) = (legacy.is_empty(), self.model_key(found))
            && !out
                .iter()
                .any(|e| e.split_once('=').is_some_and(|(k, _)| k == key))
        {
            out.push(format!("{key}={legacy}"));
        }
        out
    }

    /// What answers questions now, given what is installed. An explicit choice
    /// that is not available resolves to none.
    pub fn backend(&self, found: &Found) -> Option<Backend> {
        let model = |key: &str| self.model_of(key);
        let tool = |t: &'static Tool| Backend::Tool {
            tool: t,
            model: model(t.id),
        };
        match &self.ai_tool {
            AiTool::Off => None,
            AiTool::Auto => found
                .tools
                .first()
                .map(|t| tool(t))
                .or_else(|| self.ollama_backend(found)),
            AiTool::Ollama => self.ollama_backend(found),
            AiTool::Api => self.api(),
            AiTool::Custom => Some(Backend::Custom {
                name: self.ai_custom_name.clone(),
                template: custom::Template::parse(&self.ai_custom_command).ok()?,
                model: model("custom"),
            }),
            named => {
                let id = named.tool_id()?;
                found.tools.iter().find(|t| t.id == id).map(|t| tool(t))
            }
        }
    }

    /// The API settings as typed, whether or not they are complete.
    pub fn api_spec(&self) -> crate::ai::api::Api {
        crate::ai::api::Api {
            kind: crate::ai::api::Kind::from_id(&self.ai_api_kind),
            address: self.ai_api_address.trim().to_string(),
            model: self.ai_api_model.trim().to_string(),
        }
    }

    /// The API named in settings; none until it has an address and a model.
    pub fn api(&self) -> Option<Backend> {
        let api = self.api_spec();
        (!api.address.is_empty() && !api.model.is_empty()).then_some(Backend::Api(api))
    }

    /// The saved Ollama model when it is installed, else the first installed.
    fn ollama_backend(&self, found: &Found) -> Option<Backend> {
        let saved = self.ai_ollama_model.trim();
        let model = found
            .models
            .iter()
            .find(|m| m.as_str() == saved)
            .or(found.models.first())?;
        Some(Backend::Ollama {
            model: model.clone(),
        })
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
        ProviderId::Apps | ProviderId::Paths | ProviderId::Commands | ProviderId::Programs => {
            return None;
        }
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
        assert_eq!(c.model_text(&Found::default()), "");
        assert!(c.clipboard_enabled);
        assert_eq!(c.retention_ms(), Some(30 * DAY_MS));
        assert!(c.disabled().is_empty());
    }

    #[test]
    fn zero_days_keeps_forever() {
        let c = Config {
            clipboard_keep_days: 0,
            ..Config::default()
        };
        assert_eq!(c.retention_ms(), None);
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

    fn found(ids: &[&str], models: &[&str]) -> Found {
        Found {
            tools: ids.iter().map(|id| Tool::by_id(id).unwrap()).collect(),
            models: models.iter().map(|m| m.to_string()).collect(),
        }
    }

    fn with(tool: AiTool) -> Config {
        Config {
            ai_tool: tool,
            ..Config::default()
        }
    }

    fn label(b: Option<Backend>) -> Option<String> {
        b.map(|b| b.label())
    }

    #[test]
    fn automatic_takes_the_first_tool_then_a_local_model() {
        let c = with(AiTool::Auto);
        assert_eq!(
            label(c.backend(&found(&["codex", "gemini"], &["m:latest"]))),
            Some("Codex".into())
        );
        assert_eq!(
            label(c.backend(&found(&["grok", "qwen"], &[]))),
            Some("Grok".into())
        );
        assert_eq!(
            label(c.backend(&found(&[], &["llama3.2:latest", "b"]))),
            Some("llama3.2".into())
        );
        assert_eq!(c.backend(&found(&[], &[])), None);
    }

    #[test]
    fn an_explicit_choice_must_be_available() {
        let f = found(&["codex", "gemini", "qwen"], &["a", "b"]);
        assert_eq!(
            label(with(AiTool::Gemini).backend(&f)),
            Some("Gemini".into())
        );
        assert_eq!(
            label(with(AiTool::Tool("qwen".into())).backend(&f)),
            Some("Qwen Code".into())
        );
        assert_eq!(with(AiTool::Claude).backend(&f), None, "not installed");
        assert_eq!(with(AiTool::Tool("grok".into())).backend(&f), None);
        assert_eq!(with(AiTool::Tool("nope".into())).backend(&f), None);
        assert_eq!(with(AiTool::Off).backend(&f), None);
        assert_eq!(with(AiTool::Ollama).backend(&found(&["codex"], &[])), None);
    }

    #[test]
    fn the_saved_ollama_model_wins_when_installed_else_the_first() {
        let f = found(&[], &["a:latest", "b:7b"]);
        let mut c = with(AiTool::Ollama);
        assert_eq!(
            c.backend(&f),
            Some(Backend::Ollama {
                model: "a:latest".into()
            })
        );
        c.ai_ollama_model = "b:7b".into();
        assert_eq!(
            c.backend(&f),
            Some(Backend::Ollama {
                model: "b:7b".into()
            })
        );
        c.ai_ollama_model = "removed:1b".into();
        assert_eq!(
            c.backend(&f),
            Some(Backend::Ollama {
                model: "a:latest".into()
            })
        );
    }

    fn claude_model(c: &Config, f: &Found) -> Option<String> {
        match c.backend(f) {
            Some(Backend::Tool { model, .. }) => model,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_model_typed_for_one_tool_is_not_passed_to_another() {
        let f = found(&["claude", "qwen"], &["a"]);
        let mut c = with(AiTool::Claude);
        c.ai_models = c.models_with(&f, "claude", "opus");
        assert_eq!(claude_model(&c, &f).as_deref(), Some("opus"));
        c.ai_tool = AiTool::Tool("qwen".into());
        assert_eq!(claude_model(&c, &f), None);
        c.ai_models = c.models_with(&f, "qwen", " coder ");
        assert_eq!(claude_model(&c, &f).as_deref(), Some("coder"));
        // Back to the first: its model is still there.
        c.ai_tool = AiTool::Claude;
        assert_eq!(claude_model(&c, &f).as_deref(), Some("opus"));
        // Ollama has its own list; a written command has its own key.
        c.ai_tool = AiTool::Ollama;
        assert_eq!(c.backend(&f), Some(Backend::Ollama { model: "a".into() }));
        c.ai_tool = AiTool::Custom;
        c.ai_custom_command = "my-ai -m {model} {prompt}".into();
        let Some(Backend::Custom { model, .. }) = c.backend(&f) else {
            panic!()
        };
        assert_eq!(model, None);
    }

    #[test]
    fn blanking_a_tools_model_removes_it() {
        let f = found(&["claude"], &[]);
        let mut c = with(AiTool::Claude);
        c.ai_models = c.models_with(&f, "claude", "opus");
        assert_eq!(c.ai_models, ["claude=opus"]);
        c.ai_models = c.models_with(&f, "claude", "  ");
        assert!(c.ai_models.is_empty());
        assert_eq!(claude_model(&c, &f), None);
    }

    #[test]
    fn a_model_saved_by_an_earlier_version_stays_with_the_tool_it_was_chosen_with() {
        let f = found(&["claude", "qwen"], &[]);
        let mut c = with(AiTool::Claude);
        c.ai_model = "opus".into();
        assert_eq!(claude_model(&c, &f).as_deref(), Some("opus"));
        assert_eq!(c.model_text(&f), "opus");
        // Settings saves this before the choice changes.
        c.ai_models = c.models_migrated(&f);
        c.ai_model = String::new();
        assert_eq!(c.ai_models, ["claude=opus"]);
        c.ai_tool = AiTool::Tool("qwen".into());
        assert_eq!(claude_model(&c, &f), None);
        // The old value follows Automatic to the tool it picks.
        let mut auto = with(AiTool::Auto);
        auto.ai_model = "opus".into();
        assert_eq!(claude_model(&auto, &f).as_deref(), Some("opus"));
        assert_eq!(auto.models_migrated(&f), ["claude=opus"]);
    }

    #[test]
    fn a_custom_command_needs_to_parse() {
        let mut c = with(AiTool::Custom);
        assert_eq!(c.backend(&found(&[], &[])), None);
        c.ai_custom_command = "ai 'oops".into();
        assert_eq!(c.backend(&found(&[], &[])), None);
        c.ai_custom_command = "my-ai {prompt}".into();
        c.ai_custom_name = "Helper".into();
        assert_eq!(label(c.backend(&found(&[], &[]))), Some("Helper".into()));
    }

    #[test]
    fn the_api_needs_an_address_and_a_model_and_is_never_picked_by_automatic() {
        use crate::ai::api::{Api, Kind};
        let mut c = with(AiTool::Api);
        assert_eq!(c.backend(&found(&["claude"], &["a"])), None);
        c.ai_api_address = " https://api.example.test/v1 ".into();
        assert_eq!(c.backend(&found(&[], &[])), None, "no model yet");
        c.ai_api_model = " m-1 ".into();
        assert_eq!(
            c.backend(&found(&[], &[])),
            Some(Backend::Api(Api {
                kind: Kind::OpenAi,
                address: "https://api.example.test/v1".into(),
                model: "m-1".into(),
            }))
        );
        c.ai_api_kind = "anthropic".into();
        assert!(matches!(
            c.backend(&found(&[], &[])),
            Some(Backend::Api(Api {
                kind: Kind::Anthropic,
                ..
            }))
        ));
        // Questions are sent over the internet only when the user chose that.
        c.ai_tool = AiTool::Auto;
        assert_eq!(c.backend(&found(&[], &[])), None);
        c.ai_tool = AiTool::Off;
        assert_eq!(c.backend(&found(&["claude"], &[])), None);
    }

    #[test]
    fn settings_saved_by_earlier_versions_still_mean_the_same() {
        // The three names an earlier version wrote, as RON text.
        for (text, id) in [
            ("Claude", "claude"),
            ("Codex", "codex"),
            ("Gemini", "gemini"),
        ] {
            let tool: AiTool = ron::from_str(text).unwrap();
            assert_eq!(tool.tool_id(), Some(id));
            assert_eq!(tool.normalized(), AiTool::Tool(id.into()));
        }
        assert_eq!(ron::from_str::<AiTool>("Auto").unwrap(), AiTool::Auto);
        assert_eq!(ron::from_str::<AiTool>("Off").unwrap(), AiTool::Off);
        let f = found(&["gemini"], &[]);
        assert_eq!(
            label(with(ron::from_str("Gemini").unwrap()).backend(&f)),
            Some("Gemini".into())
        );
    }

    #[test]
    fn a_config_round_trips_through_cosmic_config() {
        let dir = std::env::temp_dir().join(format!("sextant-cfg-{}", std::process::id()));
        let handle =
            cosmic_config::Config::with_custom_path(ID, Config::VERSION, dir.clone()).unwrap();
        let c = Config {
            ai_tool: AiTool::Tool("qwen".into()),
            ai_model: "gpt".into(),
            ai_models: vec!["qwen=coder".into(), "custom=x".into()],
            ai_ollama_model: "llama3.2:latest".into(),
            ai_api_kind: "anthropic".into(),
            ai_api_address: "https://api.example.test".into(),
            ai_api_model: "m-1".into(),
            ai_custom_name: "Helper".into(),
            ai_custom_command: "my-ai {prompt}".into(),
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
