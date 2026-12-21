//! What the user picks, how often and how recently, so frequent picks rank first.
//! Stored as tab-separated `key, count, last-picked epoch seconds` lines.

use std::collections::HashMap;
use std::path::PathBuf;

/// A pick's weight halves every two weeks.
const HALF_LIFE_SECS: f64 = 14.0 * 86_400.0;
/// The most frecency can add to a match score. Name-prefix matches score about
/// 1000 more than fuzzy ones (see providers::apps), so heavy use lifts an app
/// within its match class without burying a better match.
const MAX_BOOST: f64 = 600.0;
/// A score gap no frecency boost can close.
pub const MAX_BOOST_STEP: u32 = MAX_BOOST as u32 + 1;

#[derive(Debug, Default)]
pub struct Frecency {
    picks: HashMap<String, (u32, u64)>,
    path: Option<PathBuf>,
}

impl Frecency {
    pub fn load(path: PathBuf) -> Frecency {
        let mut picks = HashMap::new();
        if let Ok(text) = std::fs::read_to_string(&path) {
            for line in text.lines() {
                let mut f = line.split('\t');
                if let (Some(k), Some(c), Some(t)) = (f.next(), f.next(), f.next())
                    && let (Ok(c), Ok(t)) = (c.parse(), t.parse())
                {
                    picks.insert(k.to_string(), (c, t));
                }
            }
        }
        Frecency {
            picks,
            path: Some(path),
        }
    }

    /// `$XDG_STATE_HOME/cosmic-ext-sextant/picks.tsv`.
    pub fn default_path() -> PathBuf {
        let state = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state")
            });
        state.join("cosmic-ext-sextant/picks.tsv")
    }

    pub fn boost(&self, key: &str, now: u64) -> u32 {
        let Some(&(count, last)) = self.picks.get(key) else {
            return 0;
        };
        let age = now.saturating_sub(last) as f64;
        let weight = f64::from(count) * 0.5f64.powf(age / HALF_LIFE_SECS);
        // Diminishing returns: the tenth pick adds less than the first.
        (MAX_BOOST * (1.0 - 1.0 / (1.0 + weight / 3.0))) as u32
    }

    /// How many times `key` was picked.
    pub fn picks(&self, key: &str) -> u32 {
        self.picks.get(key).map_or(0, |&(count, _)| count)
    }

    pub fn record(&mut self, key: &str, now: u64) {
        let e = self.picks.entry(key.to_string()).or_insert((0, now));
        e.0 = e.0.saturating_add(1);
        e.1 = now;
        self.save();
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let mut out = String::new();
        for (k, (c, t)) in &self.picks {
            if !k.contains(['\t', '\n']) {
                out.push_str(&format!("{k}\t{c}\t{t}\n"));
            }
        }
        crate::store::save(path.clone(), out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const DAY: u64 = 86_400;
    const NOW: u64 = 1_797_566_400;

    #[test]
    fn never_picked_adds_nothing() {
        assert_eq!(Frecency::default().boost("app:x", NOW), 0);
    }

    #[test]
    fn more_picks_boost_more_but_never_past_the_cap() {
        let mut f = Frecency::default();
        f.record("a", NOW);
        let once = f.boost("a", NOW);
        for _ in 0..200 {
            f.record("a", NOW);
        }
        let many = f.boost("a", NOW);
        assert!(once > 0 && many > once, "once {once}, many {many}");
        assert!(many < 600, "many {many}");
    }

    #[test]
    fn picks_count_every_record() {
        let mut f = Frecency::default();
        assert_eq!(f.picks("a"), 0);
        f.record("a", NOW);
        f.record("a", NOW + 1);
        f.record("b", NOW);
        assert_eq!(f.picks("a"), 2);
        assert_eq!(f.picks("b"), 1);
    }

    #[test]
    fn an_old_pick_counts_less_than_a_recent_one() {
        let mut f = Frecency::default();
        f.record("old", NOW - 60 * DAY);
        f.record("new", NOW - DAY);
        assert!(f.boost("new", NOW) > f.boost("old", NOW));
    }

    #[test]
    fn picks_survive_a_reload() {
        let path =
            std::env::temp_dir().join(format!("sextant-frecency-{}/picks.tsv", std::process::id()));
        let mut f = Frecency::load(path.clone());
        f.record("app:firefox", NOW);
        f.record("app:firefox", NOW);
        crate::store::flush();
        let again = Frecency::load(path.clone());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        assert_eq!(again.boost("app:firefox", NOW), f.boost("app:firefox", NOW));
        assert!(again.boost("app:firefox", NOW) > 0);
    }
}
