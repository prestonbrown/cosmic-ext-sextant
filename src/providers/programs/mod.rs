//! "quit name" and "kill name": the running programs, closed the normal way or forced.
//! The process list is read on a worker once the words are typed; queries match what was
//! last read.

mod proc;
pub mod stop;
pub mod table;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cosmic::widget::icon;

use super::{Item, Kind, Outcome, Preview, Provider, ProviderId, apps, windows};
use crate::fuzzy::{Fuzzy, is_typo};
use table::Program;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Quit,
    Kill,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Words<'a> {
    pub verb: Verb,
    pub name: &'a str,
    /// The word stands alone, with no space after it: it may be the start of a longer one.
    pub bare: bool,
}

/// `quit name` or `kill name`, the word typed whole.
pub fn parse(query: &str) -> Option<Words<'_>> {
    let query = query.trim_start();
    let (word, rest) = match query.split_once(char::is_whitespace) {
        Some((word, rest)) => (word, Some(rest)),
        None => (query, None),
    };
    let verb = if word.eq_ignore_ascii_case("quit") {
        Verb::Quit
    } else if word.eq_ignore_ascii_case("kill") {
        Verb::Kill
    } else {
        return None;
    };
    Some(Words {
        verb,
        name: rest.unwrap_or_default().trim(),
        bare: rest.is_none(),
    })
}

const KEY: &str = "stop:";
const BARE_KEY: &str = "stop?:";
/// What puts apps above programs without windows.
const APP_RANK: u32 = 1_000_000_000;

/// A row the user has to move to before Enter acts on it: the word alone may be the start of
/// something else.
pub fn cautious(item: &Item) -> bool {
    item.key.starts_with(BARE_KEY)
}

pub fn memory_text(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1000.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else {
        format!("{} MB", mb.round().max(1.0))
    }
}

/// A row's second line.
pub fn detail(program: &Program, verb: Verb) -> String {
    let mut parts = Vec::new();
    if !program.processes.is_empty() {
        parts.push(memory_text(program.memory));
    }
    if program.windows.len() > 1 {
        parts.push(format!("{} windows", program.windows.len()));
    } else if program.processes.len() > 1 {
        parts.push(format!("{} processes", program.processes.len()));
    }
    if verb == Verb::Kill {
        parts.push("unsaved work is lost".to_string());
    }
    parts.join(" · ")
}

#[derive(Clone)]
struct Listed {
    program: Program,
    icon: Option<icon::Handle>,
}

#[derive(Default)]
struct Cache {
    list: Vec<Listed>,
    read_at: Option<Instant>,
}

/// How long a read list serves further keys.
const FRESH: Duration = Duration::from_secs(3);

/// The list shared between the provider and the workers that read it.
#[derive(Clone)]
pub struct Reader {
    cache: Arc<Mutex<Cache>>,
    windows: windows::Handle,
}

impl Reader {
    pub fn stale(&self) -> bool {
        self.cache
            .lock()
            .is_ok_and(|c| c.read_at.is_none_or(|at| at.elapsed() > FRESH))
    }

    pub fn forget(&self) {
        if let Ok(mut c) = self.cache.lock() {
            *c = Cache::default();
        }
    }

    /// Reads processes, windows and apps. Takes tens of milliseconds: for a worker.
    pub fn read(&self) {
        let started = Instant::now();
        let (programs, icons) = stop::list(&self.windows);
        let list = programs
            .into_iter()
            .map(|program| Listed {
                icon: Some(apps::icon_handle(
                    program
                        .icon
                        .as_deref()
                        .unwrap_or("application-x-executable"),
                )),
                program,
            })
            .collect::<Vec<_>>();
        crate::ipc::log(&format!(
            "read {} programs among {icons} apps in {:.1} ms",
            list.len(),
            started.elapsed().as_secs_f64() * 1000.0
        ));
        if let Ok(mut c) = self.cache.lock() {
            c.list = list;
            c.read_at = Some(Instant::now());
        }
    }

    pub fn windows(&self) -> windows::Handle {
        self.windows.clone()
    }
}

pub struct Programs {
    reader: Reader,
    fuzzy: Fuzzy,
}

impl Programs {
    pub fn new(windows: windows::Handle) -> Programs {
        Programs {
            reader: Reader {
                cache: Arc::default(),
                windows,
            },
            fuzzy: Fuzzy::default(),
        }
    }

    pub fn reader(&self) -> Reader {
        self.reader.clone()
    }
}

/// The rows for `words` among `list`, scored: apps above the rest; with no name, only apps,
/// the heaviest first for `kill`.
fn rows(fuzzy: &mut Fuzzy, list: &[Listed], words: &Words) -> Vec<Item> {
    let prepared = fuzzy.prepare(words.name);
    list.iter()
        .filter_map(|listed| {
            let p = &listed.program;
            // Nothing to force without a process.
            if words.verb == Verb::Kill && p.processes.is_empty() {
                return None;
            }
            let score = match &prepared {
                Some(q) => {
                    let mut best = fuzzy.name_score(q, &p.name);
                    for alias in &p.aliases {
                        best = best.max(fuzzy.score(q, alias));
                    }
                    // A guess is not good enough to stop a program.
                    let best = best.filter(|&s| !is_typo(s))?;
                    best + if p.app { APP_RANK } else { 0 }
                }
                None if !p.app => return None,
                None if words.verb == Verb::Kill => u32::try_from(p.memory / 1024)
                    .unwrap_or(u32::MAX)
                    .max(1_000),
                None => 1_000,
            };
            let (verb, start) = match words.verb {
                Verb::Quit => ("quit", if words.bare { BARE_KEY } else { KEY }),
                Verb::Kill => ("kill", if words.bare { BARE_KEY } else { KEY }),
            };
            Some(Item {
                provider: ProviderId::Programs,
                key: format!("{start}{verb}:{}", p.key),
                title: p.name.clone(),
                subtitle: Some(detail(p, words.verb)),
                icon: listed.icon.clone(),
                score,
                kind: match words.verb {
                    Verb::Quit => Kind::Quit,
                    Verb::Kill => Kind::ForceQuit,
                },
            })
        })
        .collect()
}

impl Provider for Programs {
    fn id(&self) -> ProviderId {
        ProviderId::Programs
    }

    fn query(&mut self, query: &str) -> Vec<Item> {
        let Some(words) = parse(query) else {
            return Vec::new();
        };
        let Ok(cache) = self.reader.cache.lock() else {
            return Vec::new();
        };
        rows(&mut self.fuzzy, &cache.list, &words)
    }

    fn activate(&self, item: &Item) -> Outcome {
        let Some((verb, key)) = item
            .key
            .split_once(':')
            .and_then(|(_, rest)| rest.split_once(':'))
        else {
            return Outcome::Nothing;
        };
        let Ok(cache) = self.reader.cache.lock() else {
            return Outcome::Nothing;
        };
        let Some(listed) = cache.list.iter().find(|l| l.program.key == key) else {
            return Outcome::Nothing;
        };
        Outcome::Stop {
            force: verb == "kill",
            program: Box::new(listed.program.clone()),
        }
    }

    fn preview(&self, item: &Item) -> Preview {
        Preview {
            description: item.subtitle.clone(),
            ..Preview::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(name: &str, app: bool, processes: usize, windows: usize, mb: u64) -> Listed {
        Listed {
            program: Program {
                key: name.to_lowercase(),
                name: name.into(),
                processes: (0..processes).map(|i| (1000 + i as i32, 1)).collect(),
                windows: vec![name.to_lowercase(); windows],
                memory: mb * 1024 * 1024,
                app,
                ..Program::default()
            },
            icon: None,
        }
    }

    fn list() -> Vec<Listed> {
        vec![
            listed("Editor", true, 1, 2, 50),
            listed("Browser", true, 12, 1, 2048),
            listed("Ghost window", true, 0, 1, 0),
            listed("editor-helper", false, 1, 0, 900),
        ]
    }

    fn titles(query: &str) -> Vec<String> {
        let mut items = rows(&mut Fuzzy::default(), &list(), &parse(query).unwrap());
        items.sort_by(|a, b| b.score.cmp(&a.score).then(a.title.cmp(&b.title)));
        items.into_iter().map(|i| i.title).collect()
    }

    #[test]
    fn only_the_whole_word_counts() {
        let words = |q| parse(q).map(|w| (w.verb, w.name, w.bare));
        assert_eq!(words("kill"), Some((Verb::Kill, "", true)));
        assert_eq!(words("Quit "), Some((Verb::Quit, "", false)));
        assert_eq!(
            words(" kill  big app "),
            Some((Verb::Kill, "big app", false))
        );
        for q in ["kil", "killer", "quite", "quitter x", "qui", "", "skill x"] {
            assert_eq!(words(q), None, "{q}");
        }
    }

    #[test]
    fn with_no_name_the_running_apps_heaviest_first_to_force() {
        assert_eq!(titles("quit"), ["Browser", "Editor", "Ghost window"]);
        assert_eq!(titles("kill "), ["Browser", "Editor"]);
    }

    #[test]
    fn a_name_finds_apps_before_programs_without_windows_and_never_by_typo() {
        assert_eq!(titles("kill editor"), ["Editor", "editor-helper"]);
        assert_eq!(titles("quit ghost"), ["Ghost window"]);
        assert!(titles("kill ghost").is_empty());
        assert!(titles("kill brwoser").is_empty());
    }

    #[test]
    fn a_row_says_memory_and_how_much_there_is_of_it() {
        let l = list();
        assert_eq!(detail(&l[0].program, Verb::Quit), "50 MB · 2 windows");
        assert_eq!(
            detail(&l[1].program, Verb::Kill),
            "2.0 GB · 12 processes · unsaved work is lost"
        );
        assert_eq!(detail(&l[2].program, Verb::Quit), "");
        assert_eq!(detail(&l[3].program, Verb::Quit), "900 MB");
    }

    #[test]
    fn only_a_word_with_no_space_after_it_makes_rows_wait_to_be_chosen() {
        let first = |q| rows(&mut Fuzzy::default(), &list(), &parse(q).unwrap()).remove(0);
        assert!(cautious(&first("kill")));
        assert!(!cautious(&first("kill ")));
        assert!(!cautious(&first("kill editor")));
    }
}
