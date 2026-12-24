//! Turns a process list and a window list into the programs a user can stop: one entry per
//! program, with everything the desktop needs to run left out. Pure; `proc.rs` reads the lists.

use std::collections::{BTreeMap, HashMap, HashSet};

/// One running process.
#[derive(Debug, Clone, Default)]
pub struct Proc {
    pub pid: i32,
    pub ppid: i32,
    pub uid: u32,
    /// Start time since boot; with `pid` it names one process for good.
    pub start: u64,
    /// The controlling terminal's device number; 0 for none.
    pub tty: u32,
    /// The kernel's short name, at most 15 bytes.
    pub comm: String,
    /// The program's name as people know it.
    pub name: String,
    /// The unified cgroup path.
    pub cgroup: String,
    /// Anonymous resident memory, in bytes.
    pub memory: u64,
}

/// An installed app, as far as grouping needs it.
#[derive(Debug, Clone, Default)]
pub struct Desk {
    pub id: String,
    pub name: String,
    /// The program its Exec line starts.
    pub program: Option<String>,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Me {
    pub uid: u32,
    pub pid: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Program {
    /// Stable while the program runs: its desktop id, else its name.
    pub key: String,
    pub name: String,
    pub icon: Option<String>,
    /// (pid, start time), lowest pid first.
    pub processes: Vec<(i32, u64)>,
    pub memory: u64,
    /// The app IDs of its windows, one per window.
    pub windows: Vec<String>,
    /// Has a desktop entry or a window.
    pub app: bool,
    /// Other names it is found by.
    pub aliases: Vec<String>,
}

pub const SEXTANT: &str = "io.github.prestonbrown.cosmic-ext-sextant";

/// The desktop's own programs, by name; most are also recognized by where they run.
const DESKTOP: &[&str] = &[
    "cosmic-comp",
    "cosmic-session",
    "cosmic-panel",
    "cosmic-bg",
    "cosmic-notifications",
    "cosmic-osd",
    "cosmic-idle",
    "cosmic-greeter",
    "cosmic-launcher",
    "cosmic-app-library",
    "cosmic-app-list",
    "cosmic-workspaces",
    "cosmic-settings-daemon",
    "cosmic-files-applet",
    "cosmic-osk",
    "Xwayland",
    "systemd",
    "(sd-pam)",
    "greetd",
    "login",
    "sudo",
    "su",
    "pop-launcher",
    "pipewire",
    "pipewire-pulse",
    "wireplumber",
    "dbus-daemon",
    "dbus-broker",
    "dbus-broker-launch",
    "dbus-broker-lau",
    "xdg-document-portal",
    "xdg-permission-store",
    "at-spi-bus-launcher",
    "at-spi2-registryd",
    "gnome-keyring-daemon",
    "ssh-agent",
    "gpg-agent",
    "gcr-ssh-agent",
    "dconf-service",
    "mpris-proxy",
    "system76-user-daemon",
];
const DESKTOP_PREFIXES: &[&str] = &[
    "cosmic-applet-",
    "cosmic-panel-",
    "xdg-desktop-portal",
    "gvfs",
    "sshd",
    // The data services behind contacts, calendars and location.
    "evolution-",
    "geoclue",
    "snap-desktop",
    "snapd-desktop",
];
/// Units under `app.slice` that belong to the desktop.
const DESKTOP_UNITS: &[&str] = &[
    "org.freedesktop.impl.portal",
    "xdg-",
    "dbus",
    "at-spi",
    "gcr-",
    "gvfs",
    "pipewire",
    "wireplumber",
    "flatpak-session-helper",
    "flatpak-portal",
    "gnome-keyring",
    "ssh-agent",
    "gpg-agent",
];
/// Whose children are the desktop's components and applets.
const DESKTOP_PARENTS: &[&str] = &["cosmic-session", "cosmic-comp", "cosmic-panel", "greetd"];
const SHELLS: &[&str] = &[
    "sh", "bash", "zsh", "fish", "dash", "ksh", "tcsh", "csh", "nu", "xonsh", "elvish",
];
/// Exec programs that say nothing about which app it is.
const RUNNERS: &[&str] = &[
    "env", "sh", "bash", "flatpak", "snap", "python", "python3", "node", "java", "electron",
    "xdg-open", "gjs", "perl", "ruby", "wine",
];

fn leaf(cgroup: &str) -> &str {
    cgroup.rsplit('/').next().unwrap_or_default()
}

/// systemd writes `-` inside a unit name part as `\x2d`.
fn unescape(s: &str) -> String {
    s.replace("\\x2d", "-").replace("\\x5f", "_")
}

/// The app a unit was made for: `app-<launcher>-<id>-<number>.scope`, `app-<id>@<x>.service`,
/// `snap.<snap>.<app>-<uuid>.scope`.
pub fn unit_app(cgroup: &str) -> Option<String> {
    let unit = leaf(cgroup);
    let stem = unit
        .strip_suffix(".scope")
        .or_else(|| unit.strip_suffix(".service"))?;
    if let Some(snap) = stem.strip_prefix("snap.") {
        let (name, rest) = snap.split_once('.')?;
        let app = rest.split(['-', '.']).next()?;
        return Some(format!("{name}_{app}"));
    }
    let mut id = stem.strip_prefix("app-")?;
    for launcher in ["flatpak-", "cosmic-", "gnome-", "KDE-"] {
        if let Some(rest) = id.strip_prefix(launcher) {
            id = rest;
            break;
        }
    }
    if let Some((before, _)) = id.split_once('@') {
        id = before;
    } else if let Some((before, number)) = id.rsplit_once('-')
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
    {
        id = before;
    }
    (!id.is_empty()).then(|| unescape(id))
}

fn desktop_name(name: &str) -> bool {
    DESKTOP.contains(&name) || DESKTOP_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// Whether where a process runs makes it the desktop's or the system's.
fn desktop_place(cgroup: &str, uid: u32) -> bool {
    let unit = leaf(cgroup);
    !cgroup.starts_with(&format!("/user.slice/user-{uid}.slice/"))
        || unit == "init.scope"
        || cgroup.contains("/session.slice/")
        || DESKTOP_UNITS.iter().any(|p| unit.starts_with(p))
        || (unit.starts_with("cosmic-") && !unit.starts_with("cosmic-ext-"))
}

/// The processes never offered: other users', the desktop's, the login session's and Sextant's.
fn protected(procs: &[Proc], me: Me) -> HashSet<i32> {
    let by_pid: HashMap<i32, &Proc> = procs.iter().map(|p| (p.pid, p)).collect();
    let mut out: HashSet<i32> = procs
        .iter()
        .filter(|p| {
            p.pid <= 1
                || p.uid != me.uid
                || p.pid == me.pid
                || p.name == "cosmic-ext-sextant"
                || desktop_name(&p.name)
                || desktop_place(&p.cgroup, me.uid)
        })
        .map(|p| p.pid)
        .collect();
    let ancestors = |p: &Proc| {
        std::iter::successors(by_pid.get(&p.ppid).copied(), |p| {
            by_pid.get(&p.ppid).copied()
        })
        .take(64)
    };
    // A whole unit whose process the desktop started itself (an applet in its sandbox).
    let units: HashSet<&str> = procs
        .iter()
        .filter(|p| {
            by_pid
                .get(&p.ppid)
                .is_some_and(|q| DESKTOP_PARENTS.contains(&q.name.as_str()))
        })
        .map(|p| {
            out.insert(p.pid);
            p.cgroup.as_str()
        })
        .filter(|c| unit_app(c).is_some())
        .collect();
    // Also what Sextant started and holds (AI tools), and what the desktop's parts hold
    // outside any app's own unit.
    for p in procs {
        let held = units.contains(p.cgroup.as_str())
            || ancestors(p).any(|a| a.pid == me.pid)
            || (unit_app(&p.cgroup).is_none()
                && ancestors(p).any(|a| DESKTOP_PARENTS.contains(&a.name.as_str())));
        if held {
            out.insert(p.pid);
        }
    }
    out
}

fn on_pty(p: &Proc) -> bool {
    (136..=143).contains(&(p.tty >> 8 & 0xfff))
}

fn bare_shell(p: &Proc) -> bool {
    SHELLS.contains(&p.comm.as_str())
}

/// Where one process belongs.
enum Home {
    /// An app's own unit.
    Unit(String),
    /// The tree under this process.
    Tree(i32),
    Nowhere,
}

fn home(p: &Proc, by_pid: &HashMap<i32, &Proc>, never: &HashSet<i32>) -> Home {
    let chain = || {
        std::iter::successors(Some(p), |p| by_pid.get(&p.ppid).copied())
            .take_while(|q| q.cgroup == p.cgroup)
            .take(64)
    };
    // What runs in a terminal is its own program, not part of the terminal.
    if let Some(id) = unit_app(&p.cgroup)
        && id != SEXTANT
        && !chain().any(on_pty)
    {
        return Home::Unit(id);
    }
    if bare_shell(p) {
        return Home::Nowhere;
    }
    let mut root = p;
    for _ in 0..64 {
        let Some(parent) = by_pid.get(&root.ppid) else {
            break;
        };
        if never.contains(&parent.pid)
            || bare_shell(parent)
            || parent.cgroup != root.cgroup
            || (on_pty(root) && parent.tty != root.tty)
        {
            break;
        }
        root = parent;
    }
    Home::Tree(root.pid)
}

fn eq(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The desktop entry an ID or program name stands for.
fn desk<'a>(apps: &'a [Desk], name: &str) -> Option<&'a Desk> {
    apps.iter().find(|a| eq(&a.id, name)).or_else(|| {
        (!RUNNERS.iter().any(|r| eq(r, name)))
            .then(|| {
                apps.iter()
                    .find(|a| a.program.as_deref().is_some_and(|p| eq(p, name)))
            })
            .flatten()
    })
}

/// A program's entry, made on first use.
fn entry<'a>(out: &'a mut BTreeMap<String, Program>, apps: &[Desk], name: &str) -> &'a mut Program {
    let found = desk(apps, name);
    let key = found.map_or(name, |d| d.id.as_str()).to_lowercase();
    out.entry(key.clone()).or_insert_with(|| Program {
        key,
        name: found.map_or(name, |d| d.name.as_str()).to_string(),
        icon: found.and_then(|d| d.icon.clone()),
        app: found.is_some(),
        aliases: found
            .iter()
            .flat_map(|d| d.program.iter().cloned())
            .chain([name.to_string()])
            .collect(),
        ..Program::default()
    })
}

/// The programs that can be stopped. `windows` holds one app ID per open window.
pub fn programs(procs: &[Proc], windows: &[String], apps: &[Desk], me: Me) -> Vec<Program> {
    let by_pid: HashMap<i32, &Proc> = procs.iter().map(|p| (p.pid, p)).collect();
    let never = protected(procs, me);
    let mut out = BTreeMap::new();
    for p in procs.iter().filter(|p| !never.contains(&p.pid)) {
        let name = match home(p, &by_pid, &never) {
            Home::Unit(id) => id,
            Home::Tree(root) => by_pid[&root].name.clone(),
            Home::Nowhere => continue,
        };
        let program = entry(&mut out, apps, &name);
        program.processes.push((p.pid, p.start));
        program.memory += p.memory;
    }
    for app_id in windows {
        if app_id.is_empty() || app_id == SEXTANT {
            continue;
        }
        let key = desk(apps, app_id)
            .map_or(app_id.as_str(), |d| d.id.as_str())
            .to_lowercase();
        // A window of a program known only by its own name.
        let key = if out.contains_key(&key) {
            key
        } else {
            out.values()
                .find(|p| p.aliases.iter().any(|a| eq(a, app_id)))
                .map_or(key, |p| p.key.clone())
        };
        match out.get_mut(&key) {
            Some(program) => {
                program.windows.push(app_id.clone());
                program.app = true;
            }
            None => {
                let program = entry(&mut out, apps, app_id);
                program.windows.push(app_id.clone());
                program.app = true;
            }
        }
    }
    let mut out: Vec<Program> = out.into_values().collect();
    for p in &mut out {
        p.processes.sort_unstable();
    }
    out
}

#[cfg(test)]
#[path = "table_tests.rs"]
mod tests;
