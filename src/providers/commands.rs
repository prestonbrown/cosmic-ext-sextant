//! `> command` (also `:`, `t:` and `run `): runs a shell command on Enter, and lists earlier
//! ones. Nothing runs from typing or pasting alone.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use cosmic::widget::icon;

use super::{Item, Kind, Outcome, Preview, Provider, ProviderId};
use crate::fuzzy::Fuzzy;
use crate::history::History;

#[derive(Debug, PartialEq, Eq)]
pub struct Words<'a> {
    pub command: &'a str,
    /// Two spaces after the mark: run it, keep no record of it.
    pub private: bool,
}

/// The command in a query that starts with a command mark.
pub fn parse(query: &str) -> Option<Words<'_>> {
    let query = query.trim_start();
    let rest = [">", ":", "t:"]
        .iter()
        .find_map(|mark| query.strip_prefix(mark))
        .or_else(|| query.strip_prefix("run").filter(|r| r.starts_with(' ')))?;
    Some(Words {
        command: rest.trim(),
        private: rest.starts_with("  "),
    })
}

/// The commands run before, newest last, readable by this user only.
#[derive(Clone)]
pub struct Store(Arc<Mutex<History>>);

impl Store {
    pub fn load(path: PathBuf) -> Store {
        Store(Arc::new(Mutex::new(History::load(path))))
    }

    pub fn default_path() -> PathBuf {
        History::default_path().with_file_name("commands.txt")
    }

    pub fn record(&self, words: &Words) {
        if !words.private
            && let Ok(mut h) = self.0.lock()
        {
            h.push(words.command);
        }
    }

    /// Keeps `command`, run from `query`, unless the query asks for no record. True when
    /// it was left out.
    pub fn record_typed(&self, query: &str, command: &str) -> bool {
        let private = parse(query).is_some_and(|w| w.private);
        self.record(&Words { command, private });
        private
    }

    pub fn remove(&self, command: &str) {
        if let Ok(mut h) = self.0.lock() {
            h.remove(command);
        }
    }

    pub fn clear(&self) {
        if let Ok(mut h) = self.0.lock() {
            h.clear();
        }
    }

    fn newest_first(&self) -> Vec<String> {
        self.0.lock().map_or_else(
            |_| Vec::new(),
            |h| (0..).map_while(|i| h.get(i).map(str::to_string)).collect(),
        )
    }
}

const TYPED_KEY: &str = "run:";
const PAST_KEY: &str = "ran:";
const WAIT_KEY: &str = "ran?:";

/// The command of a row.
pub fn command_of(item: &Item) -> Option<&str> {
    item.key
        .strip_prefix(TYPED_KEY)
        .or_else(|| item.key.strip_prefix(PAST_KEY))
        .or_else(|| item.key.strip_prefix(WAIT_KEY))
}

/// Whether the row is an earlier command, which can be removed.
pub fn is_past(item: &Item) -> bool {
    item.key.starts_with(PAST_KEY) || cautious(item)
}

/// Whether the row waits to be chosen: an earlier command listed with nothing typed.
pub fn cautious(item: &Item) -> bool {
    item.key.starts_with(WAIT_KEY)
}

pub struct Commands {
    store: Store,
    icon: icon::Handle,
    fuzzy: Fuzzy,
}

impl Commands {
    pub fn new(store: Store) -> Commands {
        Commands {
            store,
            icon: icon::from_name("utilities-terminal").size(32).handle(),
            fuzzy: Fuzzy::default(),
        }
    }

    fn row(&self, start: &str, command: &str, subtitle: &str, score: u32) -> Item {
        Item {
            provider: ProviderId::Commands,
            key: format!("{start}{command}"),
            title: command.to_string(),
            subtitle: Some(subtitle.to_string()),
            icon: Some(self.icon.clone()),
            score,
            kind: Kind::Command,
        }
    }
}

impl Provider for Commands {
    fn id(&self) -> ProviderId {
        ProviderId::Commands
    }

    /// The typed command first, then earlier ones that match it, newest first.
    fn query(&mut self, query: &str) -> Vec<Item> {
        let Some(words) = parse(query) else {
            return Vec::new();
        };
        let mut items = Vec::new();
        if !words.command.is_empty() {
            let note = if words.private {
                "Run in a terminal · not kept"
            } else {
                "Run in a terminal"
            };
            items.push(self.row(TYPED_KEY, words.command, note, u32::MAX));
        }
        let prepared = self.fuzzy.prepare(words.command);
        for (age, command) in self.store.newest_first().iter().enumerate() {
            if command == words.command {
                continue;
            }
            if let Some(q) = &prepared
                && self.fuzzy.score(q, command).is_none()
            {
                continue;
            }
            let score = u32::MAX - 1 - age as u32;
            // With nothing typed, a plain Enter must not run whatever ran last.
            let start = if words.command.is_empty() {
                WAIT_KEY
            } else {
                PAST_KEY
            };
            items.push(self.row(start, command, "Run again", score));
        }
        items
    }

    fn activate(&self, item: &Item) -> Outcome {
        command_of(item).map_or(Outcome::Nothing, |c| Outcome::Command(c.to_string()))
    }

    fn preview(&self, item: &Item) -> Preview {
        Preview {
            description: item.subtitle.clone(),
            body: command_of(item).map(str::to_string).into_iter().collect(),
            ..Preview::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(q: &str) -> Option<(&str, bool)> {
        parse(q).map(|w| (w.command, w.private))
    }

    #[test]
    fn every_mark_starts_a_command_and_two_spaces_keep_it_out() {
        assert_eq!(parsed("> ls -l"), Some(("ls -l", false)));
        assert_eq!(parsed(">ls"), Some(("ls", false)));
        assert_eq!(parsed(": ls"), Some(("ls", false)));
        assert_eq!(parsed("t: ls"), Some(("ls", false)));
        assert_eq!(parsed("run ls"), Some(("ls", false)));
        assert_eq!(parsed(">  secret"), Some(("secret", true)));
        assert_eq!(parsed("run  secret"), Some(("secret", true)));
        assert_eq!(parsed(">"), Some(("", false)));
        for q in ["ls", "run", "runner x", "t ls", "term"] {
            assert_eq!(parsed(q), None, "{q}");
        }
    }

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::load(dir.path().join("commands.txt"));
        (dir, store)
    }

    fn rows(commands: &mut Commands, q: &str) -> Vec<(String, String)> {
        commands
            .query(q)
            .into_iter()
            .map(|i| (i.title, i.subtitle.unwrap()))
            .collect()
    }

    #[test]
    fn earlier_commands_come_back_and_a_private_one_is_never_written() {
        let (dir, store) = store();
        for q in ["> make test", "> ls -l", ">  token abc"] {
            store.record(&parse(q).unwrap());
        }
        crate::store::flush();
        let path = dir.path().join("commands.txt");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "make test\nls -l\n"
        );
        let mut c = Commands::new(store.clone());
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(
            rows(&mut c, ">"),
            [pair("ls -l", "Run again"), pair("make test", "Run again")]
        );
        assert_eq!(
            rows(&mut c, "> mak"),
            [
                pair("mak", "Run in a terminal"),
                pair("make test", "Run again")
            ]
        );
        // The typed command is not listed twice.
        assert_eq!(
            rows(&mut c, "> ls -l"),
            [pair("ls -l", "Run in a terminal")]
        );
        store.remove("make test");
        assert_eq!(rows(&mut c, ">"), [pair("ls -l", "Run again")]);
        store.clear();
        assert!(rows(&mut c, ">").is_empty());
        crate::store::flush();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
    }

    #[test]
    fn enter_carries_the_command_as_typed() {
        let (_dir, store) = store();
        let mut c = Commands::new(store);
        let item = c.query("> echo 'a b' | wc -c").remove(0);
        assert_eq!(
            c.activate(&item),
            Outcome::Command("echo 'a b' | wc -c".into())
        );
    }

    #[test]
    fn an_earlier_command_listed_with_nothing_typed_waits_to_be_chosen() {
        let (_dir, store) = store();
        store.record_typed("> make", "make");
        let mut c = Commands::new(store);
        for q in [">", "> ", ":", "t:", "run "] {
            let rows = c.query(q);
            assert_eq!(rows.len(), 1, "{q}");
            assert!(cautious(&rows[0]), "{q}");
            assert!(is_past(&rows[0]) && command_of(&rows[0]) == Some("make"));
        }
        assert!(c.query("> mak").iter().all(|i| !cautious(i)));
    }

    #[test]
    fn a_command_typed_after_two_spaces_is_not_recorded() {
        let (dir, store) = store();
        assert!(store.record_typed(">  token abc", "token abc"));
        // The same when an earlier row is run from such a query.
        assert!(store.record_typed("run  tok", "token xyz"));
        assert!(!store.record_typed("> ls", "ls"));
        crate::store::flush();
        let path = dir.path().join("commands.txt");
        assert_eq!(std::fs::read_to_string(path).unwrap(), "ls\n");
    }
}
