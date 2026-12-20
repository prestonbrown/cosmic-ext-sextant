//! Turning a program's or server's bytes into lines of text: one splitter for
//! every reader, tolerant of bytes that are not UTF-8, bounded in memory, and
//! free of terminal escape codes.

/// The longest stretch held while waiting for a line break. A longer one is
/// handed on as a piece that does not end its line.
pub const FRAGMENT: usize = 64 * 1024;

/// A piece of output: a whole line without its break, or the part of a
/// longer one that has been read so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub text: String,
    /// False when more of the same line may follow.
    pub ends_line: bool,
}

/// Collects bytes and returns the lines they complete.
#[derive(Default)]
pub struct LineSplitter {
    pending: Vec<u8>,
}

impl LineSplitter {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Piece> {
        let mut out = Vec::new();
        let mut rest = bytes;
        while let Some(at) = rest.iter().position(|&b| b == b'\n') {
            self.pending.extend_from_slice(&rest[..at]);
            out.push(self.take(true));
            rest = &rest[at + 1..];
        }
        self.pending.extend_from_slice(rest);
        while self.pending.len() >= FRAGMENT {
            let tail = self.pending.split_off(FRAGMENT);
            out.push(self.take(false));
            self.pending = tail;
        }
        out
    }

    /// What is left when the stream ends without a final line break.
    pub fn finish(&mut self) -> Option<Piece> {
        (!self.pending.is_empty()).then(|| self.take(false))
    }

    fn take(&mut self, ends_line: bool) -> Piece {
        let bytes = std::mem::take(&mut self.pending);
        Piece {
            text: String::from_utf8_lossy(&bytes).into_owned(),
            ends_line,
        }
    }
}

/// `text` without terminal escape sequences (colors, cursor moves, window
/// titles) and without control characters other than newline and tab.
pub fn strip_terminal_codes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                // Control sequence: parameters, then one final byte 0x40-0x7e.
                Some('[') => {
                    for n in chars.by_ref() {
                        if ('\x40'..='\x7e').contains(&n) {
                            break;
                        }
                    }
                }
                // Operating system command: ends at BEL or ESC \.
                Some(']') => {
                    while let Some(n) = chars.next() {
                        if n == '\x07' {
                            break;
                        }
                        if n == '\x1b' {
                            if chars.peek() == Some(&'\\') {
                                chars.next();
                            }
                            break;
                        }
                    }
                }
                // Character set selection takes two characters after the escape.
                Some('(' | ')' | '*' | '+' | '#') => {
                    chars.next();
                }
                // Any other escape takes one character with it.
                _ => {}
            },
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(parts: &[&[u8]]) -> Vec<(String, bool)> {
        let mut s = LineSplitter::default();
        let mut got: Vec<(String, bool)> = parts
            .iter()
            .flat_map(|p| s.push(p))
            .map(|p| (p.text, p.ends_line))
            .collect();
        got.extend(s.finish().map(|p| (p.text, p.ends_line)));
        got
    }

    #[test]
    fn lines_split_across_reads_come_out_whole() {
        assert_eq!(
            lines(&[b"on", b"e\ntw", b"o\n\nthree"]),
            [
                ("one".into(), true),
                ("two".into(), true),
                ("".into(), true),
                ("three".into(), false)
            ]
        );
    }

    #[test]
    fn a_byte_that_is_not_utf8_becomes_a_replacement_character() {
        assert_eq!(
            lines(&[b"caf\xe9\nok\n"]),
            [("caf\u{fffd}".into(), true), ("ok".into(), true)]
        );
    }

    #[test]
    fn a_line_past_the_fragment_size_is_handed_on_in_pieces() {
        let long = vec![b'x'; FRAGMENT * 2 + 5];
        let got = lines(&[&long, b"\n"]);
        assert_eq!(
            got.iter().map(|(t, e)| (t.len(), *e)).collect::<Vec<_>>(),
            [(FRAGMENT, false), (FRAGMENT, false), (5, true)]
        );
    }

    #[test]
    fn escape_sequences_and_control_characters_are_removed() {
        assert_eq!(strip_terminal_codes("\x1b[1;32mParis\x1b[0m"), "Paris");
        assert_eq!(strip_terminal_codes("\x1b]0;title\x07Paris"), "Paris");
        assert_eq!(strip_terminal_codes("\x1b]0;title\x1b\\Paris"), "Paris");
        assert_eq!(strip_terminal_codes("a\x1b(Bb\x07\r\tc\nd"), "ab\tc\nd");
        assert_eq!(
            strip_terminal_codes("caf\u{e9} \u{1f600}"),
            "caf\u{e9} \u{1f600}"
        );
    }
}
