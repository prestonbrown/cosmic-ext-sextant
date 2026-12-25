//! Ask AI: one-shot answers from an AI command-line tool the user already has
//! and is signed in to, from a local model through Ollama, or from a command
//! the user wrote. Sextant never reads credentials; a tool authenticates itself,
//! and Ollama runs on this computer.

pub mod api;
pub mod custom;
mod dh;
mod group;
pub mod keyring;
mod lines;
mod loopback;
pub mod ollama;
mod process;
mod stream;
pub mod tools;
mod workdir;

#[cfg(test)]
mod behavior_tests;
#[cfg(test)]
mod fake_api;
#[cfg(test)]
mod fake_secrets;
#[cfg(test)]
pub(crate) mod private_bus;

use std::path::PathBuf;

use tokio::sync::mpsc;

pub use group::stop_all;
use process::Run;
pub use tools::{Output, Tool};
use workdir::Workdir;

/// Steers every tool toward a launcher-sized answer.
pub const SYSTEM_PROMPT: &str = "You answer questions typed into a desktop launcher. \
Reply with the answer only, in plain text, as briefly as the question allows.";

/// What is available to answer questions on this computer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    /// Installed tools, in preference order.
    pub tools: Vec<&'static Tool>,
    /// Models Ollama has installed; empty when it is absent or not running.
    pub models: Vec<String>,
}

impl Found {
    /// The tools on `PATH`, found by looking at the file system only: cheap
    /// enough for startup. Slower facts come from [`Found::probe`].
    pub fn quick() -> Found {
        Found {
            tools: tools::installed(),
            models: Vec::new(),
        }
    }

    /// Everything, including tools that need `--help` to tell from a namesake
    /// and Ollama's model list. Takes up to a few seconds: never on the UI thread.
    pub async fn probe() -> Found {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        Found::probe_in(&dirs, ollama::BASE).await
    }

    /// [`Found::probe`] for the programs in `dirs` and the Ollama at `base`.
    pub async fn probe_in(dirs: &[PathBuf], base: &str) -> Found {
        let mut found = Found::default();
        let named = tools::installed_in(dirs);
        let base = base.to_string();
        let models = tokio::task::spawn_blocking(move || ollama::models(&base));
        let mut confirmed = Vec::new();
        for tool in named.iter().filter(|t| t.signature.is_some()) {
            if tools::confirmed(tool, dirs).await {
                confirmed.push(*tool);
            }
        }
        found.tools = named
            .into_iter()
            .filter(|t| t.signature.is_none() || confirmed.contains(t))
            .collect();
        found.models = models.await.unwrap_or_default();
        found
    }
}

/// How long what [`Found::probe`] saw is trusted before the launcher looks
/// again when it is shown.
pub const PROBE_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// Whether to probe again: the last look is old enough and none is running.
pub fn probe_due(since_last: std::time::Duration, running: bool) -> bool {
    !running && since_last >= PROBE_EVERY
}

/// What answers the question now, with its model already chosen.
#[derive(Debug, Clone, PartialEq)]
pub enum Backend {
    Tool {
        tool: &'static Tool,
        model: Option<String>,
    },
    /// A model Ollama has installed.
    Ollama { model: String },
    /// A web API, with the key in the keyring.
    Api(api::Api),
    /// A command the user wrote.
    Custom {
        name: String,
        template: custom::Template,
        model: Option<String>,
    },
}

impl Backend {
    /// The name in "Ask NAME".
    pub fn label(&self) -> String {
        match self {
            Backend::Tool { tool, .. } => tool.label.to_string(),
            Backend::Ollama { model } => ollama::short_name(model).to_string(),
            Backend::Api(api) => api.model.trim().to_string(),
            Backend::Custom { name, template, .. } => {
                let name = name.trim();
                if name.is_empty() {
                    template.program().to_string()
                } else {
                    name.to_string()
                }
            }
        }
    }

    /// The title of the Ask row for a question.
    pub fn row_title(&self, question: &str) -> String {
        match self {
            Backend::Ollama { .. } => {
                format!("Ask {}, on this computer: “{question}”", self.label())
            }
            Backend::Api(api) => format!(
                "Ask {} at {}: “{question}”",
                self.label(),
                api.host().unwrap_or_else(|| "the API".to_string())
            ),
            _ => format!("Ask {}: “{question}”", self.label()),
        }
    }

    pub fn row_subtitle(&self) -> String {
        match self {
            Backend::Tool { tool, .. } => format!(
                "Answers with {}; nothing is sent until you press Enter",
                tool.program
            ),
            Backend::Ollama { .. } => {
                "Runs on this computer; sent only when you press Enter".to_string()
            }
            Backend::Api(api) => format!(
                "Sent to {} when you press Enter",
                api.host().unwrap_or_else(|| "the API".to_string())
            ),
            Backend::Custom { template, .. } => format!(
                "Answers with {}; nothing is sent until you press Enter",
                template.program()
            ),
        }
    }

    /// The program that runs, for messages.
    pub fn program(&self) -> String {
        match self {
            Backend::Tool { tool, .. } => tool.program.to_string(),
            Backend::Ollama { .. } => "ollama".to_string(),
            Backend::Api(api) => api.host().unwrap_or_else(|| "the API".to_string()),
            Backend::Custom { template, .. } => template.program().to_string(),
        }
    }

    /// The process to run for a question; none for Ollama and the API, which are asked over HTTP.
    fn run(&self, prompt: &str, dir: &Workdir) -> std::io::Result<Option<Run>> {
        Ok(match self {
            Backend::Tool { tool, model } => {
                for (name, text) in tool.work_files(prompt) {
                    dir.write(name, &text)?;
                }
                Some(Run {
                    argv: tool.argv(prompt, model.as_deref(), dir.path()),
                    stdin: tool.stdin_text(prompt),
                    env_remove: tool.env_remove,
                    output: tool.output,
                    name: tool.program.to_string(),
                })
            }
            Backend::Custom {
                template, model, ..
            } => {
                let mut c = template.command(prompt, model.as_deref());
                c.argv[0] = custom::program_path(&c.argv[0]).map_err(std::io::Error::other)?;
                Some(Run {
                    argv: c.argv,
                    stdin: c.stdin,
                    env_remove: &[],
                    output: Output::Plain,
                    name: template.program().to_string(),
                })
            }
            Backend::Ollama { .. } | Backend::Api(_) => None,
        })
    }
}

/// The answer text a line of Claude's `stream-json` output adds, if any.
pub fn claude_text(line: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    if v.get("type")?.as_str()? != "stream_event" {
        return None;
    }
    let event = v.get("event")?;
    if event.get("type")?.as_str()? != "content_block_delta" {
        return None;
    }
    let delta = event.get("delta")?;
    if delta.get("type")?.as_str()? != "text_delta" {
        return None;
    }
    Some(delta.get("text")?.as_str()?.to_string())
}

/// The error a line of Claude's output reports (a failed result), if any.
pub fn claude_error(line: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    if v.get("type")?.as_str()? != "result" || !v.get("is_error")?.as_bool()? {
        return None;
    }
    Some(
        v.get("result")
            .and_then(|r| r.as_str())
            .unwrap_or("the request failed")
            .to_string(),
    )
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Text(String),
    Failed(String),
    Finished,
}

/// Runs one question and sends the answer as it arrives. Dropping the
/// receiver stops the tool.
pub async fn ask(backend: Backend, prompt: String, out: mpsc::Sender<Event>) {
    if let Backend::Ollama { model } = backend {
        let _ =
            tokio::task::spawn_blocking(move || ollama::chat(ollama::BASE, &model, &prompt, &out))
                .await;
        return;
    }
    if let Backend::Api(api) = backend {
        let _ = tokio::task::spawn_blocking(move || {
            api::ask(
                &api,
                std::sync::Arc::new(keyring::SecretService::session()),
                &prompt,
                &out,
            )
        })
        .await;
        return;
    }
    let dir = match Workdir::create() {
        Ok(d) => d,
        Err(e) => {
            let _ = out
                .send(Event::Failed(format!(
                    "could not make a working folder: {e}"
                )))
                .await;
            return;
        }
    };
    match backend.run(&prompt, &dir) {
        Ok(Some(run)) => process::run_process(run, dir, out).await,
        Ok(None) => {}
        Err(e) => {
            let _ = out
                .send(Event::Failed(format!(
                    "could not prepare the question: {e}"
                )))
                .await;
        }
    }
}

/// Whether `program` can be started: a path to an executable file, or a name
/// found in a `PATH` folder.
pub fn program_exists(program: &str) -> bool {
    let Ok(program) = custom::program_path(program) else {
        return false;
    };
    let program = program.as_str();
    if program.contains('/') {
        return tools::is_executable(std::path::Path::new(program));
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|d| tools::is_executable(&d.join(program)))
}

/// Asks a short test question and says in plain words what came of it. Used
/// by Settings for a command the user wrote.
pub async fn try_answer(backend: Backend, wait: std::time::Duration) -> String {
    let program = backend.program();
    if !matches!(backend, Backend::Api(_)) && !program_exists(&program) {
        if let Err(e) = custom::program_path(&program) {
            return format!("Not found: {e}");
        }
        return format!("Not found: {program} is not installed or not on PATH.");
    }
    let (tx, mut rx) = mpsc::channel(64);
    let task = tokio::spawn(ask(backend, "Reply with the single word OK.".into(), tx));
    let mut text = String::new();
    let outcome = tokio::time::timeout(wait, async {
        while let Some(event) = rx.recv().await {
            match event {
                Event::Text(t) => text.push_str(&t),
                Event::Finished => return None,
                Event::Failed(e) => return Some(e),
            }
        }
        None
    })
    .await;
    task.abort();
    match outcome {
        Err(_) => format!(
            "No answer: {program} did not finish within {} seconds.",
            wait.as_secs()
        ),
        Ok(Some(e)) => format!("No answer: {e}"),
        Ok(None) if text.trim().is_empty() => {
            format!("No answer: {program} ran but printed nothing.")
        }
        Ok(None) => {
            let first = text.trim().lines().next().unwrap_or("");
            format!(
                "Works: {program} answered “{}”",
                first.chars().take(60).collect::<String>()
            )
        }
    }
}

/// The tool Ask AI uses now; settings change it while the service runs.
pub type Current = std::sync::Arc<std::sync::Mutex<Option<Backend>>>;

/// The "Ask Claude" row: offered for any query of a few words' length when
/// something can answer. The app runs the question itself (see [`ask`]).
pub struct AskRow {
    backend: Current,
    icon: cosmic::widget::icon::Handle,
}

impl AskRow {
    pub fn new(backend: Option<Backend>) -> AskRow {
        AskRow {
            backend: Current::new(std::sync::Mutex::new(backend)),
            icon: cosmic::widget::icon::from_name("dialog-question")
                .size(32)
                .handle(),
        }
    }

    /// The handle settings changes the backend through.
    pub fn current(&self) -> Current {
        self.backend.clone()
    }
}

impl crate::providers::Provider for AskRow {
    fn id(&self) -> crate::providers::ProviderId {
        crate::providers::ProviderId::Ai
    }

    fn query(&mut self, query: &str) -> Vec<crate::providers::Item> {
        let q = query.trim();
        let guard = self.backend.lock().unwrap();
        let Some(backend) = guard.as_ref() else {
            return Vec::new();
        };
        // One short word is a name being typed, not a question.
        if q.chars().count() < 4 {
            return Vec::new();
        }
        vec![crate::providers::Item {
            provider: crate::providers::ProviderId::Ai,
            key: format!("ask:{q}"),
            title: backend.row_title(q),
            subtitle: Some(backend.row_subtitle()),
            icon: Some(self.icon.clone()),
            score: 0,
            kind: crate::providers::Kind::Ask,
        }]
    }

    fn activate(&self, _item: &crate::providers::Item) -> crate::providers::Outcome {
        // The app streams the answer into its panel instead.
        crate::providers::Outcome::Nothing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(id: &str) -> &'static Tool {
        Tool::by_id(id).unwrap()
    }

    fn backend(id: &str) -> Backend {
        Backend::Tool {
            tool: tool(id),
            model: None,
        }
    }

    #[test]
    fn an_api_backend_is_named_by_its_model_and_says_where_the_question_goes() {
        let b = Backend::Api(api::Api {
            kind: api::Kind::OpenAi,
            address: "https://Api.Example.test:8443/v1".into(),
            model: "m-1".into(),
        });
        assert_eq!(b.label(), "m-1");
        assert_eq!(
            b.row_title("why?"),
            "Ask m-1 at api.example.test:8443: “why?”"
        );
        assert_eq!(
            b.row_subtitle(),
            "Sent to api.example.test:8443 when you press Enter"
        );
        assert_eq!(b.program(), "api.example.test:8443");
    }

    #[test]
    fn a_probe_offers_confirmed_tools_in_order_and_the_local_models() {
        use std::io::{Read, Write};
        let dir = std::env::temp_dir().join(format!("sextant-ai-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, help) in [
            ("claude", "echo claude"),
            ("grok", "echo 'Usage: grok --single <PROMPT>'"),
            ("vibe", "echo 'Usage: vibe [--prompt TEXT]'"),
            ("copilot", "echo 'Usage: copilot --available-tools X'"),
        ] {
            crate::test_util::write_script(&dir.join(name), help);
        }
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = l.accept() {
                let mut c = [0u8; 2048];
                let _ = s.read(&mut c);
                let body = r#"{"models":[{"name":"m:1b"},{"name":"c:cloud"}]}"#;
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let found = rt.block_on(Found::probe_in(std::slice::from_ref(&dir), &base));
        std::fs::remove_dir_all(&dir).unwrap();
        let ids: Vec<_> = found.tools.iter().map(|t| t.id).collect();
        assert_eq!(ids, ["claude", "grok", "copilot"]);
        assert_eq!(found.models, ["m:1b"]);
    }

    #[test]
    fn the_launcher_looks_again_for_tools_when_the_last_look_is_a_minute_old() {
        use std::time::Duration;
        assert!(!probe_due(Duration::from_secs(59), false));
        assert!(probe_due(Duration::from_secs(60), false));
        assert!(!probe_due(Duration::from_secs(600), true));
    }

    #[test]
    fn a_tool_with_a_policy_file_is_pointed_at_it_in_the_working_folder() {
        let root = std::env::temp_dir().join(format!("sextant-ai-pf-{}", std::process::id()));
        let dir = Workdir::create_in(&root).unwrap();
        let run = backend("gemini").run("why?", &dir).unwrap().unwrap();
        let at = run.argv.iter().position(|a| a == "--admin-policy").unwrap();
        let policy = std::path::PathBuf::from(&run.argv[at + 1]);
        assert_eq!(policy, dir.path().join("deny-all.toml"));
        assert!(
            std::fs::read_to_string(&policy)
                .unwrap()
                .contains("decision = \"deny\"")
        );
        assert_eq!(run.stdin.as_deref(), Some("why?"));
        drop(dir);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn stream_json_yields_only_text_deltas() {
        let delta = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Paris"}}}"#;
        let start = r#"{"type":"stream_event","event":{"type":"message_start"}}"#;
        let result = r#"{"type":"result","subtype":"success","is_error":false,"result":"Paris"}"#;
        assert_eq!(claude_text(delta).as_deref(), Some("Paris"));
        assert_eq!(claude_text(start), None);
        assert_eq!(claude_text(result), None);
        assert_eq!(claude_text("not json"), None);
        assert_eq!(claude_error(result), None);
    }

    #[test]
    fn a_failed_result_is_an_error() {
        let failed =
            r#"{"type":"result","subtype":"error","is_error":true,"result":"Not logged in"}"#;
        assert_eq!(claude_error(failed).as_deref(), Some("Not logged in"));
    }

    #[test]
    fn the_ask_row_needs_a_backend_and_a_real_question() {
        use crate::providers::Provider;
        assert!(AskRow::new(None).query("what is a sextant").is_empty());
        let mut row = AskRow::new(Some(backend("claude")));
        assert!(row.query("fir").is_empty());
        let item = row.query("  what is a sextant ").remove(0);
        assert_eq!(item.title, "Ask Claude: “what is a sextant”");
        assert_eq!(item.kind, crate::providers::Kind::Ask);
    }

    #[test]
    fn the_ask_row_follows_a_backend_change_and_hides_when_none() {
        use crate::providers::Provider;
        let mut row = AskRow::new(Some(backend("claude")));
        let current = row.current();
        assert_eq!(
            row.query("what is a sextant")[0].title,
            "Ask Claude: “what is a sextant”"
        );
        *current.lock().unwrap() = Some(backend("gemini"));
        assert_eq!(
            row.query("what is a sextant")[0].title,
            "Ask Gemini: “what is a sextant”"
        );
        *current.lock().unwrap() = None;
        assert!(row.query("what is a sextant").is_empty());
    }

    #[test]
    fn a_local_model_row_says_it_runs_on_this_computer() {
        use crate::providers::Provider;
        let local = Backend::Ollama {
            model: "llama3.2:latest".into(),
        };
        let mut row = AskRow::new(Some(local));
        let item = row.query("what is a sextant").remove(0);
        assert_eq!(
            item.title,
            "Ask llama3.2, on this computer: “what is a sextant”"
        );
        assert_eq!(
            item.subtitle.as_deref(),
            Some("Runs on this computer; sent only when you press Enter")
        );
    }

    #[test]
    fn a_custom_command_is_labeled_by_its_name_or_its_program() {
        let template = custom::Template::parse("my-ai {prompt}").unwrap();
        let named = Backend::Custom {
            name: " Helper ".into(),
            template: template.clone(),
            model: None,
        };
        let unnamed = Backend::Custom {
            name: "  ".into(),
            template,
            model: None,
        };
        assert_eq!(named.row_title("why is it"), "Ask Helper: “why is it”");
        assert_eq!(unnamed.row_title("why is it"), "Ask my-ai: “why is it”");
    }

    fn custom_backend(command: &str) -> Backend {
        Backend::Custom {
            name: String::new(),
            template: custom::Template::parse(command).unwrap(),
            model: None,
        }
    }

    fn try_it(command: &str) -> String {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(try_answer(
            custom_backend(command),
            std::time::Duration::from_secs(2),
        ))
    }

    #[test]
    fn checking_a_command_says_not_found_no_answer_or_works() {
        assert_eq!(
            try_it("/nonexistent/sextant-ai {prompt}"),
            "Not found: /nonexistent/sextant-ai is not installed or not on PATH."
        );
        assert_eq!(
            try_it("sh -c true {prompt}"),
            "No answer: sh ran but printed nothing."
        );
        assert_eq!(
            try_it("sh -c 'echo \"Error: no key\" >&2; exit 2' {prompt}"),
            "No answer: Error: no key"
        );
        assert_eq!(
            try_it("sh -c 'echo OK' {prompt}"),
            "Works: sh answered “OK”"
        );
        assert!(
            try_it("sh -c 'sleep 5' {prompt}").starts_with("No answer: sh did not finish within 2")
        );
    }
}
