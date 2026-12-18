//! The control socket between `cosmic-ext-sextant toggle` and the resident service.
//!
//! One line per command: `toggle <µs>`, `show <µs>` or `hide`. The number is the
//! client's CLOCK_REALTIME send time in microseconds, so the service can log how
//! long a show took from the key press that caused it.

use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Toggle { sent_us: u128 },
    Show { sent_us: u128 },
    Hide,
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
            _ => return None,
        };
        Some(cmd)
    }

    pub fn to_line(self) -> String {
        match self {
            Command::Toggle { sent_us } => format!("toggle {sent_us}\n"),
            Command::Show { sent_us } => format!("show {sent_us}\n"),
            Command::Hide => "hide\n".to_string(),
        }
    }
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
        assert_eq!(Command::parse("quit"), None);
        assert_eq!(Command::parse(""), None);
    }

    #[test]
    fn a_line_round_trips() {
        for c in [
            Command::Toggle { sent_us: 7 },
            Command::Show { sent_us: 9 },
            Command::Hide,
        ] {
            assert_eq!(Command::parse(&c.to_line()), Some(c));
        }
    }
}
