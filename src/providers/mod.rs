//! Search providers. Each turns a query into scored items and says what Enter
//! does with one. Providers never touch the UI or spawn anything themselves:
//! they return an [`Outcome`] and the app carries it out, so they test without
//! a display.

pub mod answers;
pub mod apps;

use cosmic::widget::icon;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderId {
    Apps,
    Answers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    App,
    Answer,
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
    Launch { exec: String, app_id: String, terminal: bool },
    Copy(String),
    Nothing,
}

pub trait Provider {
    fn id(&self) -> ProviderId;
    /// Runs on every keystroke on the UI thread: must return within about 1 ms.
    fn query(&mut self, query: &str) -> Vec<Item>;
    fn activate(&self, item: &Item) -> Outcome;
}
