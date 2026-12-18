//! Installed applications, from desktop entries in the XDG data directories.

use std::collections::HashSet;
use std::path::PathBuf;

use cosmic::desktop::fde;
use cosmic::widget::icon;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use super::{Item, Kind, Outcome, Provider, ProviderId};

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
    /// Where the entry came from, for telling same-named installs apart.
    pub path: PathBuf,
}

impl App {
    /// None for entries a launcher must not show: hidden, NoDisplay, no Exec, or
    /// limited to other desktops.
    pub fn from_entry(de: &fde::DesktopEntry, locales: &[String], desktops: &[String]) -> Option<App> {
        if de.hidden() || de.no_display() {
            return None;
        }
        let shown_here = |list: Option<Vec<&str>>| {
            list.map(|l| l.iter().any(|d| desktops.iter().any(|c| c.eq_ignore_ascii_case(d))))
        };
        if shown_here(de.only_show_in()) == Some(false) || shown_here(de.not_show_in()) == Some(true) {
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
        if let Some(bin) = exec.split_whitespace().next().and_then(|p| p.rsplit('/').next()) {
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
            path: de.path.clone(),
        })
    }
}

/// Reads every application in `dirs`. An ID found in an earlier directory hides
/// later ones, so `~/.local/share/applications` overrides the system copy.
pub fn load(dirs: impl Iterator<Item = PathBuf>, locales: &[String], desktops: &[String]) -> Vec<App> {
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for path in fde::Iter::new(dirs) {
        let Ok(de) = fde::DesktopEntry::from_path(path, Some(locales)) else { continue };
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
    for a in apps.iter() {
        *count.entry(a.name.to_lowercase()).or_default() += 1;
    }
    for a in apps.iter_mut() {
        if count[&a.name.to_lowercase()] < 2 {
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

/// How close to an exact match a fuzzy match must score, in percent.
const FUZZY_FLOOR_PERCENT: u32 = 75;

pub struct Apps {
    apps: Vec<App>,
    icons: Vec<Option<icon::Handle>>,
    matcher: Matcher,
    buf: Vec<char>,
}

impl Apps {
    pub fn new(apps: Vec<App>) -> Apps {
        let icons = apps.iter().map(|a| a.icon.as_deref().map(icon_handle)).collect();
        Apps { apps, icons, matcher: Matcher::new(Config::DEFAULT), buf: Vec::new() }
    }

    pub fn from_system() -> Apps {
        let locales = fde::get_languages_from_env();
        let desktops = fde::current_desktop().unwrap_or_default();
        Apps::new(load(fde::default_paths(), &locales, &desktops))
    }

    pub fn len(&self) -> usize {
        self.apps.len()
    }

    /// The match score of `query` against one app: the name counts double, and
    /// a name that starts with the query beats any other kind of match. Matches
    /// scoring under `floor` (letters scattered across the text) don't count.
    fn score(&mut self, pattern: &Pattern, query_lower: &str, floor: u32, i: usize) -> Option<u32> {
        let app = &self.apps[i];
        let mut best: Option<u32> = None;
        let name_score = pattern.score(Utf32Str::new(&app.name, &mut self.buf), &mut self.matcher);
        if let Some(s) = name_score.filter(|&s| s >= floor) {
            let prefix = if app.name.to_lowercase().starts_with(query_lower) { 1000 } else { 0 };
            best = Some(s * 2 + prefix);
        }
        for alias in &app.aliases {
            let alias_score = pattern.score(Utf32Str::new(alias, &mut self.buf), &mut self.matcher);
            if let Some(s) = alias_score.filter(|&s| s >= floor) {
                best = best.max(Some(s));
            }
        }
        best
    }
}

fn icon_handle(name: &str) -> icon::Handle {
    if name.starts_with('/') {
        icon::from_path(PathBuf::from(name))
    } else {
        icon::from_name(name).size(32).handle()
    }
}

impl Provider for Apps {
    fn id(&self) -> ProviderId {
        ProviderId::Apps
    }

    fn query(&mut self, query: &str) -> Vec<Item> {
        let query = query.trim();
        if query.is_empty() {
            return Vec::new();
        }
        let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
        let query_lower = query.to_lowercase();
        // The score of the query matched against itself is the best possible;
        // a match must reach FUZZY_FLOOR of it.
        let perfect = pattern.score(Utf32Str::new(query, &mut self.buf), &mut self.matcher).unwrap_or(0);
        let floor = perfect * FUZZY_FLOOR_PERCENT / 100;
        let mut items = Vec::new();
        for i in 0..self.apps.len() {
            let Some(score) = self.score(&pattern, &query_lower, floor, i) else { continue };
            let app = &self.apps[i];
            items.push(Item {
                provider: ProviderId::Apps,
                key: format!("app:{}", app.id),
                title: app.name.clone(),
                subtitle: app.comment.clone(),
                icon: self.icons[i].clone(),
                score,
                kind: Kind::App,
            });
        }
        items
    }

    fn activate(&self, item: &Item) -> Outcome {
        let id = item.key.strip_prefix("app:").unwrap_or(&item.key);
        match self.apps.iter().find(|a| a.id == id) {
            Some(app) => Outcome::Launch { exec: app.exec.clone(), app_id: app.id.clone(), terminal: app.terminal },
            None => Outcome::Nothing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, body: &str) -> fde::DesktopEntry {
        let text = format!("[Desktop Entry]\nType=Application\n{body}");
        fde::DesktopEntry::from_str(PathBuf::from(format!("/x/{id}.desktop")), &text, None::<&[&str]>).unwrap()
    }

    fn app(id: &str, body: &str) -> App {
        App::from_entry(&entry(id, body), &[], &["COSMIC".to_string()]).unwrap()
    }

    #[test]
    fn same_named_installs_say_where_they_come_from() {
        let mut apps = vec![
            app("ghostty_ghostty", "Name=Ghostty\nComment=A terminal emulator\nExec=/snap/bin/ghostty --gtk-single-instance=true"),
            app("com.mitchellh.ghostty", "Name=Ghostty\nComment=A terminal emulator\nExec=/usr/local/bin/ghostty"),
            app("org.gnome.Calculator", "Name=Calculator\nExec=flatpak run org.gnome.Calculator"),
            app("calc", "Name=Calculator\nExec=gnome-calculator"),
            app("ff", "Name=Firefox\nComment=Browser\nExec=firefox"),
        ];
        label_same_names(&mut apps);
        let comments: Vec<_> = apps.iter().map(|a| a.comment.clone().unwrap_or_default()).collect();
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
        items.sort_by(|a, b| b.score.cmp(&a.score));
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
            app("fl", "Name=Flameshot\nExec=flameshot\nKeywords=fire;screenshot;"),
        ]);
        assert_eq!(titles(&mut p, "fire")[0], "Firefox");
    }

    #[test]
    fn scattered_letters_do_not_match() {
        let mut p = Apps::new(vec![
            app("ff", "Name=Firefox\nExec=firefox"),
            app("im", "Name=LibreOffice Impress\nExec=libreoffice --impress"),
            app("ob", "Name=Openbox Configuration Manager\nExec=obconf"),
            app("rm", "Name=Remmina\nExec=remmina\nGenericName=Remote Desktop Client"),
            app("fw", "Name=Firmware Manager\nExec=fwm"),
        ]);
        // "Firmware" keeps f-i-r in order and scores like a typo would: it may
        // show, below Firefox. Letters scattered further (Impress 60%, Openbox
        // 45% of an exact match) do not.
        assert_eq!(titles(&mut p, "fire"), vec!["Firefox", "Firmware Manager"]);
    }

    #[test]
    fn a_dropped_letter_still_finds_the_app() {
        let mut p = Apps::new(vec![app("ff", "Name=Firefox\nExec=firefox"), app("th", "Name=Thunderbird\nExec=thunderbird")]);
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
        let mut p = Apps::new(vec![app("ff", "Name=Firefox\nExec=firefox %u\nTerminal=false")]);
        let item = p.query("firefox").remove(0);
        assert_eq!(
            p.activate(&item),
            Outcome::Launch { exec: "firefox %u".into(), app_id: "ff".into(), terminal: false }
        );
    }

    #[test]
    fn a_user_entry_hides_the_system_one_with_the_same_id() {
        let dir = std::env::temp_dir().join(format!("sextant-apps-test-{}", std::process::id()));
        let (user, system) = (dir.join("user"), dir.join("system"));
        std::fs::create_dir_all(&user).unwrap();
        std::fs::create_dir_all(&system).unwrap();
        std::fs::write(user.join("ed.desktop"), "[Desktop Entry]\nType=Application\nName=Mine\nExec=ed\n").unwrap();
        std::fs::write(system.join("ed.desktop"), "[Desktop Entry]\nType=Application\nName=Theirs\nExec=ed\n").unwrap();
        let apps = load([user, system].into_iter(), &[], &[]);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(apps.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), vec!["Mine"]);
    }
}

