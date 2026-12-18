//! Quick answers for Sextant: math, units, currency and time zones.
//! Pure logic with no UI, so it builds and tests in seconds.

mod calc;
mod related;
mod time;

pub use calc::{Calculator, Eval, Rates};
pub use related::connector;
pub use time::time_answer;

/// One quick answer: what Enter copies, plus an optional second line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// What Enter copies, e.g. "8.04672 km", "393.75", "23:00".
    pub value: String,
    /// Second line, e.g. "Thursday, December 17 · London (GMT)".
    pub detail: Option<String>,
}
