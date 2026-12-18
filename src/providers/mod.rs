//! Search providers. Each turns a query into scored items and says what Enter
//! does with one. Providers never touch the UI or spawn anything themselves:
//! they return an [`Outcome`] and the app carries it out, so they test without
//! a display.

pub mod actions;
pub mod answers;
pub mod apps;
pub mod files;
pub mod paths;
pub mod web;
pub mod windows;

use cosmic::widget::icon;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderId {
    Apps,
    Answers,
    Windows,
    Actions,
    Files,
    Paths,
    Ai,
    Web,
    Clipboard,
    Contacts,
    Calendar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    App,
    Answer,
    Window,
    Action,
    File,
    /// A pasted path or web address.
    Path,
    Ask,
    Web,
    Clip,
    Contact,
    Event,
}

#[derive(Debug, Clone)]
pub struct Item {
    pub provider: ProviderId,
    /// Stable identity, for frecency and for keeping the selection when results change.
    pub key: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub icon: Option<icon::Handle>,
    /// Match quality from the provider; the engine adds frecency.
    pub score: u32,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Launch {
        exec: String,
        app_id: String,
        terminal: bool,
    },
    Copy(String),
    /// Starts a program (argv), detached.
    Spawn(Vec<String>),
    /// The provider already did it (raised a window, say).
    Done,
    Nothing,
}

pub trait Provider {
    fn id(&self) -> ProviderId;
    /// Runs on every keystroke on the UI thread: must return within about 1 ms.
    fn query(&mut self, query: &str) -> Vec<Item>;
    fn activate(&self, item: &Item) -> Outcome;
    /// What Ctrl-Enter does with `item`, when it differs from Enter.
    fn secondary(&self, _item: &Item) -> Option<Outcome> {
        None
    }
}
