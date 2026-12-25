//! Deletions that can still be undone. What is held is only hidden; it is deleted when the
//! time to undo is over. A service that stops before then leaves it where it was.

use crate::providers::commands;
use crate::providers::{Item, Kind};

#[derive(Debug, Default)]
pub struct Held {
    /// Clipboard rows by key, with the time of the copy when they were removed.
    clips: Vec<(String, i64)>,
    commands: Vec<String>,
    /// Everything at once, not rows one by one.
    cleared: bool,
}

impl Held {
    /// The whole history as it is now.
    pub fn cleared(clips: Vec<(String, i64)>, commands: Vec<String>) -> Held {
        Held {
            clips,
            commands,
            cleared: true,
        }
    }

    pub fn clip(&mut self, key: &str, time: i64) {
        self.clips.push((key.to_string(), time));
    }

    pub fn command(&mut self, command: &str) {
        self.commands.push(command.to_string());
    }

    pub fn is_empty(&self) -> bool {
        !self.cleared && self.clips.is_empty() && self.commands.is_empty()
    }

    /// Whether the row is held, and so not to be listed.
    pub fn hides(&self, item: &Item) -> bool {
        if item.kind == Kind::Clip {
            return self.clips.iter().any(|(k, _)| *k == item.key);
        }
        commands::is_past(item)
            && commands::command_of(item).is_some_and(|c| self.commands.iter().any(|h| h == c))
    }

    /// What the line with Undo says.
    pub fn label(&self) -> String {
        let n = self.clips.len() + self.commands.len();
        match (self.cleared, n) {
            (true, _) => "History cleared".to_string(),
            (false, 1) => "Deleted".to_string(),
            (false, n) => format!("{n} deleted"),
        }
    }

    /// Deletes what is held. A copy made again since it was removed is a new one and stays:
    /// `time_of` gives the time the history has for a key now.
    pub fn delete(
        self,
        time_of: impl Fn(&str) -> Option<i64>,
        mut clip: impl FnMut(&str),
        mut command: impl FnMut(&str),
    ) {
        for (key, time) in &self.clips {
            if time_of(key) == Some(*time) {
                clip(key);
            }
        }
        self.commands.iter().for_each(|c| command(c));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ProviderId;

    fn item(kind: Kind, key: &str) -> Item {
        Item {
            provider: ProviderId::Clipboard,
            key: key.to_string(),
            title: String::new(),
            subtitle: None,
            icon: None,
            score: 0,
            kind,
        }
    }

    #[test]
    fn held_rows_are_hidden_and_others_are_not() {
        let mut held = Held::default();
        assert!(held.is_empty());
        held.clip("clip:4", 10);
        held.command("make all");
        assert!(held.hides(&item(Kind::Clip, "clip:4")));
        assert!(!held.hides(&item(Kind::Clip, "clip:5")));
        assert!(held.hides(&item(Kind::Command, "ran:make all")));
        assert!(held.hides(&item(Kind::Command, "ran?:make all")));
        // The command as typed now is not the earlier one.
        assert!(!held.hides(&item(Kind::Command, "run:make all")));
        assert!(!held.hides(&item(Kind::Command, "ran:make")));
    }

    #[test]
    fn the_line_says_what_was_removed() {
        let mut held = Held::default();
        held.clip("clip:1", 1);
        assert_eq!(held.label(), "Deleted");
        held.command("ls");
        assert_eq!(held.label(), "2 deleted");
        assert_eq!(
            Held::cleared(Vec::new(), Vec::new()).label(),
            "History cleared"
        );
        assert!(!Held::cleared(Vec::new(), Vec::new()).is_empty());
    }

    #[test]
    fn a_copy_made_again_since_the_removal_is_not_deleted() {
        let held = Held::cleared(
            vec![
                ("clip:1".into(), 100),
                ("clip:2".into(), 200),
                ("clip:3".into(), 300),
            ],
            vec!["ls".into()],
        );
        let mut clips = Vec::new();
        let mut run = Vec::new();
        held.delete(
            |key| match key {
                "clip:1" => Some(100),
                "clip:2" => Some(250),
                _ => None,
            },
            |key| clips.push(key.to_string()),
            |c| run.push(c.to_string()),
        );
        assert_eq!(clips, ["clip:1"]);
        assert_eq!(run, ["ls"]);
    }
}
