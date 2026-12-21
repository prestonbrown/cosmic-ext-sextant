//! Turning the lines of a streamed HTTP answer (Ollama's JSON lines, the APIs'
//! server-sent events) into [`Event`]s: one driver for every backend, so the
//! size cap, the terminal-code stripping and the ending are the same everywhere.

use tokio::sync::mpsc::Sender;

use super::lines::{LineSplitter, strip_terminal_codes};
use super::process::ANSWER_LIMIT;
use super::{Event, SYSTEM_PROMPT};

/// Said after an answer that stopped at the model's length limit.
pub const CUT_NOTE: &str = "\n(The answer was cut off at the length limit.)";

/// The chat request OpenAI-compatible APIs and Ollama both take: a system
/// message, the question, streamed.
pub fn chat_body(model: &str, prompt: &str) -> serde_json::Value {
    serde_json::json!({
        "model": model,
        "stream": true,
        "messages": [
            {"role": "system", "content": SYSTEM_PROMPT},
            {"role": "user", "content": prompt},
        ],
    })
}

/// What one line of a stream adds.
#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    Text(String),
    /// The answer is complete.
    Done,
    /// The answer is complete but stopped at the length limit.
    Truncated,
    Error(String),
    Nothing,
}

/// Feeds bytes in, sends events out.
pub struct Driver<'a, P: Fn(&str) -> Line> {
    out: &'a Sender<Event>,
    parse: P,
    splitter: LineSplitter,
    text_bytes: usize,
    done: bool,
    truncated: bool,
    reported: bool,
}

impl<'a, P: Fn(&str) -> Line> Driver<'a, P> {
    pub fn new(out: &'a Sender<Event>, parse: P) -> Self {
        Driver {
            out,
            parse,
            splitter: LineSplitter::default(),
            text_bytes: 0,
            done: false,
            truncated: false,
            reported: false,
        }
    }

    /// Reads more of the stream. False means stop: nobody listens, or a
    /// failure was sent (see [`Driver::reported`]).
    pub fn push(&mut self, bytes: &[u8]) -> bool {
        for piece in self.splitter.push(bytes) {
            if piece.ends_line && !self.line(&piece.text) {
                return false;
            }
        }
        true
    }

    /// Reads what is left when the stream ends without a final line break.
    pub fn finish(&mut self) -> bool {
        match self.splitter.finish() {
            Some(p) => self.line(&p.text),
            None => true,
        }
    }

    /// Whether a failure message has been sent already.
    pub fn reported(&self) -> bool {
        self.reported
    }

    /// Ends a complete answer: says so when it was cut short, then finishes.
    /// False when the stream never said it was complete.
    pub fn end(&mut self) -> bool {
        if !self.done {
            return false;
        }
        if self.truncated {
            let _ = self.out.blocking_send(Event::Text(CUT_NOTE.into()));
        }
        let _ = self.out.blocking_send(Event::Finished);
        true
    }

    fn fail(&mut self, message: &str) -> bool {
        self.reported = true;
        let _ = self.out.blocking_send(Event::Failed(message.into()));
        false
    }

    fn line(&mut self, text: &str) -> bool {
        match (self.parse)(text.trim_end_matches('\r')) {
            Line::Text(t) => {
                self.text_bytes += t.len();
                if self.text_bytes > ANSWER_LIMIT {
                    return self.fail("The answer was too long.");
                }
                self.out
                    .blocking_send(Event::Text(strip_terminal_codes(&t)))
                    .is_ok()
            }
            Line::Error(m) => self.fail(&m),
            Line::Done => {
                self.done = true;
                true
            }
            Line::Truncated => {
                self.done = true;
                self.truncated = true;
                true
            }
            Line::Nothing => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(l: &str) -> Line {
        match l {
            "done" => Line::Done,
            "cut" => Line::Truncated,
            "boom" => Line::Error("It broke.".into()),
            "" => Line::Nothing,
            t => Line::Text(t.into()),
        }
    }

    fn run(chunks: &[&[u8]]) -> (Vec<Event>, bool, bool) {
        let (tx, mut rx) = tokio::sync::mpsc::channel(10_000);
        let mut d = Driver::new(&tx, parse);
        let mut go = true;
        for c in chunks {
            go = go && d.push(c);
        }
        go = go && d.finish();
        let ended = go && d.end();
        let reported = d.reported();
        drop(d);
        let mut got = Vec::new();
        while let Ok(e) = rx.try_recv() {
            got.push(e);
        }
        (got, ended, reported)
    }

    #[test]
    fn lines_split_across_reads_become_text_then_finish() {
        let (got, ended, _) = run(&[b"Pa", b"ris\r\nLy", b"on\ndone\n"]);
        assert_eq!(
            got,
            [
                Event::Text("Paris".into()),
                Event::Text("Lyon".into()),
                Event::Finished
            ]
        );
        assert!(ended);
    }

    #[test]
    fn a_last_line_without_a_break_still_counts() {
        let (got, ended, _) = run(&[b"Hi\ndone"]);
        assert_eq!(got, [Event::Text("Hi".into()), Event::Finished]);
        assert!(ended);
    }

    #[test]
    fn terminal_codes_never_reach_the_answer() {
        let (got, _, _) = run(&[b"\x1b[31mred\x1b[0m\x1b]0;title\x07 text\ndone\n"]);
        assert_eq!(got[0], Event::Text("red text".into()));
    }

    #[test]
    fn a_stream_that_never_says_done_is_not_finished() {
        let (got, ended, reported) = run(&[b"Hi\n"]);
        assert_eq!(got, [Event::Text("Hi".into())]);
        assert!(!ended && !reported);
    }

    #[test]
    fn an_error_line_is_reported_once_and_stops_the_stream() {
        let (got, ended, reported) = run(&[b"Hi\nboom\nmore\n"]);
        assert_eq!(
            got,
            [Event::Text("Hi".into()), Event::Failed("It broke.".into())]
        );
        assert!(!ended && reported);
    }

    #[test]
    fn an_answer_cut_at_the_length_limit_says_so() {
        let (got, ended, _) = run(&[b"Half an ans\ncut\n"]);
        assert_eq!(
            got,
            [
                Event::Text("Half an ans".into()),
                Event::Text(CUT_NOTE.into()),
                Event::Finished
            ]
        );
        assert!(ended);
    }

    #[test]
    fn an_answer_past_256_kb_is_cut_off_with_one_failure() {
        let line = format!("{}\n", "x".repeat(16 * 1024));
        let chunks: Vec<&[u8]> = (0..20).map(|_| line.as_bytes()).collect();
        let (got, ended, reported) = run(&chunks);
        assert_eq!(
            got.len(),
            17,
            "sixteen lines fill 256 KB, the seventeenth is over"
        );
        assert_eq!(got[16], Event::Failed("The answer was too long.".into()));
        assert!(!ended && reported);
    }

    #[test]
    fn a_closed_listener_stops_the_stream_without_a_failure() {
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        drop(rx);
        let mut d = Driver::new(&tx, parse);
        assert!(!d.push(b"Hi\n"));
        assert!(!d.reported());
    }
}
