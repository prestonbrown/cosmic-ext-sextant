//! Search providers. Each turns a query into scored items and says what Enter
//! does with one. Providers never touch the UI or spawn anything themselves:
//! they return an [`Outcome`] and the app carries it out, so they test without
//! a display.

pub mod actions;
pub mod answers;
pub mod apps;
pub mod commands;
pub mod files;
pub mod paths;
pub mod programs;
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
    Commands,
    Programs,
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
    /// A shell command.
    Command,
    /// A running program to close.
    Quit,
    /// A running program to force.
    ForceQuit,
}

/// A row that is never chosen for the user: Enter acts on it once they move to it.
pub fn cautious(item: &Item) -> bool {
    programs::cautious(item) || commands::cautious(item)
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
    /// Runs a shell command.
    Command(String),
    /// Closes a running program, or forces it.
    Stop {
        force: bool,
        program: Box<programs::table::Program>,
    },
    /// Empties the clipboard history, keeping pinned entries; the app does it, with Undo.
    ClearClipboard,
    /// Points Super at Sextant (true) or back; the app does it, with Undo.
    SuperKey(bool),
    /// The provider already did it (raised a window, say).
    Done,
    Nothing,
}

/// What the preview pane shows for a row beyond its title. Built from what the
/// provider already holds in memory; anything slower (file metadata, related
/// conversions) arrives later through the app.
#[derive(Debug, Clone, Default)]
pub struct Preview {
    /// A larger icon than the row's, when the provider can look one up.
    pub icon: Option<icon::Handle>,
    /// A picture of the file itself, once a thumbnail is found; shown in place of the icon.
    pub thumbnail: Option<crate::thumb_image::PanePicture>,
    /// What a picture is being made of off the UI thread: a copied image's stored PNG, or a
    /// file that a thumbnailer takes. Its place is kept free until it arrives as `thumbnail`.
    pub picture_source: Option<std::path::PathBuf>,
    /// The pane's title, when it differs from the row's.
    pub title: Option<String>,
    /// One line under the title.
    pub description: Option<String>,
    /// Lines of text below the actions: a clipboard entry, related conversions.
    pub body: Vec<String>,
    /// Label and value pairs at the bottom.
    pub facts: Vec<(String, String)>,
    /// What Enter does, when the row's kind alone doesn't say.
    pub enter: Option<&'static str>,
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
    /// Apps to open a file with: the `openers` for its type, or with a query
    /// any app that matches and takes files. Only the apps provider has any.
    fn open_with_rows(&mut self, _query: &str, _openers: &crate::open_with::Openers) -> Vec<Item> {
        Vec::new()
    }
    /// Opens the file at `path` with the app `item`.
    fn open_with(&self, _item: &Item, _path: &str) -> Outcome {
        Outcome::Nothing
    }
    /// The pane's content for `item`; by default its subtitle as the description.
    fn preview(&self, item: &Item) -> Preview {
        Preview {
            description: item.subtitle.clone(),
            ..Preview::default()
        }
    }
}
