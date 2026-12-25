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
    let mut name = rest.unwrap_or_default().trim();
    // A signal typed as the command line takes it: this kill is the ordinary one.
    if verb == Verb::Kill {
        let (first, rest) = name.split_once(char::is_whitespace).unwrap_or((name, ""));
        if signal(first) {
            name = rest.trim_start();
        }
    }
    Some(Words { verb, name })
}

/// `-9`, `-KILL`, `-SIGTERM` and the like.
fn signal(word: &str) -> bool {
    let Some(word) = word.strip_prefix('-') else {
        return false;
    };
    let upper = word.to_ascii_uppercase();
    let name = upper.strip_prefix("SIG").unwrap_or(&upper);
    (!word.is_empty() && word.bytes().all(|b| b.is_ascii_digit()))
        || ["KILL", "TERM", "INT", "HUP", "QUIT"].contains(&name)
}

const KEY: &str = "stop:";
const WAIT_KEY: &str = "stop?:";
const OFFER_KEY: &str = "stop?:offer:";
/// What puts apps above programs without windows.
const APP_RANK: u32 = 1_000_000_000;

/// The row a card's click put in the launcher.
pub fn offered(item: &Item) -> bool {
    item.key.starts_with(OFFER_KEY)
}

/// A row the user has to move to before Enter acts on it.
pub fn cautious(item: &Item) -> bool {
    item.key.starts_with(WAIT_KEY)
}

/// Whether `typed` is a whole name, or whole words of one.
fn whole_word(typed: &str, name: &str) -> bool {
    let words = |s: &str| -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let (typed_words, name_words) = (words(typed), words(name));
    typed.eq_ignore_ascii_case(name)
        || (!typed_words.is_empty() && typed_words.iter().all(|w| name_words.contains(w)))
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
    let count = |n: usize, one: &str, many: &str| {
        if n == 1 {
            format!("1 {one}")
        } else {
            format!("{n} {many}")
        }
    };
    let processes = program.processes.len();
    let mut parts = Vec::new();
    if processes > 0 {
        parts.push(memory_text(program.memory));
    }
    if program.copies > 1 {
        parts.push(count(program.copies, "copy", "copies"));
    }
    if program.ends > 0 {
        parts.push(format!(
            "ends {}",
            count(program.ends, "process", "processes")
        ));
    } else if verb == Verb::Quit && program.windows.len() > 1 {
        parts.push(count(program.windows.len(), "window", "windows"));
    } else if processes > 0 && (verb == Verb::Kill || processes > 1) {
        parts.push(count(processes, "process", "processes"));
    }
    if verb == Verb::Quit && program.ends_unasked {
        parts.push("ends without asking".to_string());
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
    /// A worker is reading.
    reading: bool,
}

/// How long a read list serves further keys.
const FRESH: Duration = Duration::from_secs(3);

fn program_icon(program: &Program) -> icon::Handle {
    let name = program.icon.as_deref();
    apps::icon_handle(name.unwrap_or("application-x-executable"))
}

/// The list shared between the provider and the workers that read it.
#[derive(Clone)]
pub struct Reader {
    cache: Arc<Mutex<Cache>>,
    windows: windows::Handle,
    /// A force quit a card was clicked for, and until when it is offered.
    offered: Arc<Mutex<Option<(Program, Instant)>>>,
}

impl Reader {
    /// Whether the list wants reading and no worker is at it; the caller then calls
    /// [`Reader::read`] on one.
    pub fn claim(&self) -> bool {
        self.cache.lock().is_ok_and(|mut c| {
            let claimed = !c.reading && c.read_at.is_none_or(|at| at.elapsed() > FRESH);
            c.reading |= claimed;
            claimed
        })
    }

    pub fn forget(&self) {
        if let Ok(mut c) = self.cache.lock() {
            *c = Cache {
                reading: c.reading,
                ..Cache::default()
            };
        }
    }

    /// Reads processes, windows and apps. Takes tens of milliseconds: for a worker.
    pub fn read(&self) {
        let started = Instant::now();
        let (programs, icons) = stop::list(&self.windows);
        let list = programs
            .into_iter()
            .map(|program| Listed {
                icon: Some(program_icon(&program)),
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
            c.reading = false;
        }
    }

    /// Holds a force quit of `program` for the launcher to show until `until`.
    pub fn offer(&self, program: Program, until: Instant) {
        if let Ok(mut offered) = self.offered.lock() {
            *offered = Some((program, until));
        }
    }

    /// The held force quit's program, while its time lasts and a process of it runs.
    fn offered(&self) -> Option<Program> {
        let offered = self.offered.lock().ok()?;
        let (program, until) = offered.as_ref()?;
        let running = || {
            program
                .processes
                .iter()
                .any(|&(pid, start)| proc::Held::open(pid, start).is_some_and(|p| p.running()))
        };
        (Instant::now() < *until && running()).then(|| program.clone())
    }

    /// The held force quit as a row.
    pub fn offer_row(&self) -> Option<Item> {
        let program = self.offered()?;
        Some(Item {
            provider: ProviderId::Programs,
            key: format!("{OFFER_KEY}{}", program.key),
            title: format!("Force quit {}", program.name),
            subtitle: Some(detail(&program, Verb::Kill)),
            icon: Some(program_icon(&program)),
            score: 0,
            kind: Kind::ForceQuit,
        })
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
                offered: Arc::default(),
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
            // A part of a name is not enough to force a program on a plain Enter.
            let waits = words.name.is_empty()
                || match words.verb {
                    // Or one that takes other programs with it.
                    Verb::Quit => p.ends_unasked || p.ends > 0,
                    Verb::Kill => !std::iter::once(&p.name)
                        .chain(&p.aliases)
                        .any(|n| whole_word(words.name, n)),
                };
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
            let verb = match words.verb {
                Verb::Quit => "quit",
                Verb::Kill => "kill",
            };
            let start = if waits { WAIT_KEY } else { KEY };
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
        if let Some(key) = item.key.strip_prefix(OFFER_KEY) {
            return match self.reader.offered().filter(|p| p.key == key) {
                Some(program) => Outcome::Stop {
                    force: true,
                    program: Box::new(program),
                },
                None => Outcome::Nothing,
            };
        }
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
        let words = |q| parse(q).map(|w| (w.verb, w.name));
        assert_eq!(words("kill"), Some((Verb::Kill, "")));
        assert_eq!(words("Quit "), Some((Verb::Quit, "")));
        assert_eq!(words(" kill  big app "), Some((Verb::Kill, "big app")));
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

    fn waits(list: &[Listed], query: &str) -> Vec<(String, bool)> {
        let mut items = rows(&mut Fuzzy::default(), list, &parse(query).unwrap());
        items.sort_by(|a, b| b.score.cmp(&a.score).then(a.title.cmp(&b.title)));
        items
            .into_iter()
            .map(|i| {
                let wait = cautious(&i);
                (i.title, wait)
            })
            .collect()
    }

    #[test]
    fn with_nothing_typed_after_the_word_every_row_waits_to_be_chosen() {
        for q in ["quit", "quit ", "kill", "kill  "] {
            assert!(waits(&list(), q).iter().all(|(_, w)| *w), "{q}");
        }
        assert!(waits(&list(), "quit edit").iter().all(|(_, w)| !*w));
    }

    #[test]
    fn a_force_quit_takes_the_selection_only_for_a_whole_word_of_the_name() {
        let mut l = list();
        l.push(listed("Switchboard", true, 1, 1, 10));
        l.push(listed("Bill Tracker", true, 1, 1, 10));
        let one = |q: &str| waits(&l, q).remove(0);
        assert_eq!(one("kill switch"), ("Switchboard".to_string(), true));
        assert_eq!(one("kill switchboard"), ("Switchboard".to_string(), false));
        assert_eq!(one("kill bill"), ("Bill Tracker".to_string(), false));
        assert_eq!(one("kill edit"), ("Editor".to_string(), true));
        // Quitting asks first, so part of a name is enough.
        assert_eq!(one("quit switch"), ("Switchboard".to_string(), false));
    }

    #[test]
    fn a_row_that_ends_without_asking_says_so_and_waits() {
        let mut l = list();
        l[1].program.ends_unasked = true;
        assert_eq!(
            detail(&l[1].program, Verb::Quit),
            "2.0 GB · 12 processes · ends without asking"
        );
        assert_eq!(waits(&l, "quit browser"), [("Browser".to_string(), true)]);
        assert_eq!(waits(&l, "kill browser"), [("Browser".to_string(), false)]);
    }

    #[test]
    fn a_row_says_how_much_ends() {
        let mut l = list();
        l[0].program.windows.clear();
        assert_eq!(
            detail(&l[0].program, Verb::Kill),
            "50 MB · 1 process · unsaved work is lost"
        );
        let mut many = l[1].program.clone();
        many.copies = 8;
        assert_eq!(
            detail(&many, Verb::Quit),
            "2.0 GB · 8 copies · 12 processes"
        );
        many.ends = 30;
        assert_eq!(
            detail(&many, Verb::Kill),
            "2.0 GB · 8 copies · ends 30 processes · unsaved work is lost"
        );
    }

    #[test]
    fn a_mark_without_a_letter_or_digit_names_nothing_and_a_leading_signal_is_left_out() {
        let l = vec![listed("zz-dashed (test).", true, 1, 1, 10)];
        for q in ["kill -", "kill .", "kill (", "kill -9"] {
            assert!(waits(&l, q).iter().all(|(_, w)| *w), "{q}");
        }
        let name = |q| parse(q).map(|w| w.name);
        for q in [
            "kill -9 firefox",
            "kill -KILL firefox",
            "kill -TERM  firefox",
            "kill -sigkill firefox",
        ] {
            assert_eq!(name(q), Some("firefox"), "{q}");
        }
        assert_eq!(name("kill -9"), Some(""));
        assert_eq!(name("kill -dashed"), Some("-dashed"));
    }

    #[test]
    fn a_quit_that_ends_other_processes_waits_and_says_what_ends() {
        let mut l = vec![listed("tmux: server", false, 1, 0, 3)];
        l[0].program.ends = 7;
        assert_eq!(detail(&l[0].program, Verb::Quit), "3 MB · ends 7 processes");
        assert_eq!(waits(&l, "quit tmux"), [("tmux: server".to_string(), true)]);
    }

    fn reader() -> Programs {
        Programs::new(windows::Windows::empty().handle())
    }

    #[test]
    fn a_held_force_quit_is_a_row_that_waits_while_its_processes_run() {
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", child.id())).unwrap();
        let start = proc::parse_stat(&stat).unwrap().start;
        let program = Program {
            key: "zz".into(),
            name: "Zz".into(),
            processes: vec![(child.id() as i32, start)],
            ..Program::default()
        };
        let programs = reader();
        let held = programs.reader();
        assert!(held.offer_row().is_none());
        held.offer(program.clone(), Instant::now() + Duration::from_secs(60));
        let row = held.offer_row().unwrap();
        assert_eq!(row.title, "Force quit Zz");
        assert_eq!(row.kind, Kind::ForceQuit);
        assert!(cautious(&row));
        assert_eq!(
            programs.activate(&row),
            Outcome::Stop {
                force: true,
                program: Box::new(program.clone()),
            }
        );
        // Past its time.
        held.offer(program.clone(), Instant::now());
        assert!(held.offer_row().is_none());
        assert_eq!(programs.activate(&row), Outcome::Nothing);
        // Its processes are gone.
        held.offer(program, Instant::now() + Duration::from_secs(60));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(held.offer_row().is_none());
    }
}
