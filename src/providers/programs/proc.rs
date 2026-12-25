//! Reads the process list from `/proc`, and signals processes. Every signal Sextant sends to
//! a program goes through [`Held`], which refuses anything but the process that was listed.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use super::table::{Proc, SHORT_NAME};

/// The fields of `/proc/<pid>/stat` used here.
#[derive(Debug, PartialEq, Eq)]
pub struct Stat {
    pub comm: String,
    pub state: char,
    pub ppid: i32,
    pub tty: u32,
    pub start: u64,
}

pub fn parse_stat(text: &str) -> Option<Stat> {
    // The name is in parentheses and may hold spaces and parentheses itself.
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let rest: Vec<&str> = text.get(close + 1..)?.split_whitespace().collect();
    Some(Stat {
        comm: text.get(open + 1..close)?.to_string(),
        state: rest.first()?.chars().next()?,
        ppid: rest.get(1)?.parse().ok()?,
        tty: rest.get(4)?.parse::<i64>().ok()? as u32,
        start: rest.get(19)?.parse().ok()?,
    })
}

/// A program's name from its command line and the kernel's short name: the whole name the
/// short one was cut from, or an interpreter's script.
pub fn program_name(comm: &str, args: &[String]) -> String {
    let base = |s: &str| s.rsplit('/').next().unwrap_or(s).to_string();
    let first = args.first().map(|a| base(a)).unwrap_or_default();
    let interpreter = ["python", "node", "ruby", "perl", "java"]
        .iter()
        .any(|i| comm.starts_with(i));
    if interpreter && let Some(script) = args.get(1).filter(|a| !a.starts_with('-')) {
        return base(script);
    }
    if !comm.is_empty() && first.starts_with(comm) {
        // A program that rewrote its command line keeps only the first word.
        return first.split([' ', ':']).next().unwrap_or(comm).to_string();
    }
    comm.to_string()
}

/// Whether the short name is all there is to go by, and as long as the kernel lets it be.
pub fn kernel_cut(comm: &str, args: &[String]) -> bool {
    // The first word, or the script an interpreter was given.
    let whole = args.iter().take(2).any(|a| {
        let base = a.rsplit('/').next().unwrap_or(a);
        base.split([' ', ':']).next() == Some(comm)
    });
    comm.len() == SHORT_NAME && !whole && program_name(comm, args) == comm
}

/// The file an interpreter or a `#!` line runs, by its whole path.
pub fn script_path(comm: &str, args: &[String], cwd: Option<&Path>) -> Option<String> {
    let file = args.get(1).filter(|a| !a.starts_with('-'))?;
    let base = file.rsplit('/').next()?;
    let interpreted = ["python", "node", "ruby", "perl"]
        .iter()
        .any(|i| comm.starts_with(i));
    // The kernel names a `#!` script's process after the file, cut short.
    let shebang = !comm.is_empty() && base.starts_with(comm) && file.contains('/');
    if !interpreted && !shebang {
        return None;
    }
    let path = Path::new(file);
    let whole = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd?.join(path)
    };
    Some(whole.to_string_lossy().into_owned())
}

/// What descends from `processes` in `all`, parents before children, without them.
pub fn descendants(processes: &[(i32, u64)], all: &[Proc]) -> Vec<(i32, u64)> {
    let mut found: Vec<i32> = all
        .iter()
        .filter(|p| processes.contains(&(p.pid, p.start)))
        .map(|p| p.pid)
        .collect();
    let mut out = Vec::new();
    let mut next = 0;
    while let Some(&parent) = found.get(next) {
        next += 1;
        for p in all.iter().filter(|p| p.ppid == parent) {
            if !found.contains(&p.pid) {
                found.push(p.pid);
                out.push((p.pid, p.start));
            }
        }
    }
    out
}

fn read(dir: &Path, file: &str) -> Option<String> {
    Some(String::from_utf8_lossy(&std::fs::read(dir.join(file)).ok()?).into_owned())
}

fn one(pid: i32, uid: u32) -> Option<Proc> {
    let dir = Path::new("/proc").join(pid.to_string());
    let owner = std::fs::metadata(&dir).ok()?.uid();
    let stat = parse_stat(&read(&dir, "stat")?)?;
    // An ended process waiting to be reaped is not running.
    if stat.state == 'Z' || stat.state == 'X' {
        return None;
    }
    let mut proc = Proc {
        pid,
        ppid: stat.ppid,
        uid: owner,
        start: stat.start,
        tty: stat.tty,
        name: stat.comm.clone(),
        script: None,
        cut: false,
        comm: stat.comm,
        ..Proc::default()
    };
    // Other users' processes are never offered: only their place in the tree is needed.
    if owner != uid {
        return Some(proc);
    }
    let args: Vec<String> = read(&dir, "cmdline")
        .unwrap_or_default()
        .split('\0')
        .filter(|a| !a.is_empty())
        .map(str::to_string)
        .collect();
    proc.name = program_name(&proc.comm, &args);
    proc.cut = kernel_cut(&proc.comm, &args);
    let cwd = std::fs::read_link(dir.join("cwd")).ok();
    proc.script = script_path(&proc.comm, &args, cwd.as_deref());
    proc.cgroup = read(&dir, "cgroup")
        .and_then(|c| {
            c.lines()
                .find_map(|l| l.strip_prefix("0::").map(str::to_string))
        })
        .unwrap_or_default();
    proc.memory = read(&dir, "status")
        .and_then(|s| {
            let line = s.lines().find_map(|l| l.strip_prefix("RssAnon:"))?;
            line.split_whitespace().next()?.parse::<u64>().ok()
        })
        .map_or(0, |kb| kb * 1024);
    Some(proc)
}

pub fn uid() -> u32 {
    unsafe { libc::getuid() }
}

/// Every running process.
pub fn snapshot() -> Vec<Proc> {
    let uid = uid();
    let all: Vec<Proc> = std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
        .filter_map(|pid| one(pid, uid))
        .collect();
    #[cfg(feature = "check-guard")]
    let all = {
        let parents: std::collections::HashMap<i32, i32> =
            all.iter().map(|p| (p.pid, p.ppid)).collect();
        let root = check_root();
        all.into_iter()
            .filter(|p| root.is_some_and(|r| descends(p.pid, r, |p| parents.get(&p).copied())))
            .collect()
    };
    all
}

/// Whether `pid` was started by `root`, at any depth.
#[cfg(any(test, feature = "check-guard"))]
fn descends(pid: i32, root: i32, parent: impl Fn(i32) -> Option<i32>) -> bool {
    std::iter::successors(parent(pid), |&p| parent(p))
        .take(64)
        .any(|p| p == root)
}

/// The end-to-end check's script, whose children are the only processes a check build sees.
#[cfg(feature = "check-guard")]
fn check_root() -> Option<i32> {
    std::env::var("SEXTANT_CHECK_ROOT").ok()?.parse().ok()
}

/// Test and check builds signal only processes they started.
#[cfg(any(test, feature = "check-guard"))]
fn allowed(pid: i32) -> bool {
    let parent = |p: i32| {
        let stat = std::fs::read_to_string(format!("/proc/{p}/stat")).ok()?;
        parse_stat(&stat).map(|s| s.ppid)
    };
    #[cfg(feature = "check-guard")]
    let root = check_root();
    #[cfg(not(feature = "check-guard"))]
    let root = Some(std::process::id() as i32);
    root.is_some_and(|r| r > 1 && descends(pid, r, parent))
}

#[cfg(not(any(test, feature = "check-guard")))]
fn allowed(pid: i32) -> bool {
    pid > 1 && pid != std::process::id() as i32
}

/// One process held by a pidfd, so a signal can never reach a later process with its number.
#[derive(Debug)]
pub struct Held {
    pid: i32,
    fd: OwnedFd,
}

impl Held {
    /// The process `pid` that started at `start`; None when it has ended or the number now
    /// names another process.
    pub fn open(pid: i32, start: u64) -> Option<Held> {
        if pid <= 1 {
            return None;
        }
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
        if fd < 0 {
            return None;
        }
        // Owned from here, so it closes on every path.
        let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
        // Read after the pidfd is held: a match means the pidfd is this process.
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let stat = parse_stat(&stat)?;
        (stat.start == start && stat.state != 'Z').then_some(Held { pid, fd })
    }

    pub fn signal(&self, signal: libc::c_int) -> std::io::Result<()> {
        if !allowed(self.pid) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        let sent = unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                self.fd.as_raw_fd(),
                signal,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        };
        if sent == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    pub fn running(&self) -> bool {
        // A pidfd reads as ready once its process has ended.
        let mut fds = libc::pollfd {
            fd: self.fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        unsafe { libc::poll(&mut fds, 1, 0) == 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command};

    fn start_of(pid: u32) -> u64 {
        let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        parse_stat(&text).unwrap().start
    }

    fn sleeper() -> Child {
        Command::new("sleep").arg("60").spawn().unwrap()
    }

    #[test]
    fn stat_is_read_past_a_name_with_spaces_and_parentheses() {
        let text =
            "1234 (a) b (c)) S 77 1234 1234 34816 1234 4194304 1 2 3 4 5 6 7 8 20 0 1 0 98765 1 2";
        assert_eq!(
            parse_stat(text),
            Some(Stat {
                comm: "a) b (c)".into(),
                state: 'S',
                ppid: 77,
                tty: 34816,
                start: 98765,
            })
        );
    }

    #[test]
    fn names_come_from_the_command_line() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let cases = [
            (
                "cosmic-settings",
                vec!["/usr/bin/cosmic-settings-daemon"],
                "cosmic-settings-daemon",
            ),
            ("claude", vec!["claude", "--resume"], "claude"),
            ("2.1.0", vec!["claude"], "2.1.0"),
            ("python3", vec!["python3", "/x/tool.py"], "tool.py"),
            ("python3", vec!["python3", "-c", "pass"], "python3"),
            ("renderer", vec![], "renderer"),
            ("app", vec!["/opt/app: worker"], "app"),
        ];
        for (comm, a, want) in cases {
            assert_eq!(program_name(comm, &args(&a)), want, "{comm} {a:?}");
        }
    }

    #[test]
    fn a_process_is_signaled_only_as_the_one_that_was_listed() {
        let mut child = sleeper();
        let pid = child.id() as i32;
        let start = start_of(child.id());
        assert!(Held::open(pid, start + 1).is_none(), "another start time");
        let held = Held::open(pid, start).unwrap();
        assert!(held.running());
        held.signal(libc::SIGKILL).unwrap();
        child.wait().unwrap();
        assert!(!held.running());
        assert!(Held::open(pid, start).is_none(), "ended");
    }

    /// The guard of test builds: nothing this test did not start can be signaled, here its
    /// own parent with the harmless signal 0.
    #[test]
    fn a_test_build_refuses_a_process_it_did_not_start() {
        let parent = unsafe { libc::getppid() };
        let held = Held::open(parent, start_of(parent as u32)).unwrap();
        assert_eq!(
            held.signal(0).unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn the_list_holds_a_child_with_its_start_time_and_parent() {
        let mut child = sleeper();
        let pid = child.id() as i32;
        let found = snapshot().into_iter().find(|p| p.pid == pid);
        child.kill().unwrap();
        child.wait().unwrap();
        let found = found.unwrap();
        assert_eq!(found.ppid, std::process::id() as i32);
        assert_eq!(found.name, "sleep");
        assert!(found.cgroup.starts_with('/'), "{}", found.cgroup);
    }

    #[test]
    fn a_script_is_known_by_its_whole_path() {
        let path = |comm: &str, args: &[&str]| {
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            script_path(comm, &args, Some(Path::new("/srv/app")))
        };
        let full = |s: &str| Some(s.to_string());
        assert_eq!(
            path("python3", &["python3", "main.py"]),
            full("/srv/app/main.py")
        );
        assert_eq!(
            path("python3", &["python3", "/x/tool.py", "-v"]),
            full("/x/tool.py")
        );
        // A `#!` script: the kernel names the process after the file.
        assert_eq!(
            path("batch.sh", &["/bin/bash", "/y/batch.sh"]),
            full("/y/batch.sh")
        );
        assert_eq!(path("python3", &["python3", "-c", "pass"]), None);
        assert_eq!(path("claude", &["claude", "--resume"]), None);
        assert_eq!(path("vim", &["vim", "notes.txt"]), None);
    }

    #[test]
    fn descendants_are_what_was_started_under_the_listed_processes() {
        let p = |pid, ppid| Proc {
            pid,
            ppid,
            start: pid as u64 + 1,
            ..Proc::default()
        };
        // 30 carries the same name as the listed one in a real list, but nothing ties it in.
        let all = [p(13, 12), p(10, 1), p(12, 10), p(30, 1), p(31, 30)];
        assert_eq!(descendants(&[(10, 11)], &all), [(12, 13), (13, 14)]);
        // The same number, started at another time, is not the listed process.
        assert!(descendants(&[(10, 999)], &all).is_empty());
    }

    #[test]
    fn only_a_name_the_command_line_does_not_give_counts_as_cut() {
        let cut = |comm: &str, args: &[&str]| {
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            kernel_cut(comm, &args)
        };
        assert!(!cut("cosmic-settings", &["cosmic-settings"]));
        assert!(!cut(
            "cosmic-settings",
            &["/usr/bin/python3", "/x/cosmic-settings"]
        ));
        assert!(!cut(
            "cosmic-settings",
            &["/usr/bin/cosmic-settings", "about"]
        ));
        assert!(cut(
            "system76-user-d",
            &["/usr/bin/python3", "/x/system76-user-daemon"]
        ));
        assert!(cut("abcdefghijklmno", &[]));
        assert!(!cut("short", &[]));
    }
}
