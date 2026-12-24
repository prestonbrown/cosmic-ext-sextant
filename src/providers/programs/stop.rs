//! Stops a program: closes its windows or sends SIGTERM, or forces it with SIGKILL, and says
//! so by notification when it is still there.

use std::time::{Duration, Instant};

use super::proc::{self, Held};
use super::table::{self, Desk, Me, Program};
use crate::ipc::log;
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

/// The listed program as it runs now, with what it started since. None when nothing of what
/// was listed still runs: the same name then means another run of it.
pub fn current<'a>(listed: &Program, now: &'a [Program]) -> Option<&'a Program> {
    now.iter()
        .find(|p| p.key == listed.key && p.processes.iter().any(|x| listed.processes.contains(x)))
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
pub fn start(force: bool, program: Program, windows: windows::Handle) {
    let spawned = std::thread::Builder::new()
        .name("stop".into())
        .spawn(move || {
            if force {
                force_quit(&program, &windows);
            } else {
                quit(&program, &windows);
            }
        });
    if let Err(e) = spawned {
        log(&format!("cannot start stopping a program: {e}"));
    }
}

fn quit(listed: &Program, windows: &windows::Handle) {
    let (now, _) = list(windows);
    let program = current(listed, &now).cloned().unwrap_or_else(|| Program {
        // Its processes are gone; windows of it may remain.
        processes: Vec::new(),
        ..listed.clone()
    });
    let held = hold(&program.processes);
    if program.windows.is_empty() {
        for p in &held {
            if let Err(e) = p.signal(libc::SIGTERM) {
                log(&format!("cannot ask a program to quit: {e}"));
            }
        }
    } else {
        // Never a signal to a program with windows: it may have work to ask about.
        windows.close(&program.windows);
    }
    let gone = wait_for(QUIT_WAIT, || {
        held.iter().all(|p| !p.running()) && windows.open_among(&program.windows) == 0
    });
    if gone {
        return;
    }
    log("a program is still running after quit");
    let force = notify::ask(
        &format!("{} is still running", program.name),
        "Force quit loses unsaved work.",
        "Force quit",
    );
    if force {
        force_quit(&program, windows);
    }
}

fn force_quit(listed: &Program, windows: &windows::Handle) {
    let (now, _) = list(windows);
    let Some(program) = current(listed, &now) else {
        return;
    };
    // Stopped first, so none can start another while the list is read once more.
    let mut held = hold(&program.processes);
    for p in &held {
        let _ = p.signal(libc::SIGSTOP);
    }
    let (late, _) = list(windows);
    if let Some(late) = late.iter().find(|p| p.key == program.key) {
        let new: Vec<(i32, u64)> = late
            .processes
            .iter()
            .filter(|(pid, _)| proc::child_of(*pid, &program.processes))
            .copied()
            .collect();
        held.extend(hold(&new));
    }
    let mut refused = false;
    for p in &held {
        refused |= p.signal(libc::SIGKILL).is_err() && p.running();
    }
    if refused || !wait_for(KILL_WAIT, || held.iter().all(|p| !p.running())) {
        log("force quit failed");
        notify::say(&format!("Could not force quit {}", program.name), "");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(key: &str, processes: &[(i32, u64)]) -> Program {
        Program {
            key: key.into(),
            processes: processes.to_vec(),
            ..Program::default()
        }
    }

    #[test]
    fn the_listed_program_is_found_again_only_while_one_of_its_processes_runs() {
        let listed = program("a", &[(10, 100), (11, 110)]);
        let now = [
            program("b", &[(10, 100)]),
            program("a", &[(11, 110), (12, 120)]),
        ];
        assert_eq!(current(&listed, &now), Some(&now[1]));
        // The same numbers, started later, are another run.
        let restarted = [program("a", &[(10, 999), (11, 998)])];
        assert_eq!(current(&listed, &restarted), None);
    }
}
