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
    /// `name` is the short name, which may have lost its end.
    pub cut: bool,
    /// The program's name as people know it.
    pub name: String,
    /// The unified cgroup path.
    pub cgroup: String,
    /// The file an interpreter runs, by its whole path.
    pub script: Option<String>,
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
    /// The app ID its windows carry, when that is not the desktop ID.
    pub wm_class: Option<String>,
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
    /// Separate runs of it.
    pub copies: usize,
    /// How many processes end when it does, when that is more than it is made of.
    pub ends: usize,
    /// It may have a window no name ties to it, so quitting cannot ask about unsaved work.
    pub ends_unasked: bool,
    /// Has a desktop entry or a window.
    pub app: bool,
    /// Other names it is found by.
    pub aliases: Vec<String>,
}

pub const SEXTANT: &str = "io.github.prestonbrown.cosmic-ext-sextant";
/// Names the scopes of commands typed into Sextant and of the terminals it opens for them,
/// which are known by their own process names.
pub const COMMAND_UNIT: &str = "sextant-command";
/// The kernel cuts a process's short name to this many bytes.
pub const SHORT_NAME: usize = 15;
const TMUX_SERVER: &str = "tmux: server";
/// What a screen server is called here; its own name is the client\'s.
const SCREEN_SERVER: &str = "screen server";
/// What apps start beside themselves under names of their own.
const HELPERS: &[&str] = &[
    "crashpad",
    "crashhandler",
    "xdg-dbus-proxy",
    "bwrap",
    "zypak",
];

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
    // Input methods, wallets, input devices and the user's own resident tools.
    "fcitx",
    "fcitx5",
    "kwalletd5",
    "kwalletd6",
    "ydotoold",
    "lxpolkit",
    "cosmic-ext-prattle",
    "cosmic-ext-alerts",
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
    "fcitx5-",
    "ibus-",
    "goa-",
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
    let id = unescape(id);
    (!id.is_empty() && id != COMMAND_UNIT).then_some(id)
}

fn cut(name: &str) -> &[u8] {
    &name.as_bytes()[..name.len().min(SHORT_NAME)]
}

/// Whether `name` is on the never list; a `short` name also stands for the longer ones it
/// may have been cut from.
fn desktop_name(name: &str, short: bool) -> bool {
    DESKTOP
        .iter()
        .any(|d| *d == name || (short && cut(d) == name.as_bytes()))
        || DESKTOP_PREFIXES.iter().any(|p| name.starts_with(p))
        || name.contains("polkit")
}

/// Whether a child of the compositor is an app a shortcut started, not a part of the desktop.
fn from_a_shortcut(p: &Proc, by_pid: &HashMap<i32, &Proc>, apps: &[Desk]) -> bool {
    let mut top = p;
    for _ in 0..64 {
        let Some(parent) = by_pid.get(&top.ppid) else {
            return false;
        };
        if DESKTOP_PARENTS.contains(&parent.name.as_str()) {
            return parent.name == "cosmic-comp"
                && (desk(apps, &p.name).is_some() || desk(apps, &top.name).is_some());
        }
        top = parent;
    }
    false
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
fn protected(procs: &[Proc], by_pid: &HashMap<i32, &Proc>, apps: &[Desk], me: Me) -> HashSet<i32> {
    let own_unit = by_pid.get(&me.pid).map(|p| p.cgroup.as_str());
    let mut out: HashSet<i32> = procs
        .iter()
        .filter(|p| {
            p.pid <= 1
                || p.uid != me.uid
                || p.pid == me.pid
                || p.name == "cosmic-ext-sextant"
                || desktop_name(&p.name, p.cut)
                || unit_app(&p.cgroup).is_some_and(|id| desktop_name(&id, false))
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
                && !from_a_shortcut(p, by_pid, apps)
        })
        .map(|p| {
            out.insert(p.pid);
            p.cgroup.as_str()
        })
        .filter(|c| unit_app(c).is_some())
        .collect();
    // Also what Sextant holds in its own unit (AI tools), and what the desktop's parts
    // hold outside any app's own unit.
    for p in procs {
        let held = units.contains(p.cgroup.as_str())
            || (own_unit.is_none_or(|unit| unit == p.cgroup)
                && ancestors(p).any(|a| a.pid == me.pid))
            || (unit_app(&p.cgroup).is_none()
                && ancestors(p).any(|a| DESKTOP_PARENTS.contains(&a.name.as_str()))
                && !from_a_shortcut(p, by_pid, apps));
        if held {
            out.insert(p.pid);
        }
    }
    out
}

fn on_pty(p: &Proc) -> bool {
    (136..=143).contains(&(p.tty >> 8 & 0xfff))
}

/// A terminal multiplexer's server: everything in its sessions ends with it.
fn server(p: &Proc) -> bool {
    p.name == TMUX_SERVER || p.name == SCREEN_SERVER
}

/// Screen's server and the client that shows it are both `screen`: the server is the one
/// that started something else.
fn name_screen_servers(procs: &[Proc]) -> Vec<Proc> {
    let servers: HashSet<i32> = procs
        .iter()
        .filter(|p| p.name != "screen")
        .map(|p| p.ppid)
        .collect();
    let mut out = procs.to_vec();
    for p in &mut out {
        if p.name.eq_ignore_ascii_case("screen") && servers.contains(&p.pid) {
            p.name = SCREEN_SERVER.to_string();
        }
    }
    out
}

fn bare_shell(p: &Proc) -> bool {
    SHELLS.contains(&p.comm.as_str())
}

/// Whether `name` is something the app `id` runs beside its first process.
fn helps(name: &str, id: &str, apps: &[Desk]) -> bool {
    let lower = name.to_lowercase();
    let entry = desk(apps, id);
    let own = [
        id.rsplit('.').next(),
        entry.and_then(|d| d.program.as_deref()),
    ];
    HELPERS.iter().any(|h| lower.contains(h))
        || own
            .into_iter()
            .flatten()
            .any(|n| n.len() >= 3 && lower.starts_with(&n.to_lowercase()))
        || entry.is_some_and(|d| desk(apps, name).is_some_and(|other| other.id == d.id))
}

/// The processes that make up the app whose unit they are in: the unit's first process,
/// what descends from it, and what carries a name of the app's. The rest of a unit is what
/// a terminal or launcher left behind, each a program of its own. Each member is given with
/// the unit's first process.
fn families(procs: &[Proc], by_pid: &HashMap<i32, &Proc>, apps: &[Desk]) -> HashMap<i32, i32> {
    let mut units: HashMap<&str, Vec<&Proc>> = HashMap::new();
    for p in procs {
        if unit_app(&p.cgroup).is_some_and(|id| id != SEXTANT) && !server(p) {
            units.entry(&p.cgroup).or_default().push(p);
        }
    }
    let mut out = HashMap::new();
    for (cgroup, members) in units {
        let Some(id) = unit_app(cgroup) else { continue };
        let Some(first) = members.iter().min_by_key(|p| (p.start, p.pid)) else {
            continue;
        };
        let under_first = |p: &Proc| {
            chain(p, by_pid)
                .take_while(|q| !server(q))
                .any(|q| q.pid == first.pid)
        };
        let own_names: HashSet<String> = members
            .iter()
            .filter(|p| under_first(p) && !chain(p, by_pid).any(on_pty))
            .map(|p| p.name.to_lowercase())
            // A shell or an interpreter says nothing about whose it is.
            .filter(|n| !runner(n) && !SHELLS.contains(&n.as_str()))
            .collect();
        out.extend(
            members
                .iter()
                .filter(|p| {
                    under_first(p)
                        || own_names.contains(&p.name.to_lowercase())
                        || helps(&p.name, &id, apps)
                })
                .map(|p| (p.pid, first.pid)),
        );
    }
    out
}

/// The nearest of `p` and its ancestors that is another app, started by the app `id` whose
/// unit's first process is `first`.
fn started_app(
    p: &Proc,
    id: &str,
    first: i32,
    by_pid: &HashMap<i32, &Proc>,
    apps: &[Desk],
) -> Option<i32> {
    let first_name = by_pid.get(&first).map(|f| f.name.as_str());
    chain(p, by_pid)
        .take_while(|q| q.pid != first)
        .find(|q| {
            desk(apps, &q.name).is_some()
                && !helps(&q.name, id, apps)
                && first_name != Some(q.name.as_str())
        })
        .map(|q| q.pid)
}

/// `p` and its ancestors within its unit.
fn chain<'a>(p: &'a Proc, by_pid: &'a HashMap<i32, &'a Proc>) -> impl Iterator<Item = &'a Proc> {
    std::iter::successors(Some(p), |p| by_pid.get(&p.ppid).copied())
        .take_while(move |q| q.cgroup == p.cgroup)
        .take(64)
}

/// Where one process belongs.
enum Home {
    /// An app's own unit.
    Unit(String),
    /// The tree under this process.
    Tree(i32),
    Nowhere,
}

fn home(
    p: &Proc,
    by_pid: &HashMap<i32, &Proc>,
    never: &HashSet<i32>,
    family: &HashMap<i32, i32>,
    apps: &[Desk],
) -> Home {
    // A tmux or screen server outlives the terminal it was started from.
    if server(p) {
        return Home::Tree(p.pid);
    }
    // What runs in a terminal is its own program, not part of the terminal.
    if let Some(id) = unit_app(&p.cgroup)
        && id != SEXTANT
        && let Some(&first) = family.get(&p.pid)
        && !chain(p, by_pid).any(on_pty)
    {
        // An app the app started is a program of its own, with what is below it.
        return match started_app(p, &id, first, by_pid, apps) {
            Some(app) => Home::Tree(app),
            None => Home::Unit(id),
        };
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
            || server(parent)
            || parent.cgroup != root.cgroup
            || (on_pty(root) && parent.tty != root.tty)
            // An app is not part of what started it.
            || desk(apps, &root.name).is_some_and(|app| {
                desk(apps, &parent.name).is_none_or(|other| other.id != app.id)
            })
        {
            break;
        }
        root = parent;
    }
    Home::Tree(root.pid)
}

/// How many processes `root` and everything under it are.
fn tree_size(root: i32, procs: &[Proc], by_pid: &HashMap<i32, &Proc>) -> usize {
    procs
        .iter()
        .filter(|p| {
            std::iter::successors(Some(*p), |p| by_pid.get(&p.ppid).copied())
                .take(64)
                .any(|q| q.pid == root)
        })
        .count()
}

fn eq(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The desktop entry an ID or a process's program name stands for.
fn desk<'a>(apps: &'a [Desk], name: &str) -> Option<&'a Desk> {
    apps.iter().find(|a| eq(&a.id, name)).or_else(|| {
        (!runner(name))
            .then(|| {
                apps.iter()
                    .find(|a| a.program.as_deref().is_some_and(|p| eq(p, name)))
            })
            .flatten()
    })
}

fn runner(name: &str) -> bool {
    RUNNERS.iter().any(|r| eq(r, name))
}

/// The desktop entry a window's app ID stands for: also the class an entry says its
/// windows carry, unless that only names an interpreter.
fn window_desk<'a>(apps: &'a [Desk], app_id: &str) -> Option<&'a Desk> {
    apps.iter()
        .find(|a| eq(&a.id, app_id))
        .or_else(|| {
            apps.iter()
                .find(|a| !runner(app_id) && a.wm_class.as_deref().is_some_and(|c| eq(c, app_id)))
        })
        .or_else(|| desk(apps, app_id))
}

/// A program's entry, made on first use. `script` keeps apart the runs of different files
/// that share a name and have no desktop entry.
fn entry<'a>(
    out: &'a mut BTreeMap<String, Program>,
    name: &str,
    found: Option<&Desk>,
    script: Option<&str>,
) -> &'a mut Program {
    let key = match (found, script) {
        (Some(d), _) => d.id.to_lowercase(),
        (None, Some(path)) => path.to_string(),
        (None, None) => name.to_lowercase(),
    };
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

/// Adds the folder to the names of scripts that would otherwise read the same.
fn tell_scripts_apart(out: &mut BTreeMap<String, Program>) {
    let mut names: HashMap<String, usize> = HashMap::new();
    for p in out.values() {
        *names.entry(p.name.clone()).or_default() += 1;
    }
    for p in out.values_mut() {
        if names[&p.name] > 1
            && let Some(folder) = std::path::Path::new(&p.key)
                .parent()
                .and_then(|d| d.file_name())
        {
            p.name = format!("{} ({})", p.name, folder.to_string_lossy());
        }
    }
}

/// How many separate runs there are. An app has a unit for each, leaving out those that
/// hold only helpers; other programs are counted by the processes of the first one's name
/// that no process of the program started.
fn copies(processes: &[(i32, u64)], by_pid: &HashMap<i32, &Proc>) -> usize {
    let own: HashMap<i32, &Proc> = processes
        .iter()
        .filter_map(|&(pid, _)| by_pid.get(&pid).map(|p| (pid, *p)))
        .collect();
    let helper = |p: &Proc| HELPERS.iter().any(|h| p.name.to_lowercase().contains(h));
    let units: HashSet<&str> = own
        .values()
        .filter(|p| unit_app(&p.cgroup).is_some_and(|id| id != SEXTANT))
        .filter(|p| !helper(p) && !chain(p, by_pid).any(on_pty))
        .map(|p| p.cgroup.as_str())
        .collect();
    if !units.is_empty() {
        return units.len();
    }
    let roots: Vec<&&Proc> = own
        .values()
        .filter(|p| !own.contains_key(&p.ppid))
        .collect();
    let Some(first) = roots.iter().min_by_key(|p| (p.start, p.pid)) else {
        return 0;
    };
    roots.iter().filter(|p| p.name == first.name).count()
}

/// The programs that can be stopped. `windows` holds one app ID per open window.
pub fn programs(procs: &[Proc], windows: &[String], apps: &[Desk], me: Me) -> Vec<Program> {
    let procs = &name_screen_servers(procs);
    let by_pid: HashMap<i32, &Proc> = procs.iter().map(|p| (p.pid, p)).collect();
    let never = protected(procs, &by_pid, apps, me);
    let family = families(procs, &by_pid, apps);
    let mut out = BTreeMap::new();
    for p in procs.iter().filter(|p| !never.contains(&p.pid)) {
        let (name, script) = match home(p, &by_pid, &never, &family, apps) {
            Home::Unit(id) => (id, None),
            Home::Tree(root) => (by_pid[&root].name.clone(), by_pid[&root].script.as_deref()),
            Home::Nowhere => continue,
        };
        let program = entry(&mut out, &name, desk(apps, &name), script);
        program.processes.push((p.pid, p.start));
        program.memory += p.memory;
        if server(p) {
            program.ends += tree_size(p.pid, procs, &by_pid);
        }
    }
    for app_id in windows {
        if app_id.is_empty() || app_id == SEXTANT {
            continue;
        }
        let key = window_desk(apps, app_id)
            .map_or(app_id.as_str(), |d| d.id.as_str())
            .to_lowercase();
        // A window of a program known only by its own name.
        let key = if out.contains_key(&key) {
            Some(key)
        } else {
            out.values()
                .find(|p| p.aliases.iter().any(|a| eq(a, app_id)))
                .map(|p| p.key.clone())
        };
        let program = match key.and_then(|k| out.get_mut(&k)) {
            Some(program) => program,
            None => entry(&mut out, app_id, window_desk(apps, app_id), None),
        };
        program.windows.push(app_id.clone());
        program.app = true;
    }
    // A window that no process answers to may be any program's that shows none.
    let stray = windows.iter().any(String::is_empty)
        || out
            .values()
            .any(|p| p.processes.is_empty() && !p.windows.is_empty());
    tell_scripts_apart(&mut out);
    let mut out: Vec<Program> = out.into_values().collect();
    for p in &mut out {
        p.processes.sort_unstable();
        p.copies = copies(&p.processes, &by_pid);
        p.ends_unasked = stray && p.windows.is_empty() && !p.processes.is_empty();
    }
    out
}

#[cfg(test)]
#[path = "table_tests.rs"]
mod tests;
