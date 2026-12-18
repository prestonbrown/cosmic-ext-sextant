//! Ask AI: one-shot answers through an AI command-line tool the user already
//! has and is signed in to (Claude Code, Codex, Gemini). Sextant never reads
//! their credentials; it runs the tool and the tool authenticates itself.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

/// Steers every tool toward a launcher-sized answer.
pub const SYSTEM_PROMPT: &str = "You answer questions typed into a desktop launcher. \
Reply with the answer only, in plain text, as briefly as the question allows.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cli {
    Claude,
    Codex,
    Gemini,
}

impl Cli {
    pub const ALL: [Cli; 3] = [Cli::Claude, Cli::Codex, Cli::Gemini];

    pub fn program(self) -> &'static str {
        match self {
            Cli::Claude => "claude",
            Cli::Codex => "codex",
            Cli::Gemini => "gemini",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Cli::Claude => "Claude",
            Cli::Codex => "Codex",
            Cli::Gemini => "Gemini",
        }
    }

    /// The model used when settings name none: the fastest that answers well.
    pub fn default_model(self) -> Option<&'static str> {
        match self {
            // 1.5 s end to end for a short answer, against 2.4 s for Sonnet.
            Cli::Claude => Some("haiku"),
            Cli::Codex | Cli::Gemini => None,
        }
    }

    /// The command line for one question. Claude streams JSON events (see
    /// [`claude_text`]); the others print the answer as plain text.
    pub fn argv(self, prompt: &str, model: Option<&str>) -> Vec<String> {
        let mut v: Vec<String> = vec![self.program().into()];
        let model = model.or(self.default_model());
        match self {
            Cli::Claude => {
                v.extend(
                    [
                        "-p",
                        // No settings files: the user's hooks and plugins run for
                        // their own sessions, not for every launcher question.
                        "--setting-sources",
                        "",
                        "--tools",
                        "",
                        "--strict-mcp-config",
                        "--no-session-persistence",
                        "--system-prompt",
                        SYSTEM_PROMPT,
                        "--output-format",
                        "stream-json",
                        "--include-partial-messages",
                        "--verbose",
                    ]
                    .map(String::from),
                );
                if let Some(m) = model {
                    v.extend(["--model".into(), m.into()]);
                }
                // A question starting with "-" is still the question.
                v.extend(["--".into(), prompt.into()]);
            }
            Cli::Codex => {
                v.extend(["exec", "--skip-git-repo-check"].map(String::from));
                if let Some(m) = model {
                    v.extend(["--model".into(), m.into()]);
                }
                v.push(format!("{SYSTEM_PROMPT}\n\n{prompt}"));
            }
            Cli::Gemini => {
                if let Some(m) = model {
                    v.extend(["--model".into(), m.into()]);
                }
                v.extend(["-p".into(), format!("{SYSTEM_PROMPT}\n\n{prompt}")]);
            }
        }
        v
    }
}

/// The tools installed, in preference order.
pub fn installed() -> Vec<Cli> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    installed_in(&dirs)
}

pub fn installed_in(dirs: &[PathBuf]) -> Vec<Cli> {
    Cli::ALL
        .into_iter()
        .filter(|c| dirs.iter().any(|d| is_executable(&d.join(c.program()))))
        .collect()
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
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
pub async fn ask(
    cli: Cli,
    model: Option<String>,
    prompt: String,
    out: mpsc::UnboundedSender<Event>,
) {
    run(cli, cli.argv(&prompt, model.as_deref()), out).await
}

async fn run(cli: Cli, argv: Vec<String>, out: mpsc::UnboundedSender<Event>) {
    // A neutral folder, so no project instructions apply to the question.
    let cwd = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let child = tokio::process::Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            let _ = out.send(Event::Failed(format!(
                "could not start {}: {e}",
                cli.program()
            )));
            return;
        }
    };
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
        let event = match cli {
            Cli::Claude => match (claude_text(&line), claude_error(&line)) {
                (Some(t), _) => Event::Text(t),
                (None, Some(e)) => Event::Failed(e),
                _ => continue,
            },
            _ => Event::Text(if first { line } else { format!("\n{line}") }),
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
                format!("{} exited with {status:?}", cli.program())
            } else {
                last_error
            }));
        }
    }
}

/// The "Ask Claude" row: offered for any query of a few words' length when a
/// tool is installed. The app runs the question itself (see [`ask`]).
/// The tool Ask AI uses now; settings change it while the service runs.
pub type Tool = std::sync::Arc<std::sync::Mutex<Option<Cli>>>;

pub struct AskRow {
    cli: Tool,
    icon: cosmic::widget::icon::Handle,
}

impl AskRow {
    pub fn new(cli: Option<Cli>) -> AskRow {
        AskRow {
            cli: Tool::new(std::sync::Mutex::new(cli)),
            icon: cosmic::widget::icon::from_name("dialog-question")
                .size(32)
                .handle(),
        }
    }

    /// The handle settings changes the tool through.
    pub fn tool(&self) -> Tool {
        self.cli.clone()
    }
}

impl crate::providers::Provider for AskRow {
    fn id(&self) -> crate::providers::ProviderId {
        crate::providers::ProviderId::Ai
    }

    fn query(&mut self, query: &str) -> Vec<crate::providers::Item> {
        let q = query.trim();
        let Some(cli) = *self.cli.lock().unwrap() else {
            return Vec::new();
        };
        // One short word is a name being typed, not a question.
        if q.chars().count() < 4 {
            return Vec::new();
        }
        vec![crate::providers::Item {
            provider: crate::providers::ProviderId::Ai,
            key: format!("ask:{q}"),
            title: format!("Ask {}: “{q}”", cli.label()),
            subtitle: Some(format!(
                "Answers with {}; nothing is sent until you press Enter",
                cli.program()
            )),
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

    #[test]
    fn claude_runs_without_settings_tools_or_a_saved_session_and_streams() {
        let argv = Cli::Claude.argv("capital of France?", None);
        let has = |a: &str| argv.iter().any(|x| x == a);
        assert_eq!(argv[0], "claude");
        assert!(has("-p") && has("--no-session-persistence") && has("--strict-mcp-config"));
        let after = |flag: &str| argv[argv.iter().position(|x| x == flag).unwrap() + 1].clone();
        assert_eq!(after("--setting-sources"), "");
        assert_eq!(after("--tools"), "");
        assert_eq!(after("--output-format"), "stream-json");
        assert_eq!(after("--model"), "haiku");
        assert_eq!(argv.last().unwrap(), "capital of France?");
    }

    #[test]
    fn a_chosen_model_replaces_the_default() {
        let argv = Cli::Claude.argv("q", Some("opus"));
        let at = argv.iter().position(|x| x == "--model").unwrap();
        assert_eq!(argv[at + 1], "opus");
        assert_eq!(argv.iter().filter(|x| *x == "--model").count(), 1);
        assert!(!Cli::Gemini.argv("q", None).contains(&"--model".to_string()));
    }

    #[test]
    fn a_prompt_that_looks_like_a_flag_stays_the_prompt() {
        let argv = Cli::Claude.argv("--help me", None);
        let n = argv.len();
        assert_eq!(
            (argv[n - 2].as_str(), argv[n - 1].as_str()),
            ("--", "--help me")
        );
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
    fn the_ask_row_needs_a_tool_and_a_real_question() {
        use crate::providers::Provider;
        assert!(AskRow::new(None).query("what is a sextant").is_empty());
        let mut row = AskRow::new(Some(Cli::Claude));
        assert!(row.query("fir").is_empty());
        let item = row.query("  what is a sextant ").remove(0);
        assert_eq!(item.title, "Ask Claude: “what is a sextant”");
        assert_eq!(item.kind, crate::providers::Kind::Ask);
    }

    #[test]
    fn the_ask_row_follows_a_tool_change_and_hides_when_none() {
        use crate::providers::Provider;
        let mut row = AskRow::new(Some(Cli::Claude));
        let tool = row.tool();
        assert_eq!(
            row.query("what is a sextant")[0].title,
            "Ask Claude: “what is a sextant”"
        );
        *tool.lock().unwrap() = Some(Cli::Gemini);
        assert_eq!(
            row.query("what is a sextant")[0].title,
            "Ask Gemini: “what is a sextant”"
        );
        *tool.lock().unwrap() = None;
        assert!(row.query("what is a sextant").is_empty());
    }

    #[test]
    fn only_installed_tools_are_offered() {
        let dir = std::env::temp_dir().join(format!("sextant-ai-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        use std::os::unix::fs::PermissionsExt;
        for (name, mode) in [("gemini", 0o755), ("claude", 0o644)] {
            let p = dir.join(name);
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        let found = installed_in(std::slice::from_ref(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, vec![Cli::Gemini]);
    }

    fn events(cli: Cli, argv: &[&str]) -> Vec<Event> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        rt.block_on(run(cli, argv.iter().map(|s| s.to_string()).collect(), tx));
        let mut got = Vec::new();
        while let Ok(e) = rx.try_recv() {
            got.push(e);
        }
        got
    }

    #[test]
    fn a_tool_that_cannot_start_reports_it() {
        let got = events(Cli::Gemini, &["/nonexistent/gemini", "-p", "q"]);
        assert!(
            matches!(&got[..], [Event::Failed(m)] if m.contains("could not start gemini")),
            "{got:?}"
        );
    }

    #[test]
    fn plain_text_tools_stream_their_lines_then_finish() {
        let got = events(Cli::Codex, &["sh", "-c", "echo Paris; echo is the capital"]);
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
    fn a_tool_that_floods_stderr_still_answers() {
        // About 170 KB of log lines, far past a pipe's 64 KiB, then the answer.
        let script = "i=0; while [ $i -lt 4000 ]; do \
                      echo 'thinking about it, step by careful step' >&2; \
                      i=$((i+1)); done; echo Paris";
        let got = events(Cli::Codex, &["sh", "-c", script]);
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
            let argv = vec!["sh".into(), "-c".into(), script];
            let task = tokio::spawn(run(Cli::Codex, argv, tx));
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
        let got = events(Cli::Claude, &["sh", "-c", &script]);
        assert_eq!(got, [Event::Failed("Not logged in".into())]);
    }

    #[test]
    fn a_failing_tool_reports_its_last_error_line() {
        let got = events(
            Cli::Codex,
            &["sh", "-c", "echo 'Error: not signed in' >&2; exit 3"],
        );
        assert_eq!(got, [Event::Failed("Error: not signed in".into())]);
    }
}
