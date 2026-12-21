//! Ask AI through a web API directly: an OpenAI-compatible chat endpoint or
//! Anthropic's Messages API, with the key from the keyring. The answer streams
//! in as server-sent events and goes through the same [`Event`]s as every other
//! backend.
//!
//! Only `https://` is used for a remote address; plain `http://` is accepted
//! for this computer alone. Redirects are never followed, so a key is never
//! carried to another host. Messages shown to the user never repeat what the
//! server said, so a server that echoes a key cannot print it.

use std::io::Read;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::Sender;

use super::keyring::{Key, Keyring, KeyringError};
use super::lines::{LineSplitter, strip_terminal_codes};
use super::process::ANSWER_LIMIT;
use super::{Event, SYSTEM_PROMPT};

/// The most time the API gets to connect, think and send each next part. A
/// model that reasons first may be quiet for a while.
const IDLE: Duration = Duration::from_secs(120);
/// How often a waiting reader checks whether the question was dismissed.
const POLL: Duration = Duration::from_millis(100);
/// The longest a keyring call gets.
const KEYRING_WAIT: Duration = Duration::from_secs(15);
/// Anthropic's API version header.
const ANTHROPIC_VERSION: &str = "2023-06-01";
/// The answer length asked of Anthropic, which requires one. A launcher answer is short.
const MAX_TOKENS: u32 = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Kind {
    /// `POST {address}/chat/completions` with a bearer key.
    #[default]
    OpenAi,
    /// `POST {address}/v1/messages` with an `x-api-key` header.
    Anthropic,
}

impl Kind {
    pub const ALL: [Kind; 2] = [Kind::OpenAi, Kind::Anthropic];

    pub fn label(self) -> &'static str {
        match self {
            Kind::OpenAi => "OpenAI-compatible",
            Kind::Anthropic => "Anthropic",
        }
    }

    /// The grayed hint in an empty address box.
    pub fn address_hint(self) -> &'static str {
        match self {
            Kind::OpenAi => "https://api.openai.com/v1",
            Kind::Anthropic => "https://api.anthropic.com",
        }
    }

    /// The name stored in the settings.
    pub fn id(self) -> &'static str {
        match self {
            Kind::OpenAi => "openai",
            Kind::Anthropic => "anthropic",
        }
    }

    pub fn from_id(id: &str) -> Kind {
        if id == "anthropic" {
            Kind::Anthropic
        } else {
            Kind::OpenAi
        }
    }
}

/// Where and what to ask. The key is not part of it: it is read from the
/// keyring for each question and never held, printed or compared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Api {
    pub kind: Kind,
    pub address: String,
    pub model: String,
}

/// A parsed address: scheme, `host` or `host:port`, and the path without a final slash.
#[derive(Debug, PartialEq, Eq)]
struct Address {
    https: bool,
    host: String,
    path: String,
}

const BAD_ADDRESS: &str =
    "The API address is not valid. Use https://, or http:// for this computer.";

fn is_loopback(host: &str) -> bool {
    let name = if host.starts_with('[') {
        host.split_once("]:")
            .map_or(host, |(h, _)| h.trim_end_matches(']'))
    } else {
        host.rsplit_once(':').map_or(host, |(h, _)| h)
    };
    let name = name.trim_matches(['[', ']']);
    name == "localhost"
        || name
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn parse_address(text: &str) -> Result<Address, String> {
    let text = text.trim();
    let (https, rest) = match (text.strip_prefix("https://"), text.strip_prefix("http://")) {
        (Some(r), _) => (true, r),
        (None, Some(r)) => (false, r),
        _ => return Err(BAD_ADDRESS.into()),
    };
    let (authority, path) = match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, ""),
    };
    let bad = authority.is_empty()
        || authority.contains('@')
        || text.chars().any(|c| c.is_whitespace() || c.is_control())
        || path.contains(['?', '#']);
    if bad {
        return Err(BAD_ADDRESS.into());
    }
    let host = authority.to_ascii_lowercase();
    if !https && !is_loopback(&host) {
        return Err(
            "The API address must start with https:// (http:// works only for this computer)."
                .into(),
        );
    }
    Ok(Address {
        https,
        host,
        path: path.trim_end_matches('/').to_string(),
    })
}

impl Api {
    /// `host` or `host:port` of the address; the name keys are saved under.
    pub fn host(&self) -> Option<String> {
        parse_address(&self.address).ok().map(|a| a.host)
    }

    /// The URL questions are sent to, or why the address cannot be used.
    pub fn endpoint(&self) -> Result<String, String> {
        let a = parse_address(&self.address)?;
        let scheme = if a.https { "https" } else { "http" };
        let versioned = if a.path.is_empty() {
            "/v1".to_string()
        } else {
            a.path.clone()
        };
        let path = match self.kind {
            Kind::OpenAi => format!("{versioned}/chat/completions"),
            Kind::Anthropic => {
                let base = if a.path.ends_with("/v1") {
                    a.path.clone()
                } else {
                    format!("{}/v1", a.path)
                };
                format!("{base}/messages")
            }
        };
        Ok(format!("{scheme}://{}{path}", a.host))
    }

    fn body(&self, prompt: &str) -> serde_json::Value {
        match self.kind {
            Kind::OpenAi => serde_json::json!({
                "model": self.model,
                "stream": true,
                "messages": [
                    {"role": "system", "content": SYSTEM_PROMPT},
                    {"role": "user", "content": prompt},
                ],
            }),
            Kind::Anthropic => serde_json::json!({
                "model": self.model,
                "stream": true,
                "max_tokens": MAX_TOKENS,
                "system": SYSTEM_PROMPT,
                "messages": [{"role": "user", "content": prompt}],
            }),
        }
    }

    /// The header names and values that carry the key and version.
    fn headers(&self, key: &Key) -> Vec<(&'static str, String)> {
        match self.kind {
            Kind::OpenAi => vec![("Authorization", format!("Bearer {}", key.expose()))],
            Kind::Anthropic => vec![
                ("x-api-key", key.expose().to_string()),
                ("anthropic-version", ANTHROPIC_VERSION.to_string()),
            ],
        }
    }
}

/// The one line shown for an HTTP status that is not a success.
pub fn status_message(status: u16) -> String {
    match status {
        401 | 403 => "The API did not accept the key. Check it in Settings.".into(),
        404 => "The API did not find that address or model. Check both in Settings.".into(),
        429 => "The API says there are too many requests or the quota is used up. Try again later."
            .into(),
        400 | 422 => {
            "The API did not accept the question. Check the model name in Settings.".into()
        }
        300..=399 => "The API address redirects elsewhere. Use the address it redirects to.".into(),
        408 | 500..=599 => format!("The API had a problem (status {status}). Try again later."),
        _ => format!("The API answered with status {status}."),
    }
}

/// The line shown when the keyring cannot give the key.
pub fn missing_key_message(host: &str) -> String {
    format!("No API key is saved for {host}. Add it in Settings.")
}

/// What one server-sent line adds to the answer.
#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    Text(String),
    /// The answer is complete.
    Done,
    Error(String),
    Nothing,
}

/// Reads one line of the event stream. Only `data:` lines matter: the JSON
/// holds its own type.
pub fn parse_line(kind: Kind, line: &str) -> Line {
    let Some(data) = line.strip_prefix("data:") else {
        return Line::Nothing;
    };
    let data = data.trim();
    if data == "[DONE]" {
        return Line::Done;
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(data) else {
        return Line::Nothing;
    };
    match kind {
        Kind::OpenAi => {
            if v.get("error").is_some() {
                return Line::Error("The API reported an error while answering.".into());
            }
            let choice = v.pointer("/choices/0");
            if let Some(t) = choice
                .and_then(|c| c.pointer("/delta/content"))
                .and_then(|t| t.as_str())
                .filter(|t| !t.is_empty())
            {
                return Line::Text(t.to_string());
            }
            match choice.and_then(|c| c.get("finish_reason")) {
                Some(r) if !r.is_null() => Line::Done,
                _ => Line::Nothing,
            }
        }
        Kind::Anthropic => match v.get("type").and_then(|t| t.as_str()) {
            Some("content_block_delta") => {
                match v.pointer("/delta/text").and_then(|t| t.as_str()) {
                    Some(t) if !t.is_empty() => Line::Text(t.to_string()),
                    _ => Line::Nothing,
                }
            }
            Some("message_stop") => Line::Done,
            Some("error") => Line::Error(
                match v.pointer("/error/type").and_then(|t| t.as_str()) {
                    Some("overloaded_error") => "The API is overloaded. Try again later.",
                    Some("rate_limit_error") => {
                        "The API says there are too many requests. Try again later."
                    }
                    Some("authentication_error" | "permission_error") => {
                        "The API did not accept the key. Check it in Settings."
                    }
                    _ => "The API reported an error while answering.",
                }
                .into(),
            ),
            _ => Line::Nothing,
        },
    }
}

/// What the request thread reports to the waiting one.
enum Part {
    Status(u16),
    Data(Vec<u8>),
    End,
    Failed(Failure),
}

enum Failure {
    NotFound,
    Connect,
    Timeout,
    Secure,
    Other,
}

fn failure_of(e: &ureq::Error) -> Failure {
    match e {
        ureq::Error::HostNotFound => Failure::NotFound,
        ureq::Error::ConnectionFailed | ureq::Error::Io(_) => Failure::Connect,
        ureq::Error::Timeout(_) => Failure::Timeout,
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => Failure::Secure,
        _ => Failure::Other,
    }
}

fn failure_message(f: &Failure, host: &str) -> String {
    match f {
        Failure::NotFound => format!("Could not find {host}. Check the address and the network."),
        Failure::Connect => {
            format!("Could not connect to {host}. Check the address and the network.")
        }
        Failure::Timeout => format!("{host} stopped answering."),
        Failure::Secure => format!("Could not make a secure connection to {host}."),
        Failure::Other => format!("The request to {host} failed."),
    }
}

/// Sends the request on its own thread, which may block on the network, and
/// reports what comes back. The thread ends when the connection does.
fn request(
    url: String,
    body: String,
    headers: Vec<(&'static str, String)>,
    loopback: bool,
    tx: std::sync::mpsc::Sender<Part>,
) {
    let mut config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_global(Some(Duration::from_secs(20 * 60)));
    if loopback {
        config = config.proxy(None);
    }
    let agent: ureq::Agent = config.build().into();
    let mut req = agent.post(&url).header("Content-Type", "application/json");
    for (k, v) in &headers {
        req = req.header(*k, v);
    }
    let response = match req.send(body) {
        Ok(r) => r,
        Err(e) => {
            let _ = tx.send(Part::Failed(failure_of(&e)));
            return;
        }
    };
    let status = response.status().as_u16();
    if tx.send(Part::Status(status)).is_err() || !(200..300).contains(&status) {
        return;
    }
    let mut reader = response.into_body().into_reader();
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => {
                let _ = tx.send(Part::End);
                return;
            }
            Ok(n) => {
                if tx.send(Part::Data(buf[..n].to_vec())).is_err() {
                    return;
                }
            }
            Err(_) => {
                let _ = tx.send(Part::Failed(Failure::Other));
                return;
            }
        }
    }
}

fn fail(out: &Sender<Event>, message: String) {
    let _ = out.blocking_send(Event::Failed(message));
}

/// Looks the key up with a time limit; the keyring may be waiting on a person.
fn find_key(keyring: &dyn Keyring, host: &str) -> Result<Key, String> {
    let found = std::thread::scope(|scope| {
        let (tx, rx) = channel();
        scope.spawn(move || {
            let _ = tx.send(keyring.get(host));
        });
        rx.recv_timeout(KEYRING_WAIT)
            .unwrap_or(Err(KeyringError::Failed("timed out".into())))
    });
    match found {
        Ok(Some(key)) => Ok(key),
        Ok(None) => Err(missing_key_message(host)),
        Err(e) => Err(e.message()),
    }
}

/// Asks the API one question and sends the answer as it streams in. Blocks
/// until the answer ends or nobody is listening, noticing the latter within a
/// tenth of a second.
pub fn ask(api: &Api, keyring: &dyn Keyring, prompt: &str, out: &Sender<Event>) {
    ask_within(api, keyring, prompt, out, IDLE);
}

fn ask_within(api: &Api, keyring: &dyn Keyring, prompt: &str, out: &Sender<Event>, idle: Duration) {
    let (url, host) = match (api.endpoint(), api.host()) {
        (Ok(u), Some(h)) => (u, h),
        (Err(e), _) => return fail(out, e),
        _ => return fail(out, BAD_ADDRESS.into()),
    };
    if api.model.trim().is_empty() {
        return fail(out, "No model name is set. Add one in Settings.".into());
    }
    let key = match find_key(keyring, &host) {
        Ok(k) => k,
        Err(m) => return fail(out, m),
    };
    let (tx, rx) = channel();
    let (body, headers, loopback) = (
        api.body(prompt).to_string(),
        api.headers(&key),
        is_loopback(&host),
    );
    drop(key);
    std::thread::spawn(move || request(url, body, headers, loopback, tx));

    let mut splitter = LineSplitter::default();
    let mut text_bytes = 0usize;
    let mut done = false;
    let mut last = Instant::now();
    let mut status = None;
    loop {
        let part = match rx.recv_timeout(POLL) {
            Ok(p) => p,
            Err(RecvTimeoutError::Timeout) => {
                if out.is_closed() {
                    return;
                }
                if last.elapsed() > idle {
                    return fail(out, format!("{host} stopped answering."));
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => {
                return fail(out, failure_message(&Failure::Other, &host));
            }
        };
        last = Instant::now();
        match part {
            Part::Status(s) => {
                if !(200..300).contains(&s) {
                    return fail(out, status_message(s));
                }
                status = Some(s);
            }
            Part::Failed(f) => return fail(out, failure_message(&f, &host)),
            Part::End => break,
            Part::Data(bytes) => {
                for piece in splitter.push(&bytes) {
                    if !piece.ends_line {
                        continue;
                    }
                    match handle(api.kind, &piece.text, out, &mut text_bytes) {
                        Flow::Go => {}
                        Flow::Done => done = true,
                        Flow::Stop => return,
                    }
                }
            }
        }
    }
    if let Some(last) = splitter.finish() {
        match handle(api.kind, &last.text, out, &mut text_bytes) {
            Flow::Done => done = true,
            Flow::Stop => return,
            Flow::Go => {}
        }
    }
    if status.is_some() && done {
        let _ = out.blocking_send(Event::Finished);
    } else {
        fail(
            out,
            "The API stopped before the answer was complete.".into(),
        );
    }
}

enum Flow {
    Go,
    Done,
    Stop,
}

fn handle(kind: Kind, line: &str, out: &Sender<Event>, text_bytes: &mut usize) -> Flow {
    match parse_line(kind, line.trim_end_matches('\r')) {
        Line::Text(t) => {
            *text_bytes += t.len();
            if *text_bytes > ANSWER_LIMIT {
                fail(out, "The answer was too long.".into());
                return Flow::Stop;
            }
            if out
                .blocking_send(Event::Text(strip_terminal_codes(&t)))
                .is_err()
            {
                return Flow::Stop;
            }
            Flow::Go
        }
        Line::Error(m) => {
            fail(out, m);
            Flow::Stop
        }
        Line::Done => Flow::Done,
        Line::Nothing => Flow::Go,
    }
}

#[cfg(test)]
mod tests {
    use super::super::fake_api::{Reply, serve};
    use super::super::keyring::MemoryKeyring;
    use super::*;

    fn api(kind: Kind, address: &str) -> Api {
        Api {
            kind,
            address: address.into(),
            model: "test-model".into(),
        }
    }

    /// Everything one question sends, in order, and the host it went to.
    fn run(api: &Api, keyring: &dyn Keyring, prompt: &str) -> Vec<Event> {
        let (tx, mut rx) = tokio::sync::mpsc::channel(10_000);
        ask(api, keyring, prompt, &tx);
        let mut got = Vec::new();
        while let Ok(e) = rx.try_recv() {
            got.push(e);
        }
        got
    }

    fn host_of(base: &str) -> String {
        base.trim_start_matches("http://").to_string()
    }

    fn keyed(base: &str) -> MemoryKeyring {
        let k = MemoryKeyring::default();
        k.set(&host_of(base), &Key::new("sk-test-123").unwrap())
            .unwrap();
        k
    }

    fn failed(events: &[Event]) -> String {
        match events.last() {
            Some(Event::Failed(m)) => m.clone(),
            other => panic!("expected a failure, got {other:?} in {events:?}"),
        }
    }

    #[test]
    fn addresses_become_the_endpoint_of_their_api() {
        let cases = [
            (
                Kind::OpenAi,
                "https://api.openai.com/v1",
                "https://api.openai.com/v1/chat/completions",
            ),
            (
                Kind::OpenAi,
                "https://api.openai.com",
                "https://api.openai.com/v1/chat/completions",
            ),
            (
                Kind::OpenAi,
                " https://Example.test/api/v2/ ",
                "https://example.test/api/v2/chat/completions",
            ),
            (
                Kind::OpenAi,
                "http://localhost:11434/v1/",
                "http://localhost:11434/v1/chat/completions",
            ),
            (
                Kind::OpenAi,
                "http://127.0.0.1:8080",
                "http://127.0.0.1:8080/v1/chat/completions",
            ),
            (
                Kind::OpenAi,
                "http://[::1]:8080/v1",
                "http://[::1]:8080/v1/chat/completions",
            ),
            (
                Kind::Anthropic,
                "https://api.anthropic.com",
                "https://api.anthropic.com/v1/messages",
            ),
            (
                Kind::Anthropic,
                "https://api.anthropic.com/v1",
                "https://api.anthropic.com/v1/messages",
            ),
            (
                Kind::Anthropic,
                "https://gw.example.test/claude",
                "https://gw.example.test/claude/v1/messages",
            ),
        ];
        for (kind, address, want) in cases {
            assert_eq!(
                api(kind, address).endpoint().as_deref(),
                Ok(want),
                "{address}"
            );
        }
    }

    #[test]
    fn addresses_that_could_leak_a_key_or_are_not_addresses_are_refused() {
        for address in [
            "",
            "https://",
            "api.openai.com/v1",
            "ftp://api.example.test",
            "http://api.example.test/v1",
            "http://127.evil.test/v1",
            "http://localhost.evil.test/v1",
            "https://user:pw@api.example.test/v1",
            "https://api.example test/v1",
            "https://api.example.test/v1?key=abc",
        ] {
            assert!(api(Kind::OpenAi, address).endpoint().is_err(), "{address}");
            assert_eq!(api(Kind::OpenAi, address).host(), None, "{address}");
        }
        assert_eq!(
            api(Kind::OpenAi, "https://Api.Example.test:8443/v1")
                .host()
                .as_deref(),
            Some("api.example.test:8443")
        );
    }

    #[test]
    fn openai_lines_give_text_then_done() {
        let l = |s: &str| parse_line(Kind::OpenAi, s);
        assert_eq!(
            l(r#"data: {"choices":[{"delta":{"content":"Hi"},"finish_reason":null}]}"#),
            Line::Text("Hi".into())
        );
        assert_eq!(
            l(r#"data:{"choices":[{"delta":{"content":"No space"}}]}"#),
            Line::Text("No space".into())
        );
        assert_eq!(
            l(
                r#"data: {"choices":[{"delta":{"role":"assistant","content":""},"finish_reason":null}]}"#
            ),
            Line::Nothing
        );
        assert_eq!(
            l(r#"data: {"choices":[{"delta":{},"finish_reason":"stop"}]}"#),
            Line::Done
        );
        assert_eq!(l("data: [DONE]"), Line::Done);
        assert_eq!(l(": keep-alive"), Line::Nothing);
        assert_eq!(l("event: ping"), Line::Nothing);
        assert_eq!(l("data: not json"), Line::Nothing);
        assert_eq!(
            l(r#"data: {"error":{"message":"sk-test-123 is wrong"}}"#),
            Line::Error("The API reported an error while answering.".into())
        );
    }

    #[test]
    fn anthropic_lines_give_text_then_done() {
        let l = |s: &str| parse_line(Kind::Anthropic, s);
        assert_eq!(
            l(
                r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hi"}}"#
            ),
            Line::Text("Hi".into())
        );
        assert_eq!(
            l(
                r#"data: {"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":"{"}}"#
            ),
            Line::Nothing
        );
        assert_eq!(
            l(r#"data: {"type":"message_start","message":{}}"#),
            Line::Nothing
        );
        assert_eq!(l(r#"data: {"type":"message_stop"}"#), Line::Done);
        assert_eq!(l("event: message_stop"), Line::Nothing);
        assert_eq!(
            l(
                r#"data: {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#
            ),
            Line::Error("The API is overloaded. Try again later.".into())
        );
        assert_eq!(
            l(r#"data: {"type":"error","error":{"type":"rate_limit_error","message":"x"}}"#),
            Line::Error("The API says there are too many requests. Try again later.".into())
        );
    }

    #[test]
    fn each_status_has_its_own_plain_line() {
        assert_eq!(
            status_message(401),
            "The API did not accept the key. Check it in Settings."
        );
        assert_eq!(status_message(403), status_message(401));
        assert_eq!(
            status_message(404),
            "The API did not find that address or model. Check both in Settings."
        );
        assert_eq!(
            status_message(429),
            "The API says there are too many requests or the quota is used up. Try again later."
        );
        assert_eq!(
            status_message(400),
            "The API did not accept the question. Check the model name in Settings."
        );
        assert_eq!(
            status_message(503),
            "The API had a problem (status 503). Try again later."
        );
        assert_eq!(
            status_message(302),
            "The API address redirects elsewhere. Use the address it redirects to."
        );
        assert_eq!(status_message(418), "The API answered with status 418.");
    }

    #[test]
    fn an_openai_answer_streams_and_the_request_carries_the_key_only_in_its_header() {
        let server = serve(Reply::ok(&[
            "data: {\"choices\":[{\"delta\":{\"content\":\"Pa\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"ris\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
        ]));
        let got = run(
            &api(Kind::OpenAi, &server.base),
            &keyed(&server.base),
            "capital of France?",
        );
        assert_eq!(
            got,
            [
                Event::Text("Pa".into()),
                Event::Text("ris".into()),
                Event::Finished
            ]
        );
        let seen = server.seen.recv().unwrap();
        assert_eq!(seen.request_line(), "POST /v1/chat/completions HTTP/1.1");
        assert_eq!(
            seen.header("authorization").as_deref(),
            Some("Bearer sk-test-123")
        );
        assert_eq!(seen.header("x-api-key"), None);
        let body: serde_json::Value = serde_json::from_str(&seen.body).unwrap();
        assert_eq!(body["model"], "test-model");
        assert_eq!(body["stream"], true);
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["role"], "user");
        assert_eq!(body["messages"][1]["content"], "capital of France?");
        assert!(!seen.body.contains("sk-test"), "the key is in the body");
        assert!(
            !seen.request_line().contains("sk-test"),
            "the key is in the URL"
        );
    }

    #[test]
    fn an_anthropic_answer_streams_with_its_own_headers_and_body() {
        let server = serve(Reply::ok(&[
            "event: message_start\ndata: {\"type\":\"message_start\"}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Paris\"}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        ]));
        let got = run(
            &api(Kind::Anthropic, &server.base),
            &keyed(&server.base),
            "q?",
        );
        assert_eq!(got, [Event::Text("Paris".into()), Event::Finished]);
        let seen = server.seen.recv().unwrap();
        assert_eq!(seen.request_line(), "POST /v1/messages HTTP/1.1");
        assert_eq!(seen.header("x-api-key").as_deref(), Some("sk-test-123"));
        assert_eq!(
            seen.header("anthropic-version").as_deref(),
            Some("2023-06-01")
        );
        assert_eq!(seen.header("authorization"), None);
        let body: serde_json::Value = serde_json::from_str(&seen.body).unwrap();
        assert_eq!(body["model"], "test-model");
        assert_eq!(body["stream"], true);
        assert_eq!(body["max_tokens"], 1024);
        assert_eq!(body["system"], SYSTEM_PROMPT);
        assert_eq!(body["messages"][0]["content"], "q?");
        assert!(!seen.body.contains("sk-test"));
    }

    #[test]
    fn a_stream_without_its_end_is_not_a_finished_answer() {
        let server = serve(Reply::ok(&[
            "data: {\"choices\":[{\"delta\":{\"content\":\"Par\"}}]}\n\n",
        ]));
        let got = run(&api(Kind::OpenAi, &server.base), &keyed(&server.base), "q");
        assert_eq!(got[0], Event::Text("Par".into()));
        assert_eq!(
            failed(&got),
            "The API stopped before the answer was complete."
        );
    }

    #[test]
    fn an_error_in_the_stream_is_one_plain_line_that_never_repeats_the_server() {
        let server = serve(Reply::ok(&[
            "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"sk-test-123\"}}\n\n",
        ]));
        let got = run(
            &api(Kind::Anthropic, &server.base),
            &keyed(&server.base),
            "q",
        );
        assert_eq!(
            got,
            [Event::Failed(
                "The API is overloaded. Try again later.".into()
            )]
        );
    }

    #[test]
    fn every_failure_status_shows_its_line_and_never_what_the_server_wrote() {
        for (status, line) in [
            ("401 Unauthorized", status_message(401)),
            ("404 Not Found", status_message(404)),
            ("429 Too Many Requests", status_message(429)),
            ("500 Internal Server Error", status_message(500)),
            ("302 Found", status_message(302)),
        ] {
            let mut reply = Reply::status(status);
            reply.parts = vec![(
                Duration::ZERO,
                "{\"error\":{\"message\":\"Incorrect key sk-test-123\"}}".into(),
            )];
            let server = serve(reply);
            let got = run(&api(Kind::OpenAi, &server.base), &keyed(&server.base), "q");
            assert_eq!(got, [Event::Failed(line)], "{status}");
        }
    }

    #[test]
    fn nothing_listening_says_could_not_connect() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        drop(l);
        let got = run(&api(Kind::OpenAi, &base), &keyed(&base), "q");
        assert_eq!(
            failed(&got),
            format!(
                "Could not connect to {}. Check the address and the network.",
                host_of(&base)
            )
        );
    }

    #[test]
    fn a_missing_key_is_reported_before_anything_is_sent() {
        let server = serve(Reply::ok(&["data: [DONE]\n"]));
        let other = MemoryKeyring::default();
        other
            .set("some-other.test", &Key::new("sk-test-123").unwrap())
            .unwrap();
        let got = run(&api(Kind::OpenAi, &server.base), &other, "q");
        assert_eq!(
            got,
            [Event::Failed(format!(
                "No API key is saved for {}. Add it in Settings.",
                host_of(&server.base)
            ))]
        );
        assert!(
            server.seen.try_recv().is_err(),
            "a request was sent without the key"
        );
    }

    #[test]
    fn a_locked_or_absent_keyring_is_reported_before_anything_is_sent() {
        let server = serve(Reply::ok(&["data: [DONE]\n"]));
        let locked = MemoryKeyring::failing(KeyringError::Locked);
        assert_eq!(
            run(&api(Kind::OpenAi, &server.base), &locked, "q"),
            [Event::Failed(
                "The keyring is locked. Unlock it, then try again.".into()
            )]
        );
        let absent = MemoryKeyring::failing(KeyringError::Absent);
        assert_eq!(
            run(&api(Kind::OpenAi, &server.base), &absent, "q"),
            [Event::Failed(
                "No keyring is running, so the API key cannot be read or saved.".into()
            )]
        );
        assert!(server.seen.try_recv().is_err());
    }

    #[test]
    fn a_bad_address_or_no_model_is_reported_without_a_request() {
        let keyring = MemoryKeyring::default();
        assert_eq!(
            run(&api(Kind::OpenAi, "http://api.example.test"), &keyring, "q"),
            [Event::Failed(
                "The API address must start with https:// (http:// works only for this computer)."
                    .into()
            )]
        );
        let mut no_model = api(Kind::OpenAi, "https://api.example.test/v1");
        no_model.model = "  ".into();
        assert_eq!(
            run(&no_model, &keyring, "q"),
            [Event::Failed(
                "No model name is set. Add one in Settings.".into()
            )]
        );
    }

    #[test]
    fn a_silent_server_is_given_up_on_after_the_idle_limit() {
        let server = serve(Reply {
            status: "200 OK",
            parts: vec![(Duration::from_secs(5), "data: [DONE]\n".into())],
        });
        let (tx, mut rx) = tokio::sync::mpsc::channel(10);
        let start = Instant::now();
        ask_within(
            &api(Kind::OpenAi, &server.base),
            &keyed(&server.base),
            "q",
            &tx,
            Duration::from_millis(400),
        );
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(
            rx.try_recv().unwrap(),
            Event::Failed(format!("{} stopped answering.", host_of(&server.base)))
        );
    }

    #[test]
    fn dismissing_the_answer_lets_go_within_a_fraction_of_a_second() {
        let server = serve(Reply {
            status: "200 OK",
            parts: vec![
                (
                    Duration::ZERO,
                    "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n".into(),
                ),
                (Duration::from_secs(8), "data: [DONE]\n".into()),
            ],
        });
        let (tx, rx) = tokio::sync::mpsc::channel(10);
        drop(rx);
        let start = Instant::now();
        ask(
            &api(Kind::OpenAi, &server.base),
            &keyed(&server.base),
            "q",
            &tx,
        );
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn an_answer_past_the_limit_is_cut_off() {
        let chunk = "x".repeat(16 * 1024);
        let line = format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{chunk}\"}}}}]}}\n\n");
        let parts: Vec<&str> = (0..20).map(|_| line.as_str()).collect();
        let server = serve(Reply::ok(&parts));
        let got = run(&api(Kind::OpenAi, &server.base), &keyed(&server.base), "q");
        assert_eq!(failed(&got), "The answer was too long.");
        assert_eq!(
            got.len(),
            17,
            "sixteen parts of 16 KB fill 256 KB, the seventeenth is over"
        );
    }
}
