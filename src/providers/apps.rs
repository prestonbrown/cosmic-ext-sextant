//! Installed applications, from desktop entries in the XDG data directories.

use std::collections::HashSet;
use std::path::PathBuf;

use cosmic::desktop::fde;
use cosmic::widget::icon;

use super::{Item, Kind, Outcome, Preview, Provider, ProviderId};
use crate::fuzzy::{Fuzzy, Prepared};

#[derive(Debug, Clone)]
pub struct App {
    pub id: String,
    pub name: String,
    /// Generic name, keywords and the executable's name: matched, with less weight than the name.
    pub aliases: Vec<String>,
    pub comment: Option<String>,
    pub icon: Option<String>,
    pub exec: String,
    pub terminal: bool,
    /// Not listed as an app (NoDisplay); it only opens files of its types.
    pub no_display: bool,
    /// Where the entry came from, for telling same-named installs apart.
    pub path: PathBuf,
}

impl App {
    /// None for entries that can't be started or aren't meant for this desktop. A
    /// NoDisplay entry is kept only when it opens a file type.
    pub fn from_entry(
        de: &fde::DesktopEntry,
        locales: &[String],
        desktops: &[String],
    ) -> Option<App> {
        let no_display = de.no_display();
        if de.hidden()
            || (no_display
                && !de
                    .mime_type()
                    .is_some_and(|t| t.iter().any(|t| !t.is_empty())))
        {
            return None;
        }
        let shown_here = |list: Option<Vec<&str>>| {
            list.map(|l| {
                l.iter()
                    .any(|d| desktops.iter().any(|c| c.eq_ignore_ascii_case(d)))
            })
        };
        if shown_here(de.only_show_in()) == Some(false)
            || shown_here(de.not_show_in()) == Some(true)
        {
            return None;
        }
        // A TryExec program that isn't installed means the app isn't (Desktop Entry spec).
        if de.try_exec().is_some_and(|t| !on_path(t)) {
            return None;
        }
        let exec = de.exec()?.to_string();
        let name = de.name(locales)?.to_string();
        let mut aliases = Vec::new();
        if let Some(g) = de.generic_name(locales) {
            aliases.push(g.to_string());
        }
        for k in de.keywords(locales).unwrap_or_default() {
            aliases.push(k.to_string());
        }
        if let Some(bin) = program_name(&exec) {
            aliases.push(bin.to_string());
        }
        Some(App {
            id: de.appid.to_string(),
            name,
            aliases,
            comment: de.comment(locales).map(|c| c.to_string()),
            icon: de.icon().map(str::to_string),
            exec,
            terminal: de.terminal(),
            no_display,
            path: de.path.clone(),
        })
    }
}

/// Reads every application in `dirs`. An ID found in an earlier directory hides
/// later ones, so `~/.local/share/applications` overrides the system copy.
pub fn load(
    dirs: impl Iterator<Item = PathBuf>,
    locales: &[String],
    desktops: &[String],
) -> Vec<App> {
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for path in fde::Iter::new(dirs) {
        let Ok(de) = fde::DesktopEntry::from_path(path, Some(locales)) else {
            continue;
        };
        if !seen.insert(de.appid.to_string()) {
            continue;
        }
        if let Some(app) = App::from_entry(&de, locales, desktops) {
            apps.push(app);
        }
    }
    label_same_names(&mut apps);
    apps
}

/// Two installs with one name (a snap and a source build, say) look identical
/// in the list: add where each comes from to its description.
fn label_same_names(apps: &mut [App]) {
    let mut count = std::collections::HashMap::<String, usize>::new();
    for a in apps.iter().filter(|a| !a.no_display) {
        *count.entry(a.name.to_lowercase()).or_default() += 1;
    }
    for a in apps.iter_mut() {
        if a.no_display || count[&a.name.to_lowercase()] < 2 {
            continue;
        }
        let label = source_label(a);
        a.comment = Some(match a.comment.take() {
            Some(c) => format!("{c} · {label}"),
            None => label,
        });
    }
}

fn source_label(app: &App) -> String {
    let path = app.path.to_string_lossy();
    let program = app.exec.split_whitespace().next().unwrap_or_default();
    if path.contains("/snapd/") || program.starts_with("/snap/") {
        "Snap".to_string()
    } else if path.contains("/flatpak/") || program == "flatpak" || program.ends_with("/flatpak") {
        "Flatpak".to_string()
    } else {
        program.to_string()
    }
}

pub struct Apps {
    apps: Vec<App>,
    icons: Vec<Option<icon::Handle>>,
    /// The preview pane's larger icons, built with the list's.
    pane_icons: Vec<Option<icon::Handle>>,
    fuzzy: Fuzzy,
}

impl Apps {
    pub fn new(apps: Vec<App>) -> Apps {
        let icons = apps
            .iter()
            .map(|a| a.icon.as_deref().map(icon_handle))
            .collect();
        let pane_icons = apps
            .iter()
            .map(|a| {
                a.icon
                    .as_deref()
                    .map(|name| sized_icon(name, crate::layout::PANE_ICON_SIZE))
            })
            .collect();
        Apps {
            apps,
            icons,
            pane_icons,
            fuzzy: Fuzzy::default(),
        }
    }

    pub fn from_system() -> Apps {
        let locales = fde::get_languages_from_env();
        let desktops = fde::current_desktop().unwrap_or_default();
        Apps::new(load(fde::default_paths(), &locales, &desktops))
    }

    pub fn len(&self) -> usize {
        self.apps.len()
    }

    fn item(&self, i: usize, score: u32) -> Item {
        let app = &self.apps[i];
        Item {
            provider: ProviderId::Apps,
            key: format!("app:{}", app.id),
            title: app.name.clone(),
            subtitle: app.comment.clone(),
            icon: self.icons[i].clone(),
            score,
            kind: Kind::App,
        }
    }

    /// The app a row is for, while it is still installed.
    fn app(&self, item: &Item) -> Option<&App> {
        let id = item.key.strip_prefix("app:").unwrap_or(&item.key);
        self.apps.iter().find(|a| a.id == id)
    }

    /// The best of the name match and any alias match.
    fn score(&mut self, q: &Prepared, i: usize) -> Option<u32> {
        let app = &self.apps[i];
        let mut best = self.fuzzy.name_score(q, &app.name);
        for alias in &app.aliases {
            best = best.max(self.fuzzy.score(q, alias));
        }
        best
    }
}

/// Whether any applications folder gained, lost or renamed an entry after
/// `since`. Creating or removing a file updates its folder's time.
pub fn changed_since(since: std::time::SystemTime) -> bool {
    folders_changed_since(&fde::default_paths().collect::<Vec<_>>(), since)
}

fn folders_changed_since(folders: &[std::path::PathBuf], since: std::time::SystemTime) -> bool {
    folders.iter().any(|dir| {
        std::fs::metadata(dir)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t > since)
    })
}

pub fn icon_handle(name: &str) -> icon::Handle {
    sized_icon(name, 32)
}

fn sized_icon(name: &str, size: u16) -> icon::Handle {
    if name.starts_with('/') {
        icon::from_path(PathBuf::from(name))
    } else {
        icon::from_name(name).size(size).handle()
    }
}

/// How an app was installed, from where its desktop entry lives.
pub fn install_source(entry: &std::path::Path) -> &'static str {
    let path = entry.to_string_lossy();
    if path.contains("/flatpak/") {
        "Flatpak"
    } else if path.contains("/snapd/") {
        "Snap"
    } else if path.starts_with("/usr/") {
        "System package"
    } else {
        "Installed locally"
    }
}

impl Provider for Apps {
    fn id(&self) -> ProviderId {
        ProviderId::Apps
    }

    fn query(&mut self, query: &str) -> Vec<Item> {
        let Some(q) = self.fuzzy.prepare(query) else {
            return Vec::new();
        };
        (0..self.apps.len())
            .filter_map(|i| {
                let score = self.score(&q, i)?;
                (!self.apps[i].no_display).then(|| self.item(i, score))
            })
            .collect()
    }

    /// Nothing typed lists the apps registered for the file's type in their
    /// order, or every app that takes files when there are none. A query
    /// searches both, ranked by match.
    fn open_with_rows(&mut self, query: &str, openers: &crate::open_with::Openers) -> Vec<Item> {
        let rank = |app: &App| openers.ids.iter().position(|id| *id == app.id);
        let q = self.fuzzy.prepare(query);
        // By match, then registered rank, then name.
        let mut rows: Vec<(std::cmp::Reverse<u32>, usize, usize)> = Vec::new();
        for i in 0..self.apps.len() {
            let app = &self.apps[i];
            let registered = rank(app);
            if registered.is_none() && (app.no_display || !crate::open_with::takes_files(&app.exec))
            {
                continue;
            }
            let score = match &q {
                Some(q) => match self.score(q, i) {
                    Some(score) => score,
                    None => continue,
                },
                None => 0,
            };
            rows.push((
                std::cmp::Reverse(score),
                registered.unwrap_or(usize::MAX),
                i,
            ));
        }
        if q.is_none() && rows.iter().any(|r| r.1 != usize::MAX) {
            rows.retain(|r| r.1 != usize::MAX);
        }
        rows.sort_by(|a, b| {
            (a.0, a.1)
                .cmp(&(b.0, b.1))
                .then_with(|| self.apps[a.2].name.cmp(&self.apps[b.2].name))
        });
        rows.into_iter()
            .map(|(score, registered, i)| {
                let mut item = self.item(i, score.0);
                if registered == 0 && openers.has_default {
                    item.subtitle = Some("Default app".to_string());
                }
                item
            })
            .collect()
    }

    fn open_with(&self, item: &Item, path: &str) -> Outcome {
        self.app(item)
            .and_then(|app| {
                Some(Outcome::Launch {
                    exec: crate::open_with::exec_for(&app.exec, path)?,
                    app_id: app.id.clone(),
                    terminal: app.terminal,
                })
            })
            .unwrap_or(Outcome::Nothing)
    }

    fn activate(&self, item: &Item) -> Outcome {
        match self.app(item) {
            Some(app) => Outcome::Launch {
                exec: app.exec.clone(),
                app_id: app.id.clone(),
                terminal: app.terminal,
            },
            None => Outcome::Nothing,
        }
    }

    fn preview(&self, item: &Item) -> Preview {
        let id = item.key.strip_prefix("app:").unwrap_or(&item.key);
        let Some(i) = self.apps.iter().position(|a| a.id == id) else {
            return Preview::default();
        };
        let app = &self.apps[i];
        Preview {
            icon: self.pane_icons[i].clone(),
            description: app.comment.clone(),
            facts: vec![("Source".to_string(), install_source(&app.path).to_string())],
            ..Preview::default()
        }
    }
}

/// The name people know a program by, from an Exec line: the binary, past an
/// `env VAR=value` prefix; for `flatpak run`, the app ID's last part.
fn program_name(exec: &str) -> Option<&str> {
    let mut words = exec.split_whitespace().peekable();
    let mut first = words.next()?;
    if first.rsplit('/').next() == Some("env") {
        while words
            .peek()
            .is_some_and(|w| w.contains('=') || w.starts_with('-'))
        {
            words.next();
        }
        first = words.next()?;
    }
    let name = first.rsplit('/').next()?;
    if name == "flatpak" {
        let app_id = words.find(|w| !w.starts_with('-') && !w.starts_with('%') && *w != "run")?;
        return app_id.rsplit('.').next();
    }
    Some(name)
}

/// Whether `program` is an existing absolute path or a file in a `$PATH` directory.
fn on_path(program: &str) -> bool {
    if program.contains('/') {
        return std::path::Path::new(program).is_file();
    }
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

/// Made-up installs with everyday names, for ranking tests and timings.
#[cfg(test)]
pub(crate) const EVERYDAY_APPS: &[&str] = &[
    "Firefox",
    "Files",
    "Firmware Manager",
    "Thunderbird",
    "LibreOffice Writer",
    "LibreOffice Calc",
    "LibreOffice Impress",
    "LibreOffice Draw",
    "Terminal",
    "Text Editor",
    "Calculator",
    "Calendar",
    "Camera",
    "Settings",
    "System Monitor",
    "Disks",
    "Document Viewer",
    "Image Viewer",
    "Videos",
    "Music",
    "Archive Manager",
    "Software Center",
    "Screenshot",
    "GIMP",
    "Inkscape",
    "Blender",
    "Steam",
    "Discord",
    "Signal",
    "Slack",
    "Spotify",
    "VLC Media Player",
    "OBS Studio",
    "Visual Studio Code",
    "Chromium",
    "Transmission",
    "Remmina",
    "Fonts",
    "Characters",
    "Contacts",
    "Clocks",
    "Weather",
    "Maps",
    "Notes",
    "Printers",
];

/// `cargo test --release -- --ignored --nocapture app_search_per_keystroke`.
#[cfg(test)]
mod bench {
    use super::*;

    #[test]
    #[ignore]
    fn app_search_per_keystroke() {
        // 225 apps: a well-filled desktop.
        let apps = (0..5)
            .flat_map(|n| EVERYDAY_APPS.iter().map(move |name| (n, name)))
            .map(|(n, name)| {
                let text = format!(
                    "[Desktop Entry]\nType=Application\nName={name} {n}\nExec=x\nGenericName=Utility\nKeywords=tool;program;\n"
                );
                let entry = fde::DesktopEntry::from_str(
                    PathBuf::from(format!("/x/{n}-{name}.desktop")),
                    &text,
                    None::<&[&str]>,
                )
                .unwrap();
                App::from_entry(&entry, &[], &[]).unwrap()
            })
            .collect();
        let mut p = Apps::new(apps);
        for typed in ["firefix", "terminal", "libreofice writer", "xqzvwkj"] {
            let mut worst = 0.0f64;
            let mut total = 0.0;
            let mut keys = 0;
            for end in 1..=typed.len() {
                let t = std::time::Instant::now();
                for _ in 0..20 {
                    std::hint::black_box(p.query(&typed[..end]));
                }
                let ms = t.elapsed().as_secs_f64() * 1000.0 / 20.0;
                worst = worst.max(ms);
                total += ms;
                keys += 1;
            }
            println!(
                "{typed:>18}: mean {:.3} ms, worst {worst:.3} ms per keystroke",
                total / f64::from(keys)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_entry_in_an_applications_folder_is_noticed() {
        let dir = std::env::temp_dir().join(format!("sextant-apps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let folders = vec![dir.clone(), dir.join("missing")];
        std::thread::sleep(std::time::Duration::from_millis(20));
        let read_at = std::time::SystemTime::now();
        assert!(!folders_changed_since(&folders, read_at));
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(dir.join("new.desktop"), "[Desktop Entry]\n").unwrap();
        assert!(folders_changed_since(&folders, read_at));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn entry(id: &str, body: &str) -> fde::DesktopEntry {
        let text = format!("[Desktop Entry]\nType=Application\n{body}");
        fde::DesktopEntry::from_str(
            PathBuf::from(format!("/x/{id}.desktop")),
            &text,
            None::<&[&str]>,
        )
        .unwrap()
    }

    fn app(id: &str, body: &str) -> App {
        App::from_entry(&entry(id, body), &[], &["COSMIC".to_string()]).unwrap()
    }

    fn openers(ids: &[&str], has_default: bool) -> crate::open_with::Openers {
        crate::open_with::Openers {
            ids: ids.iter().map(|s| s.to_string()).collect(),
            has_default,
        }
    }

    #[test]
    fn open_with_lists_registered_apps_in_order_and_searches_all_that_take_files() {
        let mut apps = Apps::new(vec![
            app("calc", "Name=Calculator\nExec=calc"),
            app("draw", "Name=Draw\nComment=Draw things\nExec=draw %U"),
            app("edit", "Name=Editor\nExec=edit %F"),
            app("old", "Name=Old Viewer\nExec=old"),
            app("pdf", "Name=Reader\nComment=Read\nExec=reader %f"),
        ]);
        let for_pdf = openers(&["pdf", "gone", "old"], true);
        let titles = |rows: Vec<Item>| rows.into_iter().map(|i| i.title).collect::<Vec<_>>();

        let rows = apps.open_with_rows("", &for_pdf);
        assert_eq!(rows[0].subtitle.as_deref(), Some("Default app"));
        assert_eq!(titles(rows), ["Reader", "Old Viewer"]);
        assert_eq!(titles(apps.open_with_rows("dra", &for_pdf)), ["Draw"]);
        assert_eq!(titles(apps.open_with_rows("reader", &for_pdf)), ["Reader"]);
        // It takes no file and isn't registered for one.
        assert!(apps.open_with_rows("calc", &for_pdf).is_empty());
        // No app registered: every app that takes files, by name.
        assert_eq!(
            titles(apps.open_with_rows("", &openers(&[], false))),
            ["Draw", "Editor", "Reader"]
        );
        // Without a default the first app keeps its own description.
        let rows = apps.open_with_rows("", &openers(&["draw"], false));
        assert_eq!(rows[0].subtitle.as_deref(), Some("Draw things"));
    }

    #[test]
    fn a_typed_name_beats_the_registered_order_and_a_keyword() {
        let mut apps = Apps::new(vec![
            app("ink", "Name=Inkscape\nKeywords=drawing;\nExec=ink %F"),
            app("draw", "Name=Office Draw\nExec=draw %U"),
            app("other", "Name=Drawboard\nExec=other %U"),
            app("v1", "Name=Viewer\nExec=v1 %U"),
            app("v2", "Name=Viewer\nExec=v2 %U"),
        ]);
        let found = openers(&["ink", "draw", "v2"], true);
        let keys = |rows: Vec<Item>| rows.into_iter().map(|i| i.key).collect::<Vec<_>>();
        assert_eq!(
            keys(apps.open_with_rows("draw", &found)),
            ["app:other", "app:draw", "app:ink"]
        );
        // Equal matches: the registered app first.
        assert_eq!(
            keys(apps.open_with_rows("viewer", &found)),
            ["app:v2", "app:v1"]
        );
    }

    #[test]
    fn an_unlisted_app_is_offered_only_for_the_types_it_opens() {
        let mut apps = Apps::new(vec![
            app("edit", "Name=Editor\nExec=edit %F"),
            app(
                "mount",
                "Name=Image Mounter\nExec=mount %U\nMimeType=application/x-iso;\nNoDisplay=true",
            ),
        ]);
        assert!(apps.query("mounter").is_empty());
        let rows = apps.open_with_rows("", &openers(&["mount"], true));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Image Mounter");
        assert!(
            apps.open_with_rows("mounter", &openers(&["edit"], true))
                .is_empty()
        );
    }

    #[test]
    fn open_with_starts_the_app_on_the_file() {
        let mut apps = Apps::new(vec![app(
            "edit",
            "Name=Editor\nExec=edit %F\nTerminal=true",
        )]);
        let row = apps.open_with_rows("", &openers(&["edit"], true)).remove(0);
        assert_eq!(
            apps.open_with(&row, "/a b"),
            Outcome::Launch {
                exec: "edit '/a b'".to_string(),
                app_id: "edit".to_string(),
                terminal: true,
            }
        );
    }

    #[test]
    fn the_source_follows_where_the_entry_lives() {
        let src = |p: &str| install_source(std::path::Path::new(p));
        assert_eq!(
            src("/usr/share/applications/firefox.desktop"),
            "System package"
        );
        assert_eq!(
            src("/var/lib/flatpak/exports/share/applications/md.obsidian.Obsidian.desktop"),
            "Flatpak"
        );
        assert_eq!(
            src("/home/p/.local/share/flatpak/exports/share/applications/x.desktop"),
            "Flatpak"
        );
        assert_eq!(
            src("/var/lib/snapd/desktop/applications/firefox_firefox.desktop"),
            "Snap"
        );
        assert_eq!(
            src("/home/p/.local/share/applications/mine.desktop"),
            "Installed locally"
        );
    }

    #[test]
    fn the_program_name_skips_env_and_flatpak_wrappers() {
        assert_eq!(
            program_name(
                "env BAMF_DESKTOP_FILE_HINT=/var/lib/snapd/x.desktop /snap/bin/firefox %u"
            ),
            Some("firefox")
        );
        assert_eq!(
            program_name(
                "/usr/bin/flatpak run --branch=stable --arch=x86_64 --command=obsidian md.obsidian.Obsidian %U"
            ),
            Some("Obsidian")
        );
        assert_eq!(program_name("/usr/bin/gimp %U"), Some("gimp"));
        assert_eq!(program_name(""), None);
    }

    #[test]
    fn an_app_whose_try_exec_is_missing_is_not_listed() {
        let missing = "Name=Gone\nExec=gone\nTryExec=/nonexistent/sextant-test-binary";
        assert!(App::from_entry(&entry("gone", missing), &[], &[]).is_none());
        assert!(
            App::from_entry(&entry("sh", "Name=Shell\nExec=sh\nTryExec=sh"), &[], &[]).is_some()
        );
        assert!(
            App::from_entry(
                &entry("sh2", "Name=Shell\nExec=sh\nTryExec=/bin/sh"),
                &[],
                &[]
            )
            .is_some()
        );
    }

    #[test]
    fn same_named_installs_say_where_they_come_from() {
        let mut apps = vec![
            app(
                "ghostty_ghostty",
                "Name=Ghostty\nComment=A terminal emulator\nExec=/snap/bin/ghostty --gtk-single-instance=true",
            ),
            app(
                "com.mitchellh.ghostty",
                "Name=Ghostty\nComment=A terminal emulator\nExec=/usr/local/bin/ghostty",
            ),
            app(
                "org.gnome.Calculator",
                "Name=Calculator\nExec=flatpak run org.gnome.Calculator",
            ),
            app("calc", "Name=Calculator\nExec=gnome-calculator"),
            app("ff", "Name=Firefox\nComment=Browser\nExec=firefox"),
        ];
        label_same_names(&mut apps);
        let comments: Vec<_> = apps
            .iter()
            .map(|a| a.comment.clone().unwrap_or_default())
            .collect();
        assert_eq!(
            comments,
            vec![
                "A terminal emulator · Snap",
                "A terminal emulator · /usr/local/bin/ghostty",
                "Flatpak",
                "gnome-calculator",
                "Browser",
            ]
        );
    }

    fn titles(p: &mut Apps, q: &str) -> Vec<String> {
        let mut items = p.query(q);
        items.sort_by_key(|i| std::cmp::Reverse(i.score));
        items.into_iter().map(|i| i.title).collect()
    }

    #[test]
    fn hidden_nodisplay_and_execless_entries_are_skipped() {
        let none = |id, body| App::from_entry(&entry(id, body), &[], &["COSMIC".to_string()]);
        assert!(none("a", "Name=A\nExec=a\nNoDisplay=true").is_none());
        assert!(none("b", "Name=B\nExec=b\nHidden=true").is_none());
        assert!(none("c", "Name=C").is_none());
        assert!(none("d", "Name=D\nExec=d\nOnlyShowIn=KDE;").is_none());
        assert!(none("e", "Name=E\nExec=e\nNotShowIn=COSMIC;").is_none());
        assert!(none("f", "Name=F\nExec=f\nOnlyShowIn=GNOME;COSMIC;").is_some());
    }

    #[test]
    fn a_name_prefix_beats_a_fuzzy_match_and_a_keyword() {
        let mut p = Apps::new(vec![
            app("fe", "Name=File Explorer\nExec=fe"),
            app("ff", "Name=Firefox\nExec=firefox"),
            app(
                "fl",
                "Name=Flameshot\nExec=flameshot\nKeywords=fire;screenshot;",
            ),
        ]);
        assert_eq!(titles(&mut p, "fire")[0], "Firefox");
    }

    fn everyday() -> Apps {
        Apps::new(
            EVERYDAY_APPS
                .iter()
                .map(|n| app(n, &format!("Name={n}\nExec=x")))
                .collect(),
        )
    }

    /// What each ordinary query puts first: nothing unrelated, typed right or
    /// wrong, and nothing at all for words no app has.
    #[test]
    fn ordinary_queries_put_no_unrelated_app_first() {
        let mut p = everyday();
        for (typed, first) in [
            ("firefox", Some("Firefox")),
            ("firefix", Some("Firefox")),
            ("fierf", Some("Firefox")),
            ("term", Some("Terminal")),
            ("termnial", Some("Terminal")),
            ("calculater", Some("Calculator")),
            ("calender", Some("Calendar")),
            ("setings", Some("Settings")),
            ("sptoify", Some("Spotify")),
            ("blendr", Some("Blender")),
            ("chromuim", Some("Chromium")),
            ("wheather", Some("Weather")),
            ("discrod", Some("Discord")),
            ("mail", None),
            ("game", None),
            ("work", None),
            ("home", None),
            ("docs", None),
            ("paint", None),
            ("report", None),
            ("photos", None),
            ("budget", None),
            ("code", Some("Visual Studio Code")),
            ("word", None),
            ("excel", None),
            // A strict match: its letters are all there, in order.
            ("chat", Some("Characters")),
            ("player", Some("VLC Media Player")),
            ("shell", None),
        ] {
            let got = titles(&mut p, typed);
            assert_eq!(got.first().map(String::as_str), first, "{typed}: {got:?}");
        }
    }

    #[test]
    fn scattered_letters_do_not_match() {
        let mut p = Apps::new(vec![
            app("ff", "Name=Firefox\nExec=firefox"),
            app("im", "Name=LibreOffice Impress\nExec=libreoffice --impress"),
            app("ob", "Name=Openbox Configuration Manager\nExec=obconf"),
            app(
                "rm",
                "Name=Remmina\nExec=remmina\nGenericName=Remote Desktop Client",
            ),
            app("fw", "Name=Firmware Manager\nExec=fwm"),
        ]);
        // "Firmware" keeps f-i-r in order and scores like a typo would: it may
        // show, below Firefox. Letters scattered further (Impress 60%, Openbox
        // 45% of an exact match) do not.
        assert_eq!(titles(&mut p, "fire"), vec!["Firefox", "Firmware Manager"]);
    }

    #[test]
    fn a_dropped_letter_still_finds_the_app() {
        let mut p = Apps::new(vec![
            app("ff", "Name=Firefox\nExec=firefox"),
            app("th", "Name=Thunderbird\nExec=thunderbird"),
        ]);
        assert_eq!(titles(&mut p, "firfox"), vec!["Firefox"]);
        assert_eq!(titles(&mut p, "thunderbrd"), vec!["Thunderbird"]);
    }

    #[test]
    fn keywords_generic_name_and_executable_all_find_an_app() {
        let mut p = Apps::new(vec![app(
            "org.gnome.Nautilus",
            "Name=Files\nGenericName=File Manager\nKeywords=folder;explorer;\nExec=/usr/bin/nautilus --new-window %U",
        )]);
        for q in ["explorer", "file manager", "nautilus"] {
            assert_eq!(titles(&mut p, q), vec!["Files"], "query {q}");
        }
        assert!(titles(&mut p, "zzz").is_empty());
    }

    #[test]
    fn an_empty_query_lists_nothing() {
        let mut p = Apps::new(vec![app("ff", "Name=Firefox\nExec=firefox")]);
        assert!(p.query("  ").is_empty());
    }

    #[test]
    fn enter_launches_the_entry_exec() {
        let mut p = Apps::new(vec![app(
            "ff",
            "Name=Firefox\nExec=firefox %u\nTerminal=false",
        )]);
        let item = p.query("firefox").remove(0);
        assert_eq!(
            p.activate(&item),
            Outcome::Launch {
                exec: "firefox %u".into(),
                app_id: "ff".into(),
                terminal: false
            }
        );
    }

    #[test]
    fn a_user_entry_hides_the_system_one_with_the_same_id() {
        let dir = std::env::temp_dir().join(format!("sextant-apps-test-{}", std::process::id()));
        let (user, system) = (dir.join("user"), dir.join("system"));
        std::fs::create_dir_all(&user).unwrap();
        std::fs::create_dir_all(&system).unwrap();
        std::fs::write(
            user.join("ed.desktop"),
            "[Desktop Entry]\nType=Application\nName=Mine\nExec=ed\n",
        )
        .unwrap();
        std::fs::write(
            system.join("ed.desktop"),
            "[Desktop Entry]\nType=Application\nName=Theirs\nExec=ed\n",
        )
        .unwrap();
        let apps = load([user, system].into_iter(), &[], &[]);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            apps.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
            vec!["Mine"]
        );
    }
}
