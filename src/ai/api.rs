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
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::Sender;

use super::keyring::{Key, Keyring, KeyringError};
use super::stream::{Driver, Line, chat_body};
use super::{Event, SYSTEM_PROMPT};

/// The most time the API gets to connect, think and send each next part. A
/// model that reasons first may be quiet for a while.
const IDLE: Duration = Duration::from_secs(120);
/// How often a waiting reader checks whether the question was dismissed.
const POLL: Duration = Duration::from_millis(100);
/// The longest a keyring call gets.
const KEYRING_WAIT: Duration = Duration::from_secs(15);
/// The longest one question may take in all; a request thread that is still
/// waiting on a stalled server ends then, and lets go of its connection.
const TOTAL: Duration = Duration::from_secs(5 * 60);
/// The most time to make a connection.
const CONNECT: Duration = Duration::from_secs(20);

/// The time limits of one question.
#[derive(Clone, Copy)]
struct Limits {
    idle: Duration,
    keyring: Duration,
    total: Duration,
}

const LIMITS: Limits = Limits {
    idle: IDLE,
    keyring: KEYRING_WAIT,
    total: TOTAL,
};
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
    use ureq::http::Uri;
    let text = text.trim();
    // Characters a URL parser and the code below could read differently.
    if text.is_empty()
        || text
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || !c.is_ascii() || "\\#%".contains(c))
    {
        return Err(BAD_ADDRESS.into());
    }
    let uri: Uri = text.parse().map_err(|_| BAD_ADDRESS.to_string())?;
    let https = match uri.scheme_str() {
        Some("https") => true,
        Some("http") => false,
        _ => return Err(BAD_ADDRESS.into()),
    };
    let authority = uri.authority().ok_or_else(|| BAD_ADDRESS.to_string())?;
    let host = authority.as_str().to_ascii_lowercase();
    // The host the keyring and the messages use must be the one the parser
    // found: nothing but its name and port.
    let found = match authority.port_u16() {
        Some(port) => format!("{}:{port}", authority.host()),
        None => authority.host().to_string(),
    };
    if uri.query().is_some() || host != found.to_ascii_lowercase() || host.contains('@') {
        return Err(BAD_ADDRESS.into());
    }
    if !https && !is_loopback(&host) {
        return Err(
            "The API address must start with https:// (http:// works only for this computer)."
                .into(),
        );
    }
    Ok(Address {
        https,
        host,
        path: uri.path().trim_end_matches('/').to_string(),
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
        let url = format!("{scheme}://{}{path}", a.host);
        // The host a request goes to is the host keys are kept under.
        let parsed: ureq::http::Uri = url.parse().map_err(|_| BAD_ADDRESS.to_string())?;
        if parsed.authority().map(|x| x.as_str()) != Some(a.host.as_str()) {
            return Err(BAD_ADDRESS.into());
        }
        Ok(url)
    }

    fn body(&self, prompt: &str) -> serde_json::Value {
        match self.kind {
            Kind::OpenAi => chat_body(&self.model, prompt),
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
            match choice
                .and_then(|c| c.get("finish_reason"))
                .and_then(|r| r.as_str())
            {
                Some("length") => Line::Truncated,
                Some(_) => Line::Done,
                None => Line::Nothing,
            }
        }
        Kind::Anthropic => match v.get("type").and_then(|t| t.as_str()) {
            Some("content_block_delta") => {
                match v.pointer("/delta/text").and_then(|t| t.as_str()) {
                    Some(t) if !t.is_empty() => Line::Text(t.to_string()),
                    _ => Line::Nothing,
                }
            }
            Some("message_delta") => {
                match v.pointer("/delta/stop_reason").and_then(|r| r.as_str()) {
                    Some("max_tokens") => Line::Truncated,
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

/// Trusted certificate authorities: the system's, then the bundled list.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Roots {
    System,
    Bundled,
}

/// Files that hold the system's certificate authorities, PEM encoded.
const SYSTEM_ROOT_FILES: [&str; 4] = [
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/ca-bundle.pem",
    "/etc/ssl/cert.pem",
];

/// The certificates in PEM text; anything else in it is skipped.
fn certs_in(pem: &[u8]) -> Vec<ureq::tls::Certificate<'static>> {
    ureq::tls::parse_pem(pem)
        .filter_map(|item| match item {
            Ok(ureq::tls::PemItem::Certificate(c)) => Some(c.to_owned()),
            _ => None,
        })
        .collect()
}

/// The system's authorities, read once; none when no file holds any.
fn system_roots() -> Option<&'static Arc<Vec<ureq::tls::Certificate<'static>>>> {
    static ROOTS: OnceLock<Option<Arc<Vec<ureq::tls::Certificate<'static>>>>> = OnceLock::new();
    ROOTS
        .get_or_init(|| {
            let from_env = std::env::var("SSL_CERT_FILE").ok();
            from_env
                .iter()
                .map(String::as_str)
                .chain(SYSTEM_ROOT_FILES)
                .find_map(|f| {
                    let certs = certs_in(&std::fs::read(f).ok()?);
                    (!certs.is_empty()).then(|| Arc::new(certs))
                })
        })
        .as_ref()
}

/// The authorities to try, in order: the system's when it has any, and the bundled list.
fn root_choices() -> Vec<Roots> {
    if system_roots().is_some() {
        vec![Roots::System, Roots::Bundled]
    } else {
        vec![Roots::Bundled]
    }
}

fn agent(loopback: bool, roots: Roots, limits: Limits) -> ureq::Agent {
    let root_certs = match (roots, system_roots()) {
        (Roots::System, Some(certs)) => ureq::tls::RootCerts::Specific(certs.clone()),
        _ => ureq::tls::RootCerts::WebPki,
    };
    let mut config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_connect(Some(CONNECT.min(limits.total)))
        .timeout_recv_response(Some(limits.idle.min(limits.total)))
        .timeout_global(Some(limits.total))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(root_certs)
                .build(),
        );
    if loopback {
        config = config.proxy(None);
    }
    config.build().into()
}

/// Sends the request on its own thread, which may block on the network, and
/// reports what comes back. The key is let go as soon as the request is sent;
/// the thread ends when the connection does, or at the question's time limit.
fn request(
    url: String,
    body: String,
    headers: Vec<(&'static str, String)>,
    loopback: bool,
    limits: Limits,
    tx: std::sync::mpsc::Sender<Part>,
) {
    let mut response = None;
    let mut failure = Failure::Other;
    for roots in root_choices() {
        let mut req = agent(loopback, roots, limits)
            .post(&url)
            .header("Content-Type", "application/json");
        for (k, v) in &headers {
            req = req.header(*k, v);
        }
        match req.send(&body) {
            Ok(r) => {
                response = Some(r);
                break;
            }
            Err(e) => {
                failure = failure_of(&e);
                // Only a certificate the system's list does not trust is worth
                // another try with the bundled list.
                if !matches!(failure, Failure::Secure) {
                    break;
                }
            }
        }
    }
    drop(headers);
    let Some(response) = response else {
        let _ = tx.send(Part::Failed(failure));
        return;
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

/// Looks the key up on a thread of its own, so a keyring that never answers
/// (it may be waiting on a person) costs neither a dismissed question nor more
/// than `wait`. None when the question was dismissed meanwhile.
fn find_key(
    keyring: Arc<dyn Keyring>,
    host: &str,
    out: &Sender<Event>,
    wait: Duration,
) -> Option<Result<Key, String>> {
    let (tx, rx) = channel();
    let asked = host.to_string();
    std::thread::spawn(move || {
        let _ = tx.send(keyring.get(&asked));
    });
    let start = Instant::now();
    let found = loop {
        match rx.recv_timeout(POLL) {
            Ok(found) => break found,
            Err(RecvTimeoutError::Timeout) => {
                if out.is_closed() {
                    return None;
                }
                if start.elapsed() > wait {
                    return Some(Err("The keyring did not answer in time.".into()));
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Some(Err(KeyringError::Failed("thread ended".into()).message()));
            }
        }
    };
    Some(match found {
        Ok(Some(key)) => Ok(key),
        Ok(None) => Err(missing_key_message(host)),
        Err(e) => Err(e.message()),
    })
}

/// Asks the API one question and sends the answer as it streams in. Blocks
/// until the answer ends or nobody is listening, noticing the latter within a
/// tenth of a second.
pub fn ask(api: &Api, keyring: Arc<dyn Keyring>, prompt: &str, out: &Sender<Event>) {
    ask_within(api, keyring, prompt, out, LIMITS);
}

fn ask_within(
    api: &Api,
    keyring: Arc<dyn Keyring>,
    prompt: &str,
    out: &Sender<Event>,
    limits: Limits,
) {
    let (url, host) = match (api.endpoint(), api.host()) {
        (Ok(u), Some(h)) => (u, h),
        (Err(e), _) => return fail(out, e),
        _ => return fail(out, BAD_ADDRESS.into()),
    };
    if api.model.trim().is_empty() {
        return fail(out, "No model name is set. Add one in Settings.".into());
    }
    let key = match find_key(keyring, &host, out, limits.keyring) {
        None => return,
        Some(Err(m)) => return fail(out, m),
        Some(Ok(k)) => k,
    };
    let (tx, rx) = channel();
    let (body, headers, loopback) = (
        api.body(prompt).to_string(),
        api.headers(&key),
        is_loopback(&host),
    );
    drop(key);
    std::thread::spawn(move || request(url, body, headers, loopback, limits, tx));

    let kind = api.kind;
    let mut driver = Driver::new(out, move |line| parse_line(kind, line));
    let mut last = Instant::now();
    let mut status = None;
    loop {
        let part = match rx.recv_timeout(POLL) {
            Ok(p) => p,
            Err(RecvTimeoutError::Timeout) => {
                if out.is_closed() {
                    return;
                }
                if last.elapsed() > limits.idle {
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
                if !driver.push(&bytes) {
                    return;
                }
            }
        }
    }
    if !driver.finish() {
        return;
    }
    if status.is_none() || !driver.end() {
        fail(
            out,
            "The API stopped before the answer was complete.".into(),
        );
    }
}

#[cfg(test)]
mod tests;
