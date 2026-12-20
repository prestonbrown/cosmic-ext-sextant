//! Ending the whole process group of a tool a question started: the tool, and
//! anything it started in turn. Only groups this module was given are ever
//! signaled.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Process groups started for questions and not yet ended.
static LIVE: Mutex<Vec<i32>> = Mutex::new(Vec::new());

/// How long a group gets to leave after SIGTERM before SIGKILL.
const TERM_GRACE: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(10);

/// A started process group. Dropping it ends the group: SIGTERM at once, and
/// SIGKILL a moment later for whatever is left.
pub struct Group {
    pgid: i32,
}

impl Group {
    /// Takes over the group of a child started with `process_group(0)`, whose
    /// process id is the group's id.
    pub fn new(pid: u32) -> Option<Group> {
        let pgid = i32::try_from(pid).ok().filter(|p| *p > 1)?;
        LIVE.lock().unwrap().push(pgid);
        Some(Group { pgid })
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        let pgid = self.pgid;
        if !signal(pgid, libc::SIGTERM) {
            forget(pgid);
            return;
        }
        std::thread::spawn(move || {
            if !wait_gone(&[pgid], TERM_GRACE) {
                signal(pgid, libc::SIGKILL);
            }
            forget(pgid);
        });
    }
}

/// Ends every group still running, and returns once they are gone or killed.
/// Called when the service quits: threads waiting to escalate die with it.
pub fn stop_all() {
    let groups: Vec<i32> = LIVE.lock().unwrap().clone();
    stop(&groups);
}

fn stop(groups: &[i32]) {
    for g in groups {
        signal(*g, libc::SIGTERM);
    }
    if !wait_gone(groups, TERM_GRACE) {
        for g in groups {
            signal(*g, libc::SIGKILL);
        }
    }
    LIVE.lock().unwrap().retain(|g| !groups.contains(g));
}

fn forget(pgid: i32) {
    LIVE.lock().unwrap().retain(|g| *g != pgid);
}

/// Sends `sig` to the group, but only a group that was started here and is not
/// this process's own. Whether anything was signaled.
fn signal(pgid: i32, sig: i32) -> bool {
    if !LIVE.lock().unwrap().contains(&pgid) {
        return false;
    }
    // SAFETY: getpgrp has no preconditions; kill with a negative id signals a group
    // this module started.
    unsafe { pgid != libc::getpgrp() && libc::kill(-pgid, sig) == 0 }
}

fn exists(pgid: i32) -> bool {
    // SAFETY: signal 0 only probes for existence.
    unsafe { libc::kill(-pgid, 0) == 0 }
}

/// Waits until none of the groups has a process left, or `limit` passes.
fn wait_gone(groups: &[i32], limit: Duration) -> bool {
    let end = Instant::now() + limit;
    while groups.iter().any(|g| exists(*g)) {
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(POLL);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    /// Starts a group that, when it gets SIGTERM, leaves a file behind and exits.
    fn polite(mark: &std::path::Path) -> std::process::Child {
        let script = format!(
            "trap 'touch {}; exit 0' TERM; sleep 30 & wait",
            mark.display()
        );
        Command::new("sh")
            .args(["-c", &script])
            .process_group(0)
            .spawn()
            .unwrap()
    }

    fn sleeper() -> std::process::Child {
        Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap()
    }

    fn mark(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("sextant-group-{tag}-{}", std::process::id()))
    }

    #[test]
    fn a_group_that_was_not_handed_over_is_never_signaled() {
        let mut child = sleeper();
        let pgid = child.id() as i32;
        assert!(!signal(pgid, libc::SIGKILL));
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            child.try_wait().unwrap().is_none(),
            "the unregistered group was killed"
        );
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn stopping_groups_ends_them_even_when_one_ignores_sigterm_and_forgets_them() {
        let marker = mark("stop");
        let _ = std::fs::remove_file(&marker);
        let polite = polite(&marker);
        let stubborn = Command::new("sh")
            .args(["-c", "trap '' TERM; sleep 30"])
            .process_group(0)
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(150));
        let ids = [polite.id(), stubborn.id()];
        for id in ids {
            // The service is quitting: the guards are never dropped.
            std::mem::forget(Group::new(id).unwrap());
        }
        let groups = ids.map(|i| i as i32);
        stop(&groups);
        for mut c in [polite, stubborn] {
            c.wait().unwrap();
        }
        assert!(wait_gone(&groups, Duration::from_secs(1)));
        assert!(!LIVE.lock().unwrap().iter().any(|g| groups.contains(g)));
        // The polite one was asked first, and had the time to answer.
        assert!(marker.exists(), "SIGTERM did not come before SIGKILL");
        std::fs::remove_file(&marker).unwrap();
    }

    #[test]
    fn a_dropped_group_is_asked_to_stop_before_it_is_killed() {
        let marker = mark("drop");
        let _ = std::fs::remove_file(&marker);
        let mut child = polite(&marker);
        std::thread::sleep(Duration::from_millis(150));
        drop(Group::new(child.id()).unwrap());
        child.wait().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(marker.exists(), "SIGTERM did not come before SIGKILL");
        std::fs::remove_file(&marker).unwrap();
    }

    #[test]
    fn dropping_a_group_ends_it_even_when_it_ignores_sigterm() {
        let child = Command::new("sh")
            .args(["-c", "trap '' TERM; sleep 30"])
            .process_group(0)
            .spawn()
            .unwrap();
        let pgid = child.id() as i32;
        std::thread::sleep(Duration::from_millis(150));
        drop(Group::new(child.id()).unwrap());
        let start = Instant::now();
        let mut child = child;
        child.wait().unwrap();
        assert!(start.elapsed() < Duration::from_secs(3));
        assert!(wait_gone(&[pgid], Duration::from_secs(1)));
    }
}
