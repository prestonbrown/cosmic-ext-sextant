use super::*;

const ME: Me = Me {
    uid: 1000,
    pid: 900,
};

fn unit(tail: &str) -> String {
    format!("/user.slice/user-1000.slice/user@1000.service/{tail}")
}
const SESSION: &str = "/user.slice/user-1000.slice/session-4.scope";
const PTS: u32 = 136 << 8;

fn proc(pid: i32, ppid: i32, name: &str, cgroup: &str) -> Proc {
    Proc {
        pid,
        ppid,
        uid: 1000,
        start: pid as u64 * 10,
        tty: 0,
        comm: name.chars().take(15).collect(),
        cut: false,
        name: name.into(),
        cgroup: cgroup.into(),
        script: None,
        memory: 100,
    }
}

fn desks() -> Vec<Desk> {
    let d = |id: &str, name: &str, program: &str| Desk {
        id: id.into(),
        name: name.into(),
        program: Some(program.into()),
        wm_class: None,
        icon: Some(id.into()),
    };
    vec![
        d("org.example.Browser", "Browser", "browse"),
        d("kitty", "kitty", "kitty"),
        d("org.example.Slicer", "Slicer", "Slicer.AppImage"),
        d("org.example.Script", "Scripted", "python3"),
    ]
}

/// The systemd user manager, which everything detached ends up under.
fn systemd() -> Proc {
    proc(100, 1, "systemd", &unit("init.scope"))
}

fn names(procs: &[Proc]) -> Vec<String> {
    programs(procs, &[], &desks(), ME)
        .into_iter()
        .map(|p| p.name)
        .collect()
}

fn find<'a>(all: &'a [Program], name: &str) -> &'a Program {
    all.iter()
        .find(|p| p.name == name)
        .unwrap_or_else(|| panic!("no {name} in {all:?}"))
}

fn pids(p: &Program) -> Vec<i32> {
    p.processes.iter().map(|&(pid, _)| pid).collect()
}

#[test]
fn units_name_their_app() {
    let cases = [
        (
            "app.slice/app-cosmic-OrcaSlicer-3060189.scope",
            Some("OrcaSlicer"),
        ),
        (
            "app.slice/app-flatpak-org.example.Cad-590443403.scope",
            Some("org.example.Cad"),
        ),
        (
            "app.slice/app-io.github.x.cosmic\\x2dext\\x2dnotes@autostart.service",
            Some("io.github.x.cosmic-ext-notes"),
        ),
        (
            "app.slice/app-org.example.App-12.scope",
            Some("org.example.App"),
        ),
        (
            "app.slice/app-app\\x2dkitty.slice/app-kitty@mF.service",
            Some("kitty"),
        ),
        (
            "app.slice/snap.ghostty.ghostty-1f2e-3d.scope",
            Some("ghostty_ghostty"),
        ),
        ("app.slice/tmux-spawn-10d5.scope", None),
        ("app.slice/cosmic-bg.scope", None),
    ];
    for (tail, want) in cases {
        assert_eq!(unit_app(&unit(tail)).as_deref(), want, "{tail}");
    }
}

#[test]
fn an_app_and_its_helpers_are_one_program_over_two_units() {
    let a = unit("app.slice/app-cosmic-org.example.Browser-11.scope");
    let b = unit("app.slice/app-org.example.Browser-12.scope");
    let procs = [
        systemd(),
        proc(11, 100, "browse", &a),
        proc(12, 11, "renderer", &a),
        proc(13, 12, "sh", &a),
        proc(14, 100, "crashpad", &b),
    ];
    let all = programs(&procs, &[], &desks(), ME);
    assert_eq!(all.len(), 1, "{all:?}");
    let p = &all[0];
    assert_eq!((p.name.as_str(), p.memory, p.app), ("Browser", 400, true));
    assert_eq!(p.processes, [(11, 110), (12, 120), (13, 130), (14, 140)]);
    assert_eq!(p.icon.as_deref(), Some("org.example.Browser"));
}

#[test]
fn a_program_in_a_terminal_is_not_part_of_the_terminal_and_shells_are_not_offered() {
    let term = unit("app.slice/app-cosmic-kitty-21.scope");
    let mut shell = proc(22, 21, "bash", &term);
    shell.tty = PTS;
    let mut editor = proc(23, 22, "editor", &term);
    editor.tty = PTS;
    let helper = proc(24, 23, "helper", &term);
    let procs = [
        systemd(),
        proc(21, 100, "kitty", &term),
        shell,
        editor,
        helper,
    ];
    let all = programs(&procs, &[], &desks(), ME);
    assert_eq!(names(&procs), ["editor", "kitty"]);
    assert_eq!(pids(find(&all, "editor")), [23, 24]);
    assert_eq!(pids(find(&all, "kitty")), [21]);
    assert!(!find(&all, "editor").app);
}

#[test]
fn a_program_started_straight_by_a_terminal_keeps_to_itself() {
    let tab = unit("app.slice/kitty-9-0.scope");
    let mut child = proc(32, 31, "editor", &tab);
    child.tty = PTS;
    let procs = [systemd(), proc(31, 100, "kitty", &tab), child];
    let all = programs(&procs, &[], &desks(), ME);
    assert_eq!(pids(find(&all, "kitty")), [31]);
    assert_eq!(pids(find(&all, "editor")), [32]);
}

#[test]
fn a_background_tree_is_one_program_and_a_shell_splits_it() {
    let tab = unit("app.slice/tmux-spawn-1.scope");
    let procs = [
        systemd(),
        proc(40, 100, "bash", &tab),
        proc(41, 40, "syncer", &tab),
        proc(42, 41, "syncer-worker", &tab),
        proc(43, 42, "bash", &tab),
        proc(44, 43, "compiler", &tab),
        // The same program a second time joins the first.
        proc(45, 40, "syncer", &tab),
    ];
    let all = programs(&procs, &[], &desks(), ME);
    assert_eq!(names(&procs), ["compiler", "syncer"]);
    assert_eq!(pids(find(&all, "syncer")), [41, 42, 45]);
    assert_eq!(pids(find(&all, "compiler")), [44]);
}

/// The desktop, the session, Sextant and other users: each left out for its own reason.
#[test]
fn the_desktop_the_session_sextant_and_other_users_are_never_offered() {
    let own =
        unit("app.slice/app-io.github.prestonbrown.cosmic\\x2dext\\x2dsextant@autostart.service");
    let applet = unit("app.slice/app-flatpak-org.example.Applet-5.scope");
    let mut other = proc(60, 100, "someone-elses", &unit("app.slice/x.scope"));
    other.uid = 1001;
    let cases: Vec<(&str, Vec<Proc>)> = vec![
        (
            "compositor by name",
            vec![proc(2, 100, "cosmic-comp", &unit("app.slice/x.scope"))],
        ),
        (
            "applet by name",
            vec![proc(
                3,
                100,
                "cosmic-applet-time",
                &unit("app.slice/x.scope"),
            )],
        ),
        (
            "shortened name",
            vec![proc(
                4,
                100,
                "xdg-desktop-portal-cosmic",
                &unit("app.slice/x.scope"),
            )],
        ),
        (
            "settings store",
            vec![proc(14, 100, "dconf-service", &unit("app.slice/x.scope"))],
        ),
        (
            "contacts and calendars",
            vec![proc(
                15,
                100,
                "evolution-source-registry",
                &unit("app.slice/x.scope"),
            )],
        ),
        (
            "sound, by name",
            vec![proc(5, 100, "wireplumber", &unit("app.slice/x.scope"))],
        ),
        (
            "init.scope",
            vec![proc(6, 100, "(helper)", &unit("init.scope"))],
        ),
        (
            "session.slice",
            vec![proc(
                7,
                100,
                "some-daemon",
                &unit("session.slice/some.service"),
            )],
        ),
        (
            "system service",
            vec![proc(8, 1, "some-daemon", "/system.slice/some.service")],
        ),
        (
            "desktop unit",
            vec![proc(9, 100, "helper", &unit("app.slice/cosmic-bg.scope"))],
        ),
        (
            "portal unit",
            vec![proc(
                10,
                100,
                "helper",
                &unit("app.slice/xdg-permission-store.service"),
            )],
        ),
        (
            "started by the panel",
            vec![
                proc(70, 100, "cosmic-panel", SESSION),
                proc(71, 70, "some-applet", SESSION),
                proc(72, 71, "its-helper", SESSION),
            ],
        ),
        (
            "an applet in a sandbox, all of its unit",
            vec![
                proc(70, 100, "cosmic-panel", SESSION),
                proc(73, 70, "bwrap", &applet),
                proc(74, 100, "bwrap", &applet),
                proc(75, 74, "applet-program", &applet),
            ],
        ),
        ("sextant", vec![proc(900, 100, "cosmic-ext-sextant", &own)]),
        (
            "its settings window",
            vec![proc(
                901,
                100,
                "cosmic-ext-sextant",
                &unit("app.slice/x.scope"),
            )],
        ),
        (
            "a tool sextant runs",
            vec![
                proc(900, 100, "cosmic-ext-sextant", &own),
                proc(902, 900, "ai-tool", &own),
            ],
        ),
        ("another user", vec![other]),
    ];
    for (what, mut procs) in cases {
        procs.push(systemd());
        assert_eq!(names(&procs), Vec::<String>::new(), "{what}");
    }
}

#[test]
fn the_users_own_services_and_programs_in_the_session_scope_are_offered() {
    let procs = [
        systemd(),
        proc(
            80,
            100,
            "cosmic-ext-notes",
            &unit("app.slice/cosmic-ext-notes.service"),
        ),
        proc(81, 100, "orphan", SESSION),
    ];
    assert_eq!(names(&procs), ["cosmic-ext-notes", "orphan"]);
}

#[test]
fn a_program_sextant_launched_is_known_by_its_own_name() {
    let own =
        unit("app.slice/app-io.github.prestonbrown.cosmic\\x2dext\\x2dsextant@autostart.service");
    let procs = [
        systemd(),
        proc(900, 100, "cosmic-ext-sextant", &own),
        proc(91, 100, "Slicer.AppImage", &own),
        proc(92, 91, "slicer-web", &own),
    ];
    let all = programs(&procs, &[], &desks(), ME);
    assert_eq!(names(&procs), ["Slicer"]);
    assert_eq!(pids(&all[0]), [91, 92]);
}

#[test]
fn an_interpreter_does_not_make_a_program_the_app_that_runs_on_it() {
    let procs = [
        systemd(),
        proc(95, 100, "python3", &unit("app.slice/x.scope")),
    ];
    assert_eq!(names(&procs), ["python3"]);
}

#[test]
fn windows_join_their_program_and_a_window_alone_still_counts() {
    let a = unit("app.slice/app-org.example.Browser-11.scope");
    let procs = [
        systemd(),
        proc(11, 100, "browse", &a),
        proc(12, 100, "drawer", &unit("app.slice/x.scope")),
    ];
    let windows: Vec<String> = [
        "org.example.Browser",
        "browse",
        "drawer",
        "org.example.Lonely",
        "",
        SEXTANT,
    ]
    .map(String::from)
    .to_vec();
    let all = programs(&procs, &windows, &desks(), ME);
    assert_eq!(all.len(), 3, "{all:?}");
    assert_eq!(find(&all, "Browser").windows.len(), 2);
    let drawer = find(&all, "drawer");
    assert_eq!((drawer.windows.len(), drawer.app), (1, true));
    let lonely = find(&all, "org.example.Lonely");
    assert_eq!((lonely.processes.len(), lonely.windows.len()), (0, 1));
}

fn started(mut p: Proc, at: u64) -> Proc {
    p.start = at;
    p
}

#[test]
fn a_window_under_the_startup_class_is_its_entry_s() {
    let mut apps = desks();
    apps.push(Desk {
        id: "org.example.Mail".into(),
        name: "Mail".into(),
        program: Some("mailer".into()),
        wm_class: Some("mail-window".into()),
        icon: None,
    });
    let procs = [
        systemd(),
        proc(
            11,
            100,
            "mailer",
            &unit("app.slice/app-org.example.Mail-11.scope"),
        ),
    ];
    let all = programs(&procs, &["mail-window".to_string()], &apps, ME);
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!((all[0].windows.len(), all[0].ends_unasked), (1, false));
}

#[test]
fn an_app_without_a_window_of_its_own_ends_unasked_while_a_window_has_no_owner() {
    let procs = [
        systemd(),
        proc(
            11,
            100,
            "browse",
            &unit("app.slice/app-org.example.Browser-11.scope"),
        ),
        proc(12, 100, "syncer", &unit("app.slice/x.scope")),
    ];
    let flags = |windows: &[&str]| {
        let windows: Vec<String> = windows.iter().map(|w| w.to_string()).collect();
        let all = programs(&procs, &windows, &desks(), ME);
        (
            find(&all, "Browser").ends_unasked,
            find(&all, "syncer").ends_unasked,
        )
    };
    assert_eq!(flags(&[]), (false, false));
    // With or without a desktop entry, the stray window may be its.
    assert_eq!(flags(&["stray-window"]), (true, true));
    assert_eq!(flags(&[""]), (true, true));
    assert_eq!(
        flags(&["org.example.Browser", "stray-window"]),
        (false, true)
    );
}

/// Started from a tab that is gone: no terminal, parent systemd, still in the unit.
#[test]
fn what_a_terminal_leaves_behind_is_not_the_terminal() {
    let term = unit("app.slice/app-cosmic-kitty-21.scope");
    let mut shell = proc(22, 21, "bash", &term);
    shell.tty = PTS;
    let procs = [
        systemd(),
        proc(21, 100, "kitty", &term),
        shell,
        started(proc(30, 100, "gimp", &term), 300),
        started(proc(31, 30, "gimp-plugin", &term), 310),
        started(proc(40, 100, "tmux: server", &term), 400),
        started(proc(41, 40, "bash", &term), 410),
        started(proc(42, 41, "compiler", &term), 420),
        started(proc(50, 100, "kitty_crashpad_handler", &term), 500),
    ];
    let all = programs(&procs, &[], &desks(), ME);
    assert_eq!(pids(find(&all, "kitty")), [21, 50]);
    assert_eq!(pids(find(&all, "gimp")), [30, 31]);
    assert_eq!(pids(find(&all, "tmux: server")), [40]);
    // The server, its shell and what runs in it.
    assert_eq!(find(&all, "tmux: server").ends, 3);
    assert_eq!(pids(find(&all, "compiler")), [42]);
}

#[test]
fn a_tmux_server_the_terminal_started_is_still_its_own() {
    let term = unit("app.slice/app-cosmic-kitty-21.scope");
    let procs = [
        systemd(),
        proc(21, 100, "kitty", &term),
        proc(40, 21, "tmux: server", &term),
    ];
    assert_eq!(names(&procs), ["kitty", "tmux: server"]);
}

#[test]
fn names_on_the_never_list_match_as_the_kernel_cuts_them() {
    let x = unit("app.slice/x.scope");
    for name in [
        "system76-user-d",
        "cosmic-ext-prat",
        "cosmic-ext-prattle",
        "cosmic-ext-alerts",
        "fcitx5",
        "ibus-daemon",
        "kwalletd6",
        "goa-daemon",
        "goa-identity-se",
        "polkit-gnome-au",
        "lxpolkit",
        "ydotoold",
    ] {
        let mut p = proc(5, 100, name, &x);
        p.cut = name.len() == 15;
        assert!(names(&[systemd(), p]).is_empty(), "{name}");
    }
    // The unit says what a program with a vague name is.
    let agent = unit("app.slice/app-geoclue\\x2ddemo\\x2dagent@autostart.service");
    assert!(names(&[systemd(), proc(6, 100, "agent", &agent)]).is_empty());
}

#[test]
fn separate_runs_are_counted_and_scripts_are_told_apart_by_their_file() {
    let x = unit("app.slice/x.scope");
    let script = |pid, name: &str, path: &str| {
        let mut p = proc(pid, 100, name, &x);
        p.script = Some(path.into());
        p
    };
    let procs = [
        systemd(),
        proc(50, 100, "claude", &x),
        proc(51, 50, "claude-helper", &x),
        proc(52, 100, "claude", &x),
        script(60, "main.py", "/srv/alpha/main.py"),
        script(61, "main.py", "/srv/beta/main.py"),
    ];
    let all = programs(&procs, &[], &desks(), ME);
    let claude = find(&all, "claude");
    assert_eq!((claude.copies, claude.processes.len()), (2, 3));
    assert_eq!(pids(find(&all, "main.py (alpha)")), [60]);
    assert_eq!(pids(find(&all, "main.py (beta)")), [61]);
}

#[test]
fn what_a_shortcut_started_is_offered_when_it_is_an_app() {
    let procs = [
        systemd(),
        proc(70, 1, "cosmic-session", SESSION),
        proc(71, 70, "cosmic-comp", SESSION),
        proc(72, 71, "browse", SESSION),
        proc(73, 71, "input-thing", SESSION),
        proc(74, 70, "kitty", SESSION),
    ];
    assert_eq!(names(&procs), ["Browser"]);
}

#[test]
fn a_command_in_its_own_scope_is_offered_though_sextant_started_it() {
    let own =
        unit("app.slice/app-io.github.prestonbrown.cosmic\\x2dext\\x2dsextant@autostart.service");
    let scope = unit("app.slice/app-cosmic-sextant\\x2dcommand-7.scope");
    let procs = [
        systemd(),
        proc(900, 100, "cosmic-ext-sextant", &own),
        proc(95, 900, "endless", &scope),
    ];
    assert_eq!(names(&procs), ["endless"]);
}

/// A sandbox starts several processes of its own beside the app, in one unit per run.
#[test]
fn an_app_s_copies_are_its_units_not_the_processes_its_sandbox_starts() {
    let a = unit("app.slice/app-flatpak-org.example.Browser-11.scope");
    let b = unit("app.slice/app-flatpak-org.example.Browser-21.scope");
    let procs = [
        systemd(),
        proc(11, 100, "bwrap", &a),
        proc(12, 11, "browse", &a),
        proc(13, 100, "bwrap", &a),
        proc(14, 13, "xdg-dbus-proxy", &a),
        proc(21, 100, "bwrap", &b),
        proc(22, 21, "browse", &b),
    ];
    let all = programs(&procs, &[], &desks(), ME);
    assert_eq!((all[0].copies, all[0].processes.len()), (2, 6));
}

/// Some entries name an interpreter as their window class.
#[test]
fn a_window_class_names_a_window_and_never_a_process_or_an_interpreter() {
    let mut apps = desks();
    let classed = |id: &str, class: &str| Desk {
        id: id.into(),
        name: id.into(),
        program: Some(format!("{id}-bin")),
        wm_class: Some(class.into()),
        icon: None,
    };
    apps.push(classed("org.example.Backup", "python3"));
    apps.push(classed("org.example.Desk", "desk-window"));
    let x = unit("app.slice/x.scope");
    let procs = [
        systemd(),
        proc(5, 100, "python3", &x),
        proc(6, 100, "desk-window", &x),
    ];
    let windows = ["python3".to_string()];
    let all = programs(&procs, &windows, &apps, ME);
    let names: Vec<&str> = all.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["desk-window", "python3"]);
}

#[test]
fn settings_is_offered_and_the_settings_daemon_is_not() {
    let x = unit("app.slice/x.scope");
    // A whole name of fifteen letters, which the cut daemon's name reads the same as.
    assert_eq!(
        names(&[systemd(), proc(5, 100, "cosmic-settings", &x)]),
        ["cosmic-settings"]
    );
    assert!(names(&[systemd(), proc(6, 100, "cosmic-settings-daemon", &x)]).is_empty());
}

#[test]
fn an_app_started_by_another_app_is_a_program_of_its_own() {
    let a = unit("app.slice/app-org.example.Browser-11.scope");
    let x = unit("app.slice/x.scope");
    let procs = [
        systemd(),
        proc(11, 100, "browse", &a),
        proc(12, 11, "Slicer.AppImage", &a),
        proc(13, 12, "slicer-web", &a),
        proc(14, 11, "renderer", &a),
        // The same outside any app's unit.
        proc(20, 100, "syncer", &x),
        proc(21, 20, "kitty", &x),
        proc(22, 21, "kitten", &x),
    ];
    let all = programs(&procs, &[], &desks(), ME);
    assert_eq!(pids(find(&all, "Browser")), [11, 14]);
    assert_eq!(pids(find(&all, "Slicer")), [12, 13]);
    assert_eq!(pids(find(&all, "syncer")), [20]);
    assert_eq!(pids(find(&all, "kitty")), [21, 22]);
}

#[test]
fn a_leftover_does_not_join_an_app_for_sharing_a_shell_s_or_interpreter_s_name() {
    let a = unit("app.slice/app-org.example.Browser-11.scope");
    let procs = [
        systemd(),
        proc(11, 100, "browse", &a),
        proc(12, 11, "node", &a),
        started(proc(30, 100, "node", &a), 300),
    ];
    let all = programs(&procs, &[], &desks(), ME);
    assert_eq!(pids(find(&all, "Browser")), [11, 12]);
    assert_eq!(pids(find(&all, "node")), [30]);
}

#[test]
fn a_screen_server_is_its_own_row_and_says_how_much_ends_with_it() {
    let term = unit("app.slice/app-cosmic-kitty-21.scope");
    let procs = [
        systemd(),
        proc(21, 100, "kitty", &term),
        proc(40, 21, "screen", &term),
        proc(41, 40, "bash", &term),
        proc(42, 41, "compiler", &term),
    ];
    let all = programs(&procs, &[], &desks(), ME);
    assert_eq!(pids(find(&all, "screen server")), [40]);
    assert_eq!(find(&all, "screen server").ends, 3);
}
