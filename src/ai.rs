//! Ask AI: one-shot answers from an AI command-line tool the user already has
//! and is signed in to, from a local model through Ollama, or from a command
//! the user wrote. Sextant never reads credentials; a tool authenticates itself,
//! and Ollama runs on this computer.

pub mod custom;
pub mod ollama;
pub mod tools;

#[cfg(test)]
mod behavior_tests;

use std::path::PathBuf;
use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

pub use tools::{Output, Tool};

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
        let mut found = Found::quick();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        let named = tools::installed_in(&dirs);
        let models = tokio::task::spawn_blocking(|| ollama::models(ollama::BASE));
        let mut confirmed = Vec::new();
        for tool in named.iter().filter(|t| t.signature.is_some()) {
            if tools::confirmed(tool).await {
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

/// What answers the question now, with its model already chosen.
#[derive(Debug, Clone, PartialEq)]
pub enum Backend {
    Tool {
        tool: &'static Tool,
        model: Option<String>,
    },
    /// A model Ollama has installed.
    Ollama { model: String },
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
                "Runs on this computer; nothing leaves it. Press Enter to ask".to_string()
            }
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
            Backend::Custom { template, .. } => template.program().to_string(),
        }
    }

    /// The process to run for a question; none for Ollama, which is asked over HTTP.
    fn run(&self, prompt: &str) -> Option<Run> {
        match self {
            Backend::Tool { tool, model } => Some(Run {
                argv: tool.argv(prompt, model.as_deref()),
                stdin: None,
                output: tool.output,
                name: tool.program.to_string(),
            }),
            Backend::Custom {
                template, model, ..
            } => {
                let c = template.command(prompt, model.as_deref());
                Some(Run {
                    argv: c.argv,
                    stdin: c.stdin,
                    output: Output::Plain,
                    name: template.program().to_string(),
                })
            }
            Backend::Ollama { .. } => None,
        }
    }
}

/// One process to run for one question.
struct Run {
    argv: Vec<String>,
    /// Text written to the process's standard input, then closed.
    stdin: Option<String>,
    output: Output,
    /// The program's name, for messages.
    name: String,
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
pub async fn ask(backend: Backend, prompt: String, out: mpsc::UnboundedSender<Event>) {
    match backend.run(&prompt) {
        Some(run) => run_process(run, out).await,
        None => {
            let Backend::Ollama { model } = backend else {
                return;
            };
            let _ = tokio::task::spawn_blocking(move || {
                ollama::chat(ollama::BASE, &model, &prompt, &out)
            })
            .await;
        }
    }
}

async fn run_process(run: Run, out: mpsc::UnboundedSender<Event>) {
    // A neutral folder, so no project instructions apply to the question.
    let cwd = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let child = tokio::process::Command::new(&run.argv[0])
        .args(&run.argv[1..])
        .current_dir(cwd)
        .stdin(if run.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            let _ = out.send(Event::Failed(format!("could not start {}: {e}", run.name)));
            return;
        }
    };
    if let (Some(text), Some(mut stdin)) = (run.stdin, child.stdin.take()) {
        // Written beside the read loop: a tool that answers before reading all of
        // its input must not stall on a full pipe. A closed pipe is not an error.
        tokio::spawn(async move {
            let _ = stdin.write_all(text.as_bytes()).await;
        });
    }
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return;
    };
    // Read stderr while the tool runs: a tool that logs there (Codex writes
    // its whole transcript) would otherwise fill the pipe and stall. The last
    // line becomes the error message.
    let errors = tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        let mut last = String::new();
        while let Ok(Some(line)) = lines.next_line().await {
            if !line.trim().is_empty() {
                last = line.trim().chars().take(300).collect();
            }
        }
        last
    });
    let mut lines = BufReader::new(stdout).lines();
    let mut first = true;
    let mut failed = false;
    loop {
        // Nobody listening any more (the answer was dismissed): returning
        // drops the child, and kill_on_drop stops the tool.
        let line = tokio::select! {
            line = lines.next_line() => line,
            _ = out.closed() => return,
        };
        let Ok(Some(line)) = line else { break };
        let event = match run.output {
            Output::ClaudeJson => match (claude_text(&line), claude_error(&line)) {
                (Some(t), _) => Event::Text(t),
                (None, Some(e)) => Event::Failed(e),
                _ => continue,
            },
            Output::Plain => Event::Text(if first { line } else { format!("\n{line}") }),
        };
        first = false;
        failed |= matches!(event, Event::Failed(_));
        if out.send(event).is_err() {
            return;
        }
    }
    let status = tokio::select! {
        status = child.wait() => status,
        _ = out.closed() => return,
    };
    let last_error = errors.await.unwrap_or_default();
    match status {
        Ok(s) if s.success() => {
            let _ = out.send(Event::Finished);
        }
        // The tool already said what went wrong; its exit status adds nothing.
        _ if failed => {}
        status => {
            let _ = out.send(Event::Failed(if last_error.is_empty() {
                format!("{} exited with {status:?}", run.name)
            } else {
                last_error
            }));
        }
    }
}

/// Whether `program` can be started: a path to an executable file, or a name
/// found in a `PATH` folder.
pub fn program_exists(program: &str) -> bool {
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
    if !program_exists(&program) {
        return format!("Not found: {program} is not installed or not on PATH.");
    }
    let (tx, mut rx) = mpsc::unbounded_channel();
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
            Some("Runs on this computer; nothing leaves it. Press Enter to ask")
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

    fn events(name: &str, output: Output, argv: &[&str], stdin: Option<&str>) -> Vec<Event> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let run = Run {
            argv: argv.iter().map(|s| s.to_string()).collect(),
            stdin: stdin.map(String::from),
            output,
            name: name.into(),
        };
        rt.block_on(run_process(run, tx));
        let mut got = Vec::new();
        while let Ok(e) = rx.try_recv() {
            got.push(e);
        }
        got
    }

    fn plain(argv: &[&str]) -> Vec<Event> {
        events("tool", Output::Plain, argv, None)
    }

    #[test]
    fn a_tool_that_cannot_start_reports_it() {
        let got = plain(&["/nonexistent/gemini", "-p", "q"]);
        assert!(
            matches!(&got[..], [Event::Failed(m)] if m.contains("could not start tool")),
            "{got:?}"
        );
    }

    #[test]
    fn plain_text_tools_stream_their_lines_then_finish() {
        let got = plain(&["sh", "-c", "echo Paris; echo is the capital"]);
        assert_eq!(
            got,
            [
                Event::Text("Paris".into()),
                Event::Text("\nis the capital".into()),
                Event::Finished
            ]
        );
    }

    #[test]
    fn a_question_without_a_placeholder_reaches_standard_input() {
        let got = events("cat", Output::Plain, &["cat"], Some("why is the sky blue"));
        assert_eq!(
            got,
            [Event::Text("why is the sky blue".into()), Event::Finished]
        );
    }

    #[test]
    fn a_tool_that_floods_stderr_still_answers() {
        // About 170 KB of log lines, far past a pipe's 64 KiB, then the answer.
        let script = "i=0; while [ $i -lt 4000 ]; do \
                      echo 'thinking about it, step by careful step' >&2; \
                      i=$((i+1)); done; echo Paris";
        let got = plain(&["sh", "-c", script]);
        assert_eq!(got, [Event::Text("Paris".into()), Event::Finished]);
    }

    #[test]
    fn a_dismissed_question_stops_the_tool() {
        use std::time::Duration;
        let pidfile =
            std::env::temp_dir().join(format!("sextant-ai-test-{}.pid", std::process::id()));
        let script = format!("echo $$ > {}; exec sleep 30", pidfile.display());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (tx, rx) = mpsc::unbounded_channel();
        rt.block_on(async {
            let run = Run {
                argv: vec!["sh".into(), "-c".into(), script],
                stdin: None,
                output: Output::Plain,
                name: "sh".into(),
            };
            let task = tokio::spawn(run_process(run, tx));
            for _ in 0..500 {
                if std::fs::read_to_string(&pidfile).is_ok_and(|s| s.ends_with('\n')) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            drop(rx);
            tokio::time::timeout(Duration::from_secs(5), task)
                .await
                .expect("the run ends once nobody listens")
                .unwrap();
        });
        let pid = std::fs::read_to_string(&pidfile).unwrap();
        std::fs::remove_file(&pidfile).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let stat =
            std::fs::read_to_string(format!("/proc/{}/stat", pid.trim())).unwrap_or_default();
        // Gone, or a zombie waiting for the reaper: either way, not running.
        assert!(
            stat.is_empty() || stat.contains(") Z "),
            "still running: {stat}"
        );
    }

    #[test]
    fn the_tools_own_error_is_kept_over_its_exit_status() {
        let failed =
            r#"{"type":"result","subtype":"error","is_error":true,"result":"Not logged in"}"#;
        let script = format!("echo '{failed}'; echo 'some log' >&2; exit 1");
        let got = events("claude", Output::ClaudeJson, &["sh", "-c", &script], None);
        assert_eq!(got, [Event::Failed("Not logged in".into())]);
    }

    #[test]
    fn a_failing_tool_reports_its_last_error_line() {
        let got = plain(&["sh", "-c", "echo 'Error: not signed in' >&2; exit 3"]);
        assert_eq!(got, [Event::Failed("Error: not signed in".into())]);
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
