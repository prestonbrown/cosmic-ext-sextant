//! The control socket between `cosmic-ext-sextant toggle` and the resident service.
//!
//! One line per command: `toggle <µs>`, `show <µs>`, `hide`, `preview`, `clear-clipboard`, `undo-clear` or `quit`. The number is the
//! client's CLOCK_REALTIME send time in microseconds, so the service can log how
//! long a show took from the key press that caused it. `preview` is the one command the
//! service answers: `ok` when Sextant is showing, so the key was its to handle, `no` when not.

use std::io::Write;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Toggle {
        sent_us: u128,
    },
    Show {
        sent_us: u128,
    },
    Hide,
    /// The preview key, sent on by the previewer. Previews the selected row if it is a
    /// file; the reply says whether Sextant is showing.
    Preview,
    /// Empties the clipboard history, keeping pinned entries, once the time to undo it is over.
    ClearClipboard,
    /// Takes that back.
    UndoClear,
    /// Stops the service.
    Quit,
    /// The service's own word to itself: shows the launcher with the force quit a card
    /// was clicked for.
    Offered {
        sent_us: u128,
    },
}

impl Command {
    pub fn parse(line: &str) -> Option<Command> {
        let mut parts = line.split_whitespace();
        let verb = parts.next()?;
        let sent_us = || {
            parts
                .clone()
                .next()
                .and_then(|t| t.parse().ok())
                .unwrap_or(0)
        };
        let cmd = match verb {
            "toggle" => Command::Toggle { sent_us: sent_us() },
            "show" => Command::Show { sent_us: sent_us() },
            "hide" => Command::Hide,
            "preview" => Command::Preview,
            "clear-clipboard" => Command::ClearClipboard,
            "undo-clear" => Command::UndoClear,
            "quit" => Command::Quit,
            "offered" => Command::Offered { sent_us: sent_us() },
            _ => return None,
        };
        Some(cmd)
    }

    pub fn to_line(self) -> String {
        match self {
            Command::Toggle { sent_us } => format!("toggle {sent_us}\n"),
            Command::Show { sent_us } => format!("show {sent_us}\n"),
            Command::Hide => "hide\n".to_string(),
            Command::Preview => "preview\n".to_string(),
            Command::ClearClipboard => "clear-clipboard\n".to_string(),
            Command::UndoClear => "undo-clear\n".to_string(),
            Command::Quit => "quit\n".to_string(),
            Command::Offered { sent_us } => format!("offered {sent_us}\n"),
        }
    }
}

/// The service's answer to `preview`.
pub fn preview_reply(handled: bool) -> &'static str {
    if handled { "ok\n" } else { "no\n" }
}

/// Whether an answer line says Sextant handled the key. Anything else, including no
/// answer at all, means it did not.
pub fn handled(reply: &str) -> bool {
    reply.trim() == "ok"
}

/// `$SEXTANT_SOCKET` if set (tests and vdesk runs use their own), otherwise
/// `$XDG_RUNTIME_DIR/cosmic-ext-sextant.sock`.
pub fn socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("SEXTANT_SOCKET") {
        return PathBuf::from(p);
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".into());
    PathBuf::from(dir).join("cosmic-ext-sextant.sock")
}

/// Sends a running service one command.
pub fn tell(command: Command) -> std::io::Result<()> {
    std::os::unix::net::UnixStream::connect(socket_path())?.write_all(command.to_line().as_bytes())
}

/// Proof that this process is the service: the lock it holds for its lifetime.
pub struct Claim {
    _lock: std::fs::File,
}

/// The socket bound by [`claim`], for the UI's control subscription to take.
static LISTENER: Mutex<Option<UnixListener>> = Mutex::new(None);

/// Makes this process the service at `socket`: takes an exclusive lock on
/// `<socket>.lock`, then replaces any stale socket and binds it. None when
/// another live service holds the lock, so two can never run at once.
pub fn claim(socket: &Path) -> std::io::Result<Option<(Claim, UnixListener)>> {
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(socket.with_extension("lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
        Err(std::fs::TryLockError::Error(e)) => return Err(e),
    }
    let _ = std::fs::remove_file(socket);
    let listener = UnixListener::bind(socket)?;
    Ok(Some((Claim { _lock: lock }, listener)))
}

pub fn set_listener(listener: UnixListener) {
    *LISTENER.lock().unwrap() = Some(listener);
}

pub fn take_listener() -> Option<UnixListener> {
    LISTENER.lock().unwrap().take()
}

pub fn now_us() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros())
        .unwrap_or(0)
}

/// A log line on stderr, stamped with CLOCK_REALTIME microseconds so it lines up
/// with the client's send time and a WAYLAND_DEBUG trace.
pub fn log(what: &str) {
    eprintln!("[{}] {what}", now_us());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_each_command() {
        assert_eq!(
            Command::parse("toggle 1734490000123456"),
            Some(Command::Toggle {
                sent_us: 1734490000123456
            })
        );
        assert_eq!(
            Command::parse("show 42\n"),
            Some(Command::Show { sent_us: 42 })
        );
        assert_eq!(Command::parse("hide"), Some(Command::Hide));
        assert_eq!(Command::parse("preview\n"), Some(Command::Preview));
        assert_eq!(
            Command::parse("clear-clipboard\n"),
            Some(Command::ClearClipboard)
        );
        assert_eq!(Command::parse("quit\n"), Some(Command::Quit));
    }

    #[test]
    fn a_missing_or_bad_time_is_zero_not_an_error() {
        assert_eq!(
            Command::parse("toggle"),
            Some(Command::Toggle { sent_us: 0 })
        );
        assert_eq!(
            Command::parse("show soon"),
            Some(Command::Show { sent_us: 0 })
        );
    }

    #[test]
    fn rejects_unknown_and_empty_lines() {
        assert_eq!(Command::parse("frobnicate"), None);
        assert_eq!(Command::parse(""), None);
    }

    #[test]
    fn a_second_claim_on_the_same_socket_is_refused_until_the_first_ends() {
        let dir = std::env::temp_dir().join(format!("sextant-claim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("s.sock");
        let first = claim(&sock).unwrap();
        assert!(first.is_some());
        assert!(claim(&sock).unwrap().is_none(), "two services at once");
        drop(first);
        let again = claim(&sock).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            again.is_some(),
            "the lock is released with the first service"
        );
    }

    #[test]
    fn a_line_round_trips() {
        for c in [
            Command::Toggle { sent_us: 7 },
            Command::Show { sent_us: 9 },
            Command::Hide,
            Command::Preview,
            Command::ClearClipboard,
            Command::UndoClear,
            Command::Quit,
        ] {
            assert_eq!(Command::parse(&c.to_line()), Some(c));
        }
    }

    #[test]
    fn only_an_ok_reply_means_handled() {
        assert!(handled(preview_reply(true)));
        assert!(!handled(preview_reply(false)));
        assert!(!handled(""));
        assert!(!handled("okay"));
        assert!(!handled("garbage\n"));
    }

    #[test]
    fn a_card_s_word_to_the_service_survives_the_line() {
        let offered = Command::Offered { sent_us: 7 };
        assert_eq!(Command::parse(&offered.to_line()), Some(offered));
    }
}
