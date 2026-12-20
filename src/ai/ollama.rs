//! Local models through Ollama's HTTP API. Only 127.0.0.1 is ever contacted,
//! with no proxy, so nothing a question holds leaves the computer.

use std::io::{BufRead, BufReader};
use std::time::Duration;

use tokio::sync::mpsc::Sender;

use super::{Event, SYSTEM_PROMPT};

/// Where Ollama listens by default.
pub const BASE: &str = "http://127.0.0.1:11434";

/// A running Ollama answers the model list at once; waiting longer only
/// delays the settings window.
const LIST_TIMEOUT: Duration = Duration::from_millis(800);
/// The time a model gets to load and produce each part of its answer.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(180);

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        // Environment proxy settings must not carry loopback traffic elsewhere.
        .proxy(None)
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .build()
        .into()
}

/// The installed models' names, newest API first; empty when Ollama is not
/// running or has none. Blocks for at most [`LIST_TIMEOUT`].
pub fn models(base: &str) -> Vec<String> {
    let Ok(mut resp) = agent(LIST_TIMEOUT).get(format!("{base}/api/tags")).call() else {
        return Vec::new();
    };
    let Ok(body) = resp.body_mut().read_to_string() else {
        return Vec::new();
    };
    parse_models(&body)
}

pub fn parse_models(body: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    v.get("models")
        .and_then(|m| m.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|m| m.get("name")?.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// A model's name as shown to the user: without the ":latest" tag.
pub fn short_name(model: &str) -> &str {
    model.strip_suffix(":latest").unwrap_or(model)
}

/// What one line of the chat stream adds.
#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    Text(String),
    Done,
    Error(String),
    Nothing,
}

pub fn parse_line(line: &str) -> Line {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
        return Line::Nothing;
    };
    if let Some(e) = v.get("error").and_then(|e| e.as_str()) {
        return Line::Error(e.to_string());
    }
    if v.get("done").and_then(|d| d.as_bool()) == Some(true) {
        return Line::Done;
    }
    match v.pointer("/message/content").and_then(|c| c.as_str()) {
        Some(t) if !t.is_empty() => Line::Text(t.to_string()),
        _ => Line::Nothing,
    }
}

/// Asks `model` one question and sends the answer as it streams in. Blocks
/// until the answer ends or nobody is listening.
pub fn chat(base: &str, model: &str, prompt: &str, out: &Sender<Event>) {
    let body = serde_json::json!({
        "model": model,
        "stream": true,
        "messages": [
            {"role": "system", "content": SYSTEM_PROMPT},
            {"role": "user", "content": prompt},
        ],
    });
    let resp = agent(ANSWER_TIMEOUT)
        .post(format!("{base}/api/chat"))
        .header("content-type", "application/json")
        .send(body.to_string());
    let resp = match resp {
        Ok(r) => r,
        Err(_) => {
            let _ = out.blocking_send(Event::Failed(
                "Ollama is not running on this computer.".into(),
            ));
            return;
        }
    };
    let ok = resp.status().is_success();
    let reader = BufReader::new(resp.into_body().into_reader());
    let mut done = false;
    for line in reader.lines() {
        if out.is_closed() {
            return;
        }
        let Ok(line) = line else { break };
        let event = match parse_line(&line) {
            Line::Text(t) => Event::Text(t),
            Line::Error(e) => {
                let _ = out.blocking_send(Event::Failed(e));
                return;
            }
            Line::Done => {
                done = true;
                break;
            }
            Line::Nothing => continue,
        };
        if out.blocking_send(event).is_err() {
            return;
        }
    }
    let _ = out.blocking_send(match (done, ok) {
        (true, true) => Event::Finished,
        _ => Event::Failed("Ollama stopped before the answer was complete.".into()),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// A stand-in Ollama on a free loopback port. Answers each request with
    /// `respond(request_text) -> (status line, body)` and records requests.
    fn fake(
        respond: impl Fn(&str) -> (&'static str, String) + Send + 'static,
    ) -> (String, std::sync::mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { return };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                // Read the headers, then as much body as Content-Length says.
                loop {
                    let n = s.read(&mut chunk).unwrap_or(0);
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(split) = text.find("\r\n\r\n") {
                        let len = text[..split]
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        if buf.len() >= split + 4 + len {
                            break;
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }
                let request = String::from_utf8_lossy(&buf).to_string();
                let (status, body) = respond(&request);
                let _ = tx.send(request);
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (base, rx)
    }

    fn collect(base: &str, model: &str, prompt: &str) -> Vec<Event> {
        let (tx, mut rx) = tokio::sync::mpsc::channel(10_000);
        chat(base, model, prompt, &tx);
        let mut got = Vec::new();
        while let Ok(e) = rx.try_recv() {
            got.push(e);
        }
        got
    }

    #[test]
    fn models_are_listed_by_name_and_names_are_shortened() {
        let body = r#"{"models":[{"name":"llama3.2:latest","size":1},{"name":"qwen2.5:7b"}]}"#;
        assert_eq!(parse_models(body), ["llama3.2:latest", "qwen2.5:7b"]);
        assert_eq!(short_name("llama3.2:latest"), "llama3.2");
        assert_eq!(short_name("qwen2.5:7b"), "qwen2.5:7b");
        assert!(parse_models("{}").is_empty());
        assert!(parse_models("not json").is_empty());
    }

    #[test]
    fn the_model_list_comes_from_the_tags_endpoint() {
        let (base, seen) = fake(|_| ("200 OK", r#"{"models":[{"name":"tiny:latest"}]}"#.into()));
        assert_eq!(models(&base), ["tiny:latest"]);
        assert!(seen.recv().unwrap().starts_with("GET /api/tags "));
    }

    #[test]
    fn no_server_means_no_models() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        drop(l);
        assert!(models(&base).is_empty());
    }

    #[test]
    fn an_answer_streams_text_then_finishes_and_sends_the_model_and_question() {
        let body = concat!(
            r#"{"message":{"role":"assistant","content":"Pa"},"done":false}"#,
            "\n",
            r#"{"message":{"role":"assistant","content":"ris"},"done":false}"#,
            "\n",
            r#"{"message":{"role":"assistant","content":""},"done":true}"#,
            "\n",
        );
        let (base, seen) = fake(move |_| ("200 OK", body.into()));
        let got = collect(&base, "tiny:latest", "capital of France?");
        assert_eq!(
            got,
            [
                Event::Text("Pa".into()),
                Event::Text("ris".into()),
                Event::Finished
            ]
        );
        let request = seen.recv().unwrap();
        assert!(request.starts_with("POST /api/chat "), "{request}");
        let json: serde_json::Value =
            serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(json["model"], "tiny:latest");
        assert_eq!(json["stream"], true);
        assert_eq!(json["messages"][1]["role"], "user");
        assert_eq!(json["messages"][1]["content"], "capital of France?");
        assert_eq!(json["messages"][0]["role"], "system");
    }

    #[test]
    fn a_server_error_is_reported_in_its_own_words() {
        let (base, _) = fake(|_| {
            (
                "404 Not Found",
                r#"{"error":"model 'nope' not found"}"#.into(),
            )
        });
        let got = collect(&base, "nope", "q");
        assert_eq!(got, [Event::Failed("model 'nope' not found".into())]);
    }

    #[test]
    fn a_stream_that_ends_early_is_a_failure_not_a_finished_answer() {
        let (base, _) = fake(|_| {
            (
                "200 OK",
                "{\"message\":{\"content\":\"Pa\"},\"done\":false}\n".into(),
            )
        });
        let got = collect(&base, "m", "q");
        assert_eq!(got[0], Event::Text("Pa".into()));
        assert!(
            matches!(&got[1], Event::Failed(m) if m.contains("stopped")),
            "{got:?}"
        );
    }

    #[test]
    fn nothing_listening_says_ollama_is_not_running() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        drop(l);
        let got = collect(&base, "m", "q");
        assert_eq!(
            got,
            [Event::Failed(
                "Ollama is not running on this computer.".into()
            )]
        );
    }

    #[test]
    fn stream_lines_are_classified() {
        assert_eq!(
            parse_line(r#"{"message":{"content":"x"},"done":false}"#),
            Line::Text("x".into())
        );
        assert_eq!(
            parse_line(r#"{"message":{"content":""},"done":true}"#),
            Line::Done
        );
        assert_eq!(
            parse_line(r#"{"error":"boom"}"#),
            Line::Error("boom".into())
        );
        assert_eq!(parse_line("garbage"), Line::Nothing);
    }
}
