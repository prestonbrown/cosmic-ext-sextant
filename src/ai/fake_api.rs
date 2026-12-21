//! A stand-in API server on a free loopback port, for tests. It never leaves
//! this computer and holds no keys.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

/// What the server sends back to every request.
#[derive(Clone)]
pub struct Reply {
    pub status: &'static str,
    /// Body parts, each sent after its pause. The connection closes after the last.
    pub parts: Vec<(Duration, String)>,
}

impl Reply {
    pub fn ok(parts: &[&str]) -> Reply {
        Reply {
            status: "200 OK",
            parts: parts
                .iter()
                .map(|p| (Duration::ZERO, p.to_string()))
                .collect(),
        }
    }

    pub fn status(status: &'static str) -> Reply {
        Reply {
            status,
            parts: vec![(Duration::ZERO, "{\"error\":{\"message\":\"nope\"}}".into())],
        }
    }
}

/// One request as the server saw it.
pub struct Seen {
    /// The request line and headers, as received.
    pub head: String,
    pub body: String,
}

impl Seen {
    pub fn header(&self, name: &str) -> Option<String> {
        self.head.lines().skip(1).find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case(name)
                .then(|| v.trim().to_string())
        })
    }

    pub fn request_line(&self) -> &str {
        self.head.lines().next().unwrap_or("")
    }
}

pub struct FakeApi {
    /// `http://127.0.0.1:PORT`
    pub base: String,
    pub seen: Receiver<Seen>,
    /// A message for each connection the client closed before the reply ended.
    pub closed: Receiver<()>,
}

pub fn serve(reply: Reply) -> FakeApi {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (tx, seen) = channel();
    let (closed_tx, closed) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { return };
            let reply = reply.clone();
            let tx = tx.clone();
            let closed_tx = closed_tx.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let (head, body) = loop {
                    let n = s.read(&mut chunk).unwrap_or(0);
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(split) = text.find("\r\n\r\n") {
                        let head = text[..split].to_string();
                        let len = head
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        if buf.len() >= split + 4 + len {
                            break (head, text[split + 4..].to_string());
                        }
                    }
                    if n == 0 {
                        return;
                    }
                };
                let _ = tx.send(Seen { head, body });
                let _ = write!(
                    s,
                    "HTTP/1.1 {}\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                    reply.status
                );
                for (pause, part) in reply.parts {
                    // Wait out the pause, noticing a client that hangs up.
                    let _ = s.set_nonblocking(true);
                    let start = std::time::Instant::now();
                    while start.elapsed() < pause {
                        let mut probe = [0u8; 64];
                        if matches!(s.read(&mut probe), Ok(0)) {
                            let _ = closed_tx.send(());
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    let _ = s.set_nonblocking(false);
                    if s.write_all(part.as_bytes()).is_err() || s.flush().is_err() {
                        let _ = closed_tx.send(());
                        return;
                    }
                }
            });
        }
    });
    FakeApi { base, seen, closed }
}
