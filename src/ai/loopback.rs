//! A small HTTP/1.1 client for a server on this computer's loopback address.
//! It connects to that address and nowhere else: no proxy, no name lookup, no
//! redirect is followed (a 3xx is just a status). Reads wake every
//! [`POLL`], so a caller that stops caring is let go at once, and a server that
//! stays silent for the idle limit is given up on.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

/// How often a waiting read checks whether to stop.
const POLL: Duration = Duration::from_millis(100);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(800);
const HEADER_LIMIT: usize = 16 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// Nothing accepted the connection, or the address is not a loopback one.
    Connect,
    /// The caller stopped waiting.
    Cancelled,
    /// Nothing arrived for the idle limit.
    Idle,
    /// The connection broke or the server's reply was not valid HTTP.
    Broken,
}

/// Sends one request and passes the response body to `on_data` as it arrives;
/// `on_data` returns false to stop. Returns the status once the body has ended.
/// `idle` is the longest silence allowed between any two reads;
/// `cancelled` is checked every [`POLL`].
pub fn exchange(
    base: &str,
    method: &str,
    path: &str,
    json: Option<&str>,
    idle: Duration,
    cancelled: &dyn Fn() -> bool,
    on_data: &mut dyn FnMut(&[u8]) -> bool,
) -> Result<u16, Error> {
    let addr = loopback_addr(base).ok_or(Error::Connect)?;
    let mut stream =
        TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).map_err(|_| Error::Connect)?;
    stream
        .set_read_timeout(Some(POLL))
        .map_err(|_| Error::Broken)?;
    stream
        .set_write_timeout(Some(idle))
        .map_err(|_| Error::Broken)?;
    let body = json.unwrap_or("");
    let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if json.is_some() {
        request.push_str("Content-Type: application/json\r\n");
    }
    request.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    stream
        .write_all(request.as_bytes())
        .map_err(|_| Error::Broken)?;

    let mut reader = Reader {
        stream,
        idle,
        cancelled,
        last: Instant::now(),
    };
    let mut head = Vec::new();
    let mut buf = [0u8; 8192];
    let split = loop {
        if let Some(at) = find(&head, b"\r\n\r\n") {
            break at;
        }
        if head.len() > HEADER_LIMIT {
            return Err(Error::Broken);
        }
        match reader.read(&mut buf)? {
            0 => return Err(Error::Broken),
            n => head.extend_from_slice(&buf[..n]),
        }
    };
    let text = String::from_utf8_lossy(&head[..split]).into_owned();
    let status = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or(Error::Broken)?;
    let header = |name: &str| {
        text.lines().skip(1).find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case(name)
                .then(|| v.trim().to_string())
        })
    };
    let mut decoder = if header("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        Decoder::Chunked(Chunked::default())
    } else if let Some(n) = header("content-length").and_then(|v| v.parse().ok()) {
        Decoder::Length(n)
    } else {
        Decoder::UntilClose
    };

    let mut pending = head[split + 4..].to_vec();
    let mut data = Vec::new();
    loop {
        let finished = decoder
            .feed(&pending, &mut data)
            .map_err(|()| Error::Broken)?;
        if !data.is_empty() && !on_data(&data) {
            return Err(Error::Cancelled);
        }
        data.clear();
        if finished {
            return Ok(status);
        }
        pending.clear();
        let n = reader.read(&mut buf)?;
        if n == 0 {
            // The server closed the connection: the end of a body that runs to
            // the close, a truncated one otherwise.
            return match decoder {
                Decoder::UntilClose => Ok(status),
                _ => Err(Error::Broken),
            };
        }
        pending.extend_from_slice(&buf[..n]);
    }
}

/// The address in an `http://IP:PORT` base, only when it is a loopback one.
fn loopback_addr(base: &str) -> Option<SocketAddr> {
    base.strip_prefix("http://")
        .and_then(|h| h.trim_end_matches('/').parse::<SocketAddr>().ok())
        .filter(|a| a.ip().is_loopback())
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

struct Reader<'a> {
    stream: TcpStream,
    idle: Duration,
    cancelled: &'a dyn Fn() -> bool,
    last: Instant,
}

impl Reader<'_> {
    /// Reads what is there, waiting up to the idle limit.
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        loop {
            if (self.cancelled)() {
                return Err(Error::Cancelled);
            }
            match self.stream.read(buf) {
                Ok(n) => {
                    self.last = Instant::now();
                    return Ok(n);
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    if self.last.elapsed() >= self.idle {
                        return Err(Error::Idle);
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => return Err(Error::Broken),
            }
        }
    }
}

enum Decoder {
    Length(u64),
    Chunked(Chunked),
    UntilClose,
}

impl Decoder {
    /// Moves the body bytes of `input` to `out`. True once the body is complete.
    fn feed(&mut self, input: &[u8], out: &mut Vec<u8>) -> Result<bool, ()> {
        match self {
            Decoder::UntilClose => {
                out.extend_from_slice(input);
                Ok(false)
            }
            Decoder::Length(left) => {
                let take = input
                    .len()
                    .min(usize::try_from(*left).unwrap_or(usize::MAX));
                out.extend_from_slice(&input[..take]);
                *left -= take as u64;
                Ok(*left == 0)
            }
            Decoder::Chunked(c) => c.feed(input, out),
        }
    }
}

#[derive(Default)]
struct Chunked {
    state: State,
    line: Vec<u8>,
}

#[derive(Default)]
enum State {
    /// Reading the hexadecimal size line.
    #[default]
    Size,
    Data(u64),
    /// Skipping the line break after a chunk's data.
    DataEnd,
    /// Reading trailer lines up to the empty one.
    Trailer,
    Done,
}

impl Chunked {
    fn feed(&mut self, input: &[u8], out: &mut Vec<u8>) -> Result<bool, ()> {
        let mut i = 0;
        while i < input.len() {
            match self.state {
                State::Size => {
                    let b = input[i];
                    i += 1;
                    if b == b'\n' {
                        let line = String::from_utf8_lossy(&self.line).into_owned();
                        let size = line.split(';').next().unwrap_or("").trim();
                        let size = u64::from_str_radix(size, 16).map_err(|_| ())?;
                        self.line.clear();
                        self.state = if size == 0 {
                            State::Trailer
                        } else {
                            State::Data(size)
                        };
                    } else {
                        self.line.push(b);
                        if self.line.len() > 64 {
                            return Err(());
                        }
                    }
                }
                State::Data(left) => {
                    let take = (input.len() - i).min(usize::try_from(left).unwrap_or(usize::MAX));
                    out.extend_from_slice(&input[i..i + take]);
                    i += take;
                    let left = left - take as u64;
                    self.state = if left == 0 {
                        State::DataEnd
                    } else {
                        State::Data(left)
                    };
                }
                State::DataEnd => {
                    if input[i] == b'\n' {
                        self.state = State::Size;
                    }
                    i += 1;
                }
                State::Trailer => {
                    let b = input[i];
                    i += 1;
                    if b == b'\n' {
                        if self.line.iter().all(|c| *c == b'\r') {
                            self.state = State::Done;
                        }
                        self.line.clear();
                    } else {
                        self.line.push(b);
                        if self.line.len() > HEADER_LIMIT {
                            return Err(());
                        }
                    }
                }
                State::Done => break,
            }
        }
        Ok(matches!(self.state, State::Done))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(parts: &[&[u8]]) -> (Vec<u8>, bool) {
        let mut c = Chunked::default();
        let mut out = Vec::new();
        let mut done = false;
        for p in parts {
            done = c.feed(p, &mut out).unwrap();
        }
        (out, done)
    }

    #[test]
    fn chunked_bodies_decode_however_the_bytes_are_split() {
        let whole: &[u8] = b"5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\n\r\n";
        assert_eq!(decode(&[whole]), (b"hello world".to_vec(), true));
        // One byte at a time.
        let bytes: Vec<&[u8]> = whole.chunks(1).collect();
        assert_eq!(decode(&bytes), (b"hello world".to_vec(), true));
        // Cut before the final chunk: not complete.
        assert_eq!(decode(&[&whole[..20]]), (b"hello ".to_vec(), false));
    }

    #[test]
    fn chunk_trailers_are_skipped_and_a_bad_size_is_an_error() {
        let (out, done) = decode(&[b"1\r\nx\r\n0\r\nX-Sum: 1\r\n\r\n"]);
        assert_eq!((out, done), (b"x".to_vec(), true));
        assert!(Chunked::default().feed(b"zz\r\n", &mut Vec::new()).is_err());
    }

    #[test]
    fn only_a_loopback_address_is_ever_contacted() {
        let some = |b: &str| loopback_addr(b).map(|a| a.to_string());
        assert_eq!(
            some("http://127.0.0.1:11434"),
            Some("127.0.0.1:11434".into())
        );
        assert_eq!(some("http://127.0.0.2:5/"), Some("127.0.0.2:5".into()));
        assert_eq!(some("http://[::1]:7"), Some("[::1]:7".into()));
        for other in [
            "http://192.0.2.1:11434",
            "http://10.0.0.5:11434",
            "http://0.0.0.0:11434",
            "http://[2001:db8::1]:80",
            "http://localhost:11434",
            "https://127.0.0.1:11434",
            "127.0.0.1:11434",
            "garbage",
        ] {
            assert_eq!(some(other), None, "{other}");
        }
    }

    #[test]
    fn a_base_that_is_not_loopback_is_refused_without_a_connection() {
        let r = exchange(
            "http://192.0.2.1:11434",
            "GET",
            "/",
            None,
            Duration::from_secs(1),
            &|| false,
            &mut |_| true,
        );
        assert_eq!(r, Err(Error::Connect));
    }
}
