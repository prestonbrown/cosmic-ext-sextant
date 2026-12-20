//! Running a command-line tool for one question: its answer as events, one
//! reader for its output, and an end to its whole process group on every way
//! out.

use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use super::group::Group;
use super::lines::{LineSplitter, Piece, strip_terminal_codes};
use super::tools::Output;
use super::workdir::Workdir;
use super::{Event, claude_error, claude_text};

/// The most answer text taken from a tool; a tool past it is stopped.
pub const ANSWER_LIMIT: usize = 256 * 1024;
/// The most output of any kind read from a tool's standard output.
const OUTPUT_LIMIT: usize = 8 * 1024 * 1024;
/// How long the pipes get to drain once the tool has exited. A helper the tool
/// left behind may still hold them.
const PIPE_GRACE: Duration = Duration::from_millis(200);
/// Pieces waiting for the consumer, per tool.
const QUEUE: usize = 64;

/// One process to run for one question.
pub struct Run {
    pub argv: Vec<String>,
    /// Text written to the process's standard input, then closed.
    pub stdin: Option<String>,
    /// Environment variables the process does not inherit.
    pub env_remove: &'static [&'static str],
    pub output: Output,
    /// The program's name, for messages.
    pub name: String,
}

struct Chunk {
    from_stderr: bool,
    piece: Piece,
}

/// Reads a pipe in chunks and passes its lines on. A full queue stops the
/// reading, which stops the tool, instead of growing memory.
async fn read_pipe<R: AsyncRead + Unpin>(mut pipe: R, from_stderr: bool, tx: mpsc::Sender<Chunk>) {
    let mut splitter = LineSplitter::default();
    let mut buf = vec![0u8; 8192];
    loop {
        let n = match pipe.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        for piece in splitter.push(&buf[..n]) {
            if tx.send(Chunk { from_stderr, piece }).await.is_err() {
                return;
            }
        }
    }
    if let Some(piece) = splitter.finish() {
        let _ = tx.send(Chunk { from_stderr, piece }).await;
    }
}

/// What the answer has become so far, and how a line adds to it.
struct Answer<'a> {
    output: Output,
    out: &'a mpsc::Sender<Event>,
    /// The previous line was complete, so the next text starts a new line.
    after_break: bool,
    any_text: bool,
    failed: bool,
    text_bytes: usize,
    raw_bytes: usize,
    last_error: String,
}

enum Flow {
    Go,
    Stop,
}

impl Answer<'_> {
    async fn take(&mut self, chunk: Chunk) -> Flow {
        let Chunk { from_stderr, piece } = chunk;
        if from_stderr {
            let line = strip_terminal_codes(piece.text.trim());
            if !line.trim().is_empty() {
                self.last_error = line.trim().chars().take(300).collect();
            }
            return Flow::Go;
        }
        self.raw_bytes += piece.text.len();
        if self.raw_bytes > OUTPUT_LIMIT {
            return self.too_long().await;
        }
        let event = match self.output {
            Output::ClaudeJson => {
                if !piece.ends_line {
                    return Flow::Go;
                }
                match (claude_text(&piece.text), claude_error(&piece.text)) {
                    (Some(t), _) => Event::Text(strip_terminal_codes(&t)),
                    (None, Some(e)) => {
                        self.failed = true;
                        Event::Failed(strip_terminal_codes(&e))
                    }
                    _ => return Flow::Go,
                }
            }
            Output::Plain => {
                let line = strip_terminal_codes(&piece.text);
                let lead = if self.after_break && self.any_text {
                    "\n"
                } else {
                    ""
                };
                self.after_break = piece.ends_line;
                self.any_text = true;
                Event::Text(format!("{lead}{line}"))
            }
        };
        if let Event::Text(t) = &event {
            self.text_bytes += t.len();
            if self.text_bytes > ANSWER_LIMIT {
                return self.too_long().await;
            }
        }
        match self.out.send(event).await {
            Ok(()) => Flow::Go,
            Err(_) => Flow::Stop,
        }
    }

    async fn too_long(&mut self) -> Flow {
        self.failed = true;
        let _ = self
            .out
            .send(Event::Failed("The answer was too long.".into()))
            .await;
        Flow::Stop
    }
}

/// The message for a command that could not start.
fn start_error(name: &str, e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(libc::E2BIG) => format!("The question is too long for {name}."),
        _ if e.kind() == std::io::ErrorKind::InvalidInput => {
            format!("The question has a character {name} cannot take.")
        }
        _ => format!("could not start {name}: {e}"),
    }
}

/// Runs the tool in `dir` and sends its answer as it arrives. Ends the tool's
/// process group when the answer is done, dismissed or too long, and when this
/// future is dropped.
pub async fn run_process(run: Run, dir: Workdir, out: mpsc::Sender<Event>) {
    let mut command = tokio::process::Command::new(&run.argv[0]);
    for var in run.env_remove {
        command.env_remove(var);
    }
    let spawned = command
        .args(&run.argv[1..])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .stdin(if run.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            let _ = out.send(Event::Failed(start_error(&run.name, &e))).await;
            return;
        }
    };
    let _group = child.id().and_then(Group::new);
    let stdin_task = match (run.stdin, child.stdin.take()) {
        // Written beside the read loop: a tool that answers before reading all of
        // its input must not stall on a full pipe. A closed pipe is not an error.
        (Some(text), Some(mut stdin)) => Some(tokio::spawn(async move {
            let _ = stdin.write_all(text.as_bytes()).await;
        })),
        _ => None,
    };
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return;
    };
    let (tx, mut rx) = mpsc::channel::<Chunk>(QUEUE);
    // Stderr is read while the tool runs: a tool that logs there (Codex writes
    // its whole transcript) would otherwise fill the pipe and stall. Its last
    // line becomes the error message.
    let readers = [
        tokio::spawn(read_pipe(stdout, false, tx.clone())),
        tokio::spawn(read_pipe(stderr, true, tx)),
    ];
    let mut answer = Answer {
        output: run.output,
        out: &out,
        after_break: false,
        any_text: false,
        failed: false,
        text_bytes: 0,
        raw_bytes: 0,
        last_error: String::new(),
    };
    let mut pipes_open = true;
    let status = loop {
        tokio::select! {
            _ = out.closed() => break None,
            status = child.wait() => break Some(status),
            chunk = rx.recv(), if pipes_open => match chunk {
                Some(c) => if let Flow::Stop = answer.take(c).await { break None },
                None => pipes_open = false,
            },
        }
    };
    let Some(status) = status else {
        finish(readers, stdin_task);
        return;
    };
    if pipes_open {
        let drain = async {
            while let Some(c) = rx.recv().await {
                if let Flow::Stop = answer.take(c).await {
                    return false;
                }
            }
            true
        };
        let go_on = tokio::select! {
            _ = out.closed() => false,
            r = tokio::time::timeout(PIPE_GRACE, drain) => r.unwrap_or(true),
        };
        if !go_on {
            finish(readers, stdin_task);
            return;
        }
    }
    finish(readers, stdin_task);
    match status {
        Ok(s) if s.success() && !answer.failed => {
            let _ = out.send(Event::Finished).await;
        }
        // The tool already said what went wrong; its exit status adds nothing.
        _ if answer.failed => {}
        status => {
            let message = if answer.last_error.is_empty() {
                format!("{} exited with {status:?}", run.name)
            } else {
                answer.last_error
            };
            let _ = out.send(Event::Failed(message)).await;
        }
    }
}

fn finish(readers: [tokio::task::JoinHandle<()>; 2], stdin: Option<tokio::task::JoinHandle<()>>) {
    for r in readers {
        r.abort();
    }
    if let Some(s) = stdin {
        s.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> Workdir {
        Workdir::create_in(
            &std::env::temp_dir().join(format!("sextant-ai-run-{}", std::process::id())),
        )
        .unwrap()
    }

    fn events(name: &str, output: Output, argv: &[&str], stdin: Option<&str>) -> Vec<Event> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (tx, mut rx) = mpsc::channel(10_000);
        let run = Run {
            argv: argv.iter().map(|s| s.to_string()).collect(),
            stdin: stdin.map(String::from),
            env_remove: &[],
            output,
            name: name.into(),
        };
        rt.block_on(run_process(run, dir(), tx));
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
    fn a_tool_runs_in_the_given_folder_which_is_empty_and_private() {
        let wd = dir();
        let path = wd.path().to_string_lossy().into_owned();
        let (tx, mut rx) = mpsc::channel(100);
        let run = Run {
            argv: ["sh", "-c", "pwd; ls -A | wc -l; stat -c %a ."]
                .map(String::from)
                .to_vec(),
            stdin: None,
            env_remove: &[],
            output: Output::Plain,
            name: "sh".into(),
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(run_process(run, wd, tx));
        let mut text = String::new();
        while let Ok(Event::Text(t)) = rx.try_recv() {
            text.push_str(&t);
        }
        assert_eq!(text, format!("{path}\n0\n700"));
    }

    #[test]
    fn a_variable_the_tool_must_not_inherit_is_removed() {
        let run = Run {
            argv: ["sh", "-c", "echo \"[${HOME}]\""]
                .map(String::from)
                .to_vec(),
            stdin: None,
            env_remove: &["HOME"],
            output: Output::Plain,
            name: "sh".into(),
        };
        let (tx, mut rx) = mpsc::channel(100);
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(run_process(run, dir(), tx));
        assert_eq!(rx.try_recv().unwrap(), Event::Text("[]".into()));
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
        let (tx, rx) = mpsc::channel(10_000);
        rt.block_on(async {
            let run = Run {
                argv: vec!["sh".into(), "-c".into(), script],
                stdin: None,
                env_remove: &[],
                output: Output::Plain,
                name: "sh".into(),
            };
            let task = tokio::spawn(run_process(run, dir(), tx));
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
}
