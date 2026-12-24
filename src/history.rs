//! Searches the user acted on, newest last, for Up-arrow recall. Kept in
//! `$XDG_STATE_HOME/cosmic-ext-sextant/history.txt`, one per line.

use std::path::PathBuf;

const MAX: usize = 50;

#[derive(Debug, Default)]
pub struct History {
    entries: Vec<String>,
    path: Option<PathBuf>,
}

impl History {
    pub fn load(path: PathBuf) -> History {
        let entries = std::fs::read_to_string(&path)
            .map(|t| {
                t.lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        History {
            entries,
            path: Some(path),
        }
    }

    pub fn default_path() -> PathBuf {
        crate::frecency::Frecency::default_path().with_file_name("history.txt")
    }

    /// Records a search; a repeat moves to the newest place.
    pub fn push(&mut self, query: &str) {
        let q = query.trim();
        if q.is_empty() || q.contains('\n') {
            return;
        }
        self.entries.retain(|e| e != q);
        self.entries.push(q.to_string());
        if self.entries.len() > MAX {
            self.entries.drain(..self.entries.len() - MAX);
        }
        self.save();
    }

    pub fn remove(&mut self, entry: &str) {
        self.entries.retain(|e| e != entry);
        self.save();
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.save();
    }

    fn save(&self) {
        if let Some(path) = &self.path {
            let lines: String = self.entries.iter().map(|e| format!("{e}\n")).collect();
            crate::store::save(path.clone(), lines);
        }
    }

    /// The entry `back` steps from the newest (0 = newest).
    pub fn get(&self, back: usize) -> Option<&str> {
        self.entries.iter().rev().nth(back).map(String::as_str)
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_first_and_a_repeat_moves_to_the_front() {
        let mut h = History::default();
        for q in ["firefox", "5 miles in km", "firefox"] {
            h.push(q);
        }
        assert_eq!(
            (h.get(0), h.get(1), h.get(2)),
            (Some("firefox"), Some("5 miles in km"), None)
        );
    }

    #[test]
    fn blank_searches_are_not_kept_and_the_list_is_capped() {
        let mut h = History::default();
        h.push("   ");
        assert_eq!(h.len(), 0);
        for i in 0..60 {
            h.push(&format!("q{i}"));
        }
        assert_eq!(h.len(), MAX);
        assert_eq!(h.get(0), Some("q59"));
        assert_eq!(h.get(MAX - 1), Some("q10"));
    }

    #[test]
    fn history_survives_a_reload() {
        let path = std::env::temp_dir().join(format!(
            "sextant-history-{}/history.txt",
            std::process::id()
        ));
        let mut h = History::load(path.clone());
        h.push("time in paris");
        h.push("gh libcosmic");
        crate::store::flush();
        let again = History::load(path.clone());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        assert_eq!(
            (again.get(0), again.get(1)),
            (Some("gh libcosmic"), Some("time in paris"))
        );
    }
}
