//! Stops a program: closes its windows or sends SIGTERM, or forces it with SIGKILL, and says
//! so by notification when it is still there.

use std::time::{Duration, Instant};

use super::Reader;
use super::proc::{self, Held};
use super::table::{self, Desk, Me, Proc, Program};
use crate::ipc::{self, log};
use crate::notify;
use crate::providers::{apps, windows};

fn desks() -> Vec<Desk> {
    let locales = cosmic::desktop::fde::get_languages_from_env();
    let desktops = cosmic::desktop::fde::current_desktop().unwrap_or_default();
    apps::load(cosmic::desktop::fde::default_paths(), &locales, &desktops)
        .into_iter()
        .filter(|a| !a.no_display)
        .map(|a| Desk {
            program: apps::program_name(&a.exec).map(str::to_string),
            wm_class: a.wm_class,
            id: a.id,
            name: a.name,
            icon: a.icon,
        })
        .collect()
}

/// The programs running now, and how many apps they were matched against.
pub(super) fn list(windows: &windows::Handle) -> (Vec<Program>, usize) {
    let desks = desks();
    let me = Me {
        uid: proc::uid(),
        pid: std::process::id() as i32,
    };
    let programs = table::programs(&proc::snapshot(), &windows.app_ids(), &desks, me);
    (programs, desks.len())
}

/// How long `quit` gives a program before offering to force it.
const QUIT_WAIT: Duration = Duration::from_secs(5);
const KILL_WAIT: Duration = Duration::from_secs(2);
const STEP: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// Ask its windows to close.
    Close,
    /// SIGTERM: it has no window.
    Terminate,
    /// Signal nothing and ask on a card: a window may have turned up that is its.
    Offer,
}

/// How to quit `listed`, given the same program as it is now.
pub fn plan(listed: &Program, now: Option<&Program>) -> Plan {
    let now = now.unwrap_or(listed);
    if !listed.windows.is_empty() || !now.windows.is_empty() {
        Plan::Close
    } else if now.ends_unasked && !listed.ends_unasked {
        Plan::Offer
    } else {
        Plan::Terminate
    }
}

/// What a force quit ends: the processes that were listed, and what they started that is
/// still counted as the same program.
pub fn targets(listed: &Program, now: &[Program], all: &[Proc]) -> Vec<(i32, u64)> {
    let mut out = listed.processes.clone();
    if let Some(same) = now.iter().find(|p| p.key == listed.key) {
        out.extend(
            proc::descendants(&listed.processes, all)
                .into_iter()
                .filter(|d| same.processes.contains(d) && !listed.processes.contains(d)),
        );
    }
    out
}

/// The card for a program still there after quit.
pub fn card(name: &str, open_windows: usize, asked: bool) -> (String, &'static str) {
    if open_windows > 0 {
        return (format!("{name} is still open"), "It may be asking to save.");
    }
    let what = if asked {
        "is still running"
    } else {
        "was not asked to quit"
    };
    (format!("{name} {what}"), "Force quit loses unsaved work.")
}

fn hold(processes: &[(i32, u64)]) -> Vec<Held> {
    processes
        .iter()
        .filter_map(|&(pid, start)| Held::open(pid, start))
        .collect()
}

fn wait_for(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    loop {
        if done() {
            return true;
        }
        if started.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(STEP);
    }
}

/// Carries out Enter on a row. Returns at once; the work runs on its own thread.
pub fn start(force: bool, program: Program, reader: Reader) {
    let spawned = std::thread::Builder::new()
        .name("stop".into())
        .spawn(move || {
            if force {
                force_quit(&program, &reader.windows());
            } else {
                quit(&program, &reader);
            }
        });
    if let Err(e) = spawned {
        log(&format!("cannot start stopping a program: {e}"));
    }
}

fn quit(listed: &Program, reader: &Reader) {
    let windows = &reader.windows();
    // Held first: the card later forces these, never a run started since.
    let held = hold(&listed.processes);
    let (now, _) = list(windows);
    let same = now.iter().find(|p| p.key == listed.key);
    let app_ids = same
        .filter(|p| !p.windows.is_empty())
        .map_or_else(|| listed.windows.clone(), |p| p.windows.clone());
    let plan = plan(listed, same);
    match plan {
        // Never a signal to a program with windows: it may have work to ask about.
        Plan::Close => windows.close(&app_ids),
        Plan::Terminate => {
            for p in &held {
                if let Err(e) = p.signal(libc::SIGTERM) {
                    log(&format!("cannot ask a program to quit: {e}"));
                }
            }
        }
        Plan::Offer => {}
    }
    let gone = wait_for(QUIT_WAIT, || {
        held.iter().all(|p| !p.running()) && windows.open_among(&app_ids) == 0
    });
    if gone {
        return;
    }
    log("a program is still running after quit");
    let asked = plan != Plan::Offer;
    let (summary, body) = card(&listed.name, windows.open_among(&app_ids), asked);
    let until = Instant::now() + notify::ANSWERED_FOR;
    // The popup may draw no button, so a click leads somewhere too: to the window that may
    // be asking, or to a row in the launcher that forces what was held here.
    let force = notify::ask(&summary, body, "Force quit", || {
        if windows.open_among(&app_ids) > 0 {
            windows.show(&app_ids);
            return true;
        }
        reader.offer(listed.clone(), until);
        let offered = ipc::Command::Offered {
            sent_us: ipc::now_us(),
        };
        if let Err(e) = ipc::tell(offered) {
            log(&format!("cannot show the launcher: {e}"));
        }
        false
    });
    if force {
        force_quit(listed, windows);
    }
}

fn force_quit(listed: &Program, windows: &windows::Handle) {
    let (now, _) = list(windows);
    // Held before any is signaled: a dead parent's children are no longer tied to it.
    let held = hold(&targets(listed, &now, &proc::snapshot()));
    let mut refused = false;
    // Listed processes come first, so none of them starts another while the rest end.
    for p in &held {
        refused |= p.signal(libc::SIGKILL).is_err() && p.running();
    }
    if refused || !wait_for(KILL_WAIT, || held.iter().all(|p| !p.running())) {
        log("force quit failed");
        notify::say(&format!("Could not force quit {}", listed.name), "");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(key: &str, processes: &[(i32, u64)], windows: usize) -> Program {
        Program {
            key: key.into(),
            processes: processes.to_vec(),
            windows: vec![key.into(); windows],
            ..Program::default()
        }
    }

    #[test]
    fn a_program_with_a_window_is_never_sent_a_signal_to_quit() {
        let bare = program("a", &[(10, 1)], 0);
        let shown = program("a", &[(10, 1)], 1);
        assert_eq!(plan(&bare, Some(&bare)), Plan::Terminate);
        assert_eq!(plan(&bare, Some(&shown)), Plan::Close);
        assert_eq!(plan(&shown, Some(&shown)), Plan::Close);
        // A window nothing owns turned up after the row said nothing of it.
        let unsure = Program {
            ends_unasked: true,
            ..bare.clone()
        };
        assert_eq!(plan(&bare, Some(&unsure)), Plan::Offer);
        // The row said it ends without asking, and was chosen.
        assert_eq!(plan(&unsure, Some(&unsure)), Plan::Terminate);
    }

    #[test]
    fn a_force_quit_takes_the_listed_processes_and_their_own_descendants() {
        let p = |pid, ppid| Proc {
            pid,
            ppid,
            start: 1,
            ..Proc::default()
        };
        let all = [p(10, 1), p(11, 10), p(12, 1), p(13, 10)];
        let listed = program("a", &[(10, 1)], 0);
        // 12 is a copy started later; 13 was started by 10 and is a program of its own.
        let now = [
            program("a", &[(10, 1), (11, 1), (12, 1)], 0),
            program("b", &[(13, 1)], 0),
        ];
        assert_eq!(targets(&listed, &now, &all), [(10, 1), (11, 1)]);
    }

    #[test]
    fn the_card_says_what_happened_to_the_program() {
        let card = |name, windows, asked| {
            let (summary, body) = card(name, windows, asked);
            format!("{summary}|{body}")
        };
        assert_eq!(
            card("Editor", 1, true),
            "Editor is still open|It may be asking to save."
        );
        assert_eq!(
            card("syncer", 0, true),
            "syncer is still running|Force quit loses unsaved work."
        );
        assert_eq!(
            card("syncer", 0, false),
            "syncer was not asked to quit|Force quit loses unsaved work."
        );
    }
}
