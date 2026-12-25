//! Runs a query through every provider and ranks the merged results.

use crate::frecency::Frecency;
use crate::fuzzy::{is_typo, typo_class};
use crate::providers::{Item, Kind, Outcome, Preview, Provider, ProviderId};

/// Spotlight's browse modes, Ctrl-1 to Ctrl-4 here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    All,
    Apps,
    Files,
    Actions,
    Clipboard,
}

impl Mode {
    pub const BROWSE: [Mode; 4] = [Mode::Apps, Mode::Files, Mode::Actions, Mode::Clipboard];

    pub fn label(self) -> &'static str {
        match self {
            Mode::All => "All",
            Mode::Apps => "Apps",
            Mode::Files => "Files",
            Mode::Actions => "Actions",
            Mode::Clipboard => "Clipboard",
        }
    }

    /// The providers a mode searches; None means all of them.
    fn providers(self) -> Option<&'static [ProviderId]> {
        match self {
            Mode::All => None,
            Mode::Apps => Some(&[ProviderId::Apps, ProviderId::Windows]),
            Mode::Actions => Some(&[ProviderId::Actions]),
            Mode::Files => Some(&[ProviderId::Files]),
            Mode::Clipboard => Some(&[ProviderId::Clipboard]),
        }
    }
}

/// The providers a query searches, and the query without its `kind:` filter.
pub fn scope(query: &str, mode: Mode) -> (Option<&'static [ProviderId]>, &str) {
    if crate::providers::commands::parse(query).is_some() {
        return (Some(&[ProviderId::Commands]), query);
    }
    match parse_kind(query) {
        Some((kinds, rest)) => (Some(kinds), rest),
        None => (mode.providers(), query),
    }
}

/// Whether a query in `mode` searches `provider`.
pub fn searches(query: &str, mode: Mode, provider: ProviderId) -> bool {
    scope(query, mode)
        .0
        .is_none_or(|ids| ids.contains(&provider))
}

/// A `kind:` filter at the start of a query ("kind:app fire", also "/app fire"):
/// the providers it keeps and the rest of the query. None when the query has no
/// filter or names a kind Sextant doesn't know.
pub fn parse_kind(query: &str) -> Option<(&'static [ProviderId], &str)> {
    let q = query.trim_start();
    let body = q.strip_prefix("kind:").or_else(|| q.strip_prefix('/'))?;
    let (word, rest) = body.split_once(' ').unwrap_or((body, ""));
    let kinds: &[ProviderId] = match word.to_ascii_lowercase().as_str() {
        "app" | "apps" | "application" | "applications" => &[ProviderId::Apps],
        "window" | "windows" => &[ProviderId::Windows],
        "action" | "actions" => &[ProviderId::Actions],
        "settings" | "setting" | "system settings" => &[ProviderId::Actions],
        "web" => &[ProviderId::Web],
        "path" | "paths" | "url" => &[ProviderId::Paths],
        "ai" | "ask" => &[ProviderId::Ai],
        "clipboard" | "clip" | "copied" => &[ProviderId::Clipboard],
        "contact" | "contacts" | "people" | "person" => &[ProviderId::Contacts],
        "calendar" | "event" | "events" | "meeting" => &[ProviderId::Calendar],
        "file" | "files" | "folder" | "folders" | "document" | "documents" => &[ProviderId::Files],
        _ => return None,
    };
    Some((kinds, rest))
}

/// Rows kept for the list; nobody scrolls past this in a launcher.
const MAX_RESULTS: usize = 50;

pub struct Engine {
    providers: Vec<Box<dyn Provider + Send>>,
    frecency: Frecency,
    /// Providers the user switched off; they are skipped, not unloaded.
    disabled: Vec<ProviderId>,
}

impl Engine {
    pub fn new(providers: Vec<Box<dyn Provider + Send>>, frecency: Frecency) -> Engine {
        Engine {
            providers,
            frecency,
            disabled: Vec::new(),
        }
    }

    pub fn set_disabled(&mut self, disabled: Vec<ProviderId>) {
        self.disabled = disabled;
    }

    pub fn enabled(&self, provider: ProviderId) -> bool {
        !self.disabled.contains(&provider)
    }

    /// Adds a provider, replacing one already added with the same id.
    pub fn add(&mut self, provider: Box<dyn Provider + Send>) {
        let id = provider.id();
        self.providers.retain(|p| p.id() != id);
        self.providers.push(provider);
    }

    /// One provider's rows for a query, when it searches that provider.
    pub fn query_one(&mut self, id: ProviderId, query: &str) -> Vec<Item> {
        if self.disabled.contains(&id) || !searches(query, Mode::All, id) {
            return Vec::new();
        }
        self.providers
            .iter_mut()
            .filter(|p| p.id() == id)
            .flat_map(|p| p.query(query))
            .collect()
    }

    /// Ranked results: a quick answer first when the query is one, then
    /// everything else by match score plus frecency, and the web search last.
    pub fn search(&mut self, query: &str, mode: Mode, now: u64) -> Vec<Item> {
        let (only, query) = scope(query, mode);
        // Nothing typed lists a mode's contents (the clipboard history in
        // Ctrl-4), never everything at once.
        if query.trim().is_empty() && only.is_none() {
            return Vec::new();
        }
        let mut items: Vec<Item> = self
            .providers
            .iter_mut()
            .filter(|p| !self.disabled.contains(&p.id()))
            .filter(|p| only.is_none_or(|ids| ids.contains(&p.id())))
            .flat_map(|p| p.query(query))
            .collect();
        self.boost(&mut items, now);
        self.rank(items, now)
    }

    /// Adds rows that arrived from a slow provider, replacing that provider's earlier ones; an empty
    /// batch removes them.
    pub fn merge_from(
        &self,
        results: &mut Vec<Item>,
        from: ProviderId,
        mut more: Vec<Item>,
        now: u64,
    ) {
        // The rows already listed carry their boost.
        self.boost(&mut more, now);
        let mut items: Vec<Item> = std::mem::take(results)
            .into_iter()
            .filter(|i| i.provider != from)
            .collect();
        items.extend(more);
        *results = self.rank(items, now);
    }

    /// Adds each new row's frecency to its score, once.
    fn boost(&self, items: &mut [Item], now: u64) {
        // A typo match keeps its own score: a boost would lift it among the
        // strict ones. Its picks only order it within its class.
        for item in items {
            if !by_typo(item) {
                item.score = item
                    .score
                    .saturating_add(self.frecency.boost(&item.key, now));
            }
        }
    }

    fn rank(&self, mut items: Vec<Item>, now: u64) -> Vec<Item> {
        let typo_order =
            |i: &Item| by_typo(i).then(|| (typo_class(i.score), self.frecency.boost(&i.key, now)));
        // A pasted path or address first, then answers, then apps and other
        // instant rows, people and events, files (which arrive later),
        // running programs to stop, clipboard entries, and the AI and web rows; by
        // score within each.
        // Typo matches of every kind sit together above the AI and web rows,
        // so what Enter opens is a guess only when nothing matches as typed.
        let tier = |i: &Item| {
            let kind = match i.kind {
                Kind::Path => -1,
                Kind::Answer => 0,
                Kind::Contact | Kind::Event => 2,
                Kind::File => 3,
                Kind::Quit | Kind::ForceQuit => 4,
                Kind::Clip => 5,
                Kind::Ask => 7,
                Kind::Web => 8,
                _ => 1,
            };
            if by_typo(i) { (6, kind) } else { (kind, 0) }
        };
        items.sort_by(|a, b| {
            tier(a)
                .cmp(&tier(b))
                .then_with(|| match (typo_order(a), typo_order(b)) {
                    (Some(a), Some(b)) => b.cmp(&a),
                    _ => std::cmp::Ordering::Equal,
                })
                .then(b.score.cmp(&a.score))
                .then(a.title.cmp(&b.title))
        });
        items.truncate(MAX_RESULTS);
        items
    }

    /// What Enter does with `item`; records the pick for ranking.
    pub fn activate(&mut self, item: &Item, now: u64) -> Outcome {
        let outcome = self
            .providers
            .iter()
            .find(|p| p.id() == item.provider)
            .map_or(Outcome::Nothing, |p| p.activate(item));
        // Only things worth ranking higher next time: not answers, clipboard
        // entries, rows whose key is the typed query (web, Ask AI), or
        // windows, whose ids are never reused.
        let remembered = !matches!(
            item.kind,
            Kind::Answer
                | Kind::Clip
                | Kind::Web
                | Kind::Ask
                | Kind::Window
                | Kind::Command
                | Kind::Quit
                | Kind::ForceQuit
        );
        if outcome != Outcome::Nothing && remembered {
            self.frecency.record(&item.key, now);
        }
        outcome
    }

    /// The apps to open a file with, best first; see [`Provider::open_with_rows`].
    /// Switching app results off doesn't empty it.
    pub fn open_with_rows(
        &mut self,
        query: &str,
        openers: &crate::open_with::Openers,
    ) -> Vec<Item> {
        let mut rows: Vec<Item> = self
            .providers
            .iter_mut()
            .flat_map(|p| p.open_with_rows(query, openers))
            .collect();
        rows.truncate(MAX_RESULTS);
        rows
    }

    /// Opens `file` with the app `item`; records the file as picked.
    pub fn open_with(&mut self, item: &Item, file: &Item, now: u64) -> Outcome {
        let outcome = self
            .providers
            .iter()
            .find(|p| p.id() == item.provider)
            .map_or(Outcome::Nothing, |p| p.open_with(item, &file.key));
        if outcome != Outcome::Nothing {
            self.frecency.record(&file.key, now);
        }
        outcome
    }

    /// The pane's content for `item`: its provider's preview, plus how often
    /// it was opened when that is worth saying.
    pub fn preview(&self, item: &Item) -> Preview {
        let mut preview = self
            .providers
            .iter()
            .find(|p| p.id() == item.provider)
            .map(|p| p.preview(item))
            .unwrap_or_default();
        if let Some(fact) = opened_fact(item.kind, self.frecency.picks(&item.key)) {
            preview.facts.push(fact);
        }
        preview
    }

    /// What Ctrl-Enter does with `item`, if its provider gives it a second action.
    pub fn secondary(&self, item: &Item) -> Option<Outcome> {
        self.providers
            .iter()
            .find(|p| p.id() == item.provider)
            .and_then(|p| p.secondary(item))
    }
}

/// Whether `item` is listed for a name matched by typo. The scores of the other
/// kinds don't come from matching a name.
fn by_typo(item: &Item) -> bool {
    is_typo(item.score)
        && !matches!(
            item.kind,
            Kind::Path
                | Kind::Answer
                | Kind::Clip
                | Kind::Ask
                | Kind::Web
                | Kind::Command
                | Kind::Quit
                | Kind::ForceQuit
        )
}

/// "Opened 3 times" for apps and files picked before; nothing for other kinds
/// or for a row never picked.
pub fn opened_fact(kind: Kind, picks: u32) -> Option<(String, String)> {
    if picks == 0 || !matches!(kind, Kind::App | Kind::File | Kind::Path) {
        return None;
    }
    let times = if picks == 1 {
        "once".to_string()
    } else {
        format!("{picks} times")
    };
    Some(("Opened".to_string(), times))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ProviderId;

    /// A provider returning fixed items whose title contains the query.
    struct Fixed(ProviderId, Vec<(&'static str, u32, Kind)>);
    impl Provider for Fixed {
        fn id(&self) -> ProviderId {
            self.0
        }
        fn query(&mut self, q: &str) -> Vec<Item> {
            self.1
                .iter()
                .filter(|(t, _, _)| t.to_lowercase().contains(&q.to_lowercase()))
                .map(|&(t, score, kind)| Item {
                    provider: self.0,
                    key: format!("k:{t}"),
                    title: t.to_string(),
                    subtitle: None,
                    icon: None,
                    score,
                    kind,
                })
                .collect()
        }
        fn activate(&self, item: &Item) -> Outcome {
            Outcome::Copy(item.title.clone())
        }
        fn open_with(&self, item: &Item, path: &str) -> Outcome {
            Outcome::Copy(format!("{} {path}", item.title))
        }
    }

    const NOW: u64 = 1_797_566_400;

    fn titles(e: &mut Engine, q: &str) -> Vec<String> {
        e.search(q, Mode::All, NOW)
            .into_iter()
            .map(|i| i.title)
            .collect()
    }

    #[test]
    fn adding_a_provider_again_replaces_the_old_one() {
        let mut e = Engine::new(Vec::new(), Frecency::default());
        e.add(Box::new(Fixed(
            ProviderId::Apps,
            vec![("Old app", 100, Kind::App)],
        )));
        e.add(Box::new(Fixed(
            ProviderId::Apps,
            vec![("New app", 100, Kind::App)],
        )));
        assert_eq!(titles(&mut e, "app"), ["New app"]);
    }

    #[test]
    fn a_pasted_path_or_address_ranks_above_apps_and_the_web_fallback() {
        let mut e = Engine::new(
            vec![
                Box::new(Fixed(ProviderId::Apps, vec![("Docs app", 9000, Kind::App)])),
                Box::new(Fixed(ProviderId::Web, vec![("Docs web", 0, Kind::Web)])),
                Box::new(Fixed(ProviderId::Paths, vec![("Docs path", 0, Kind::Path)])),
                Box::new(Fixed(
                    ProviderId::Answers,
                    vec![("Docs answer", 9999, Kind::Answer)],
                )),
            ],
            Frecency::default(),
        );
        assert_eq!(
            titles(&mut e, "docs"),
            vec!["Docs path", "Docs answer", "Docs app", "Docs web"]
        );
        assert_eq!(titles(&mut e, "kind:path docs"), vec!["Docs path"]);
    }

    #[test]
    fn a_disabled_provider_is_skipped_everywhere_and_comes_back_when_enabled() {
        let mut e = Engine::new(
            vec![
                Box::new(Fixed(ProviderId::Apps, vec![("Fire app", 100, Kind::App)])),
                Box::new(Fixed(
                    ProviderId::Files,
                    vec![("Fire file", 100, Kind::File)],
                )),
            ],
            Frecency::default(),
        );
        assert_eq!(titles(&mut e, "fire").len(), 2);
        e.set_disabled(vec![ProviderId::Files]);
        assert!(!e.enabled(ProviderId::Files) && e.enabled(ProviderId::Apps));
        assert_eq!(titles(&mut e, "fire"), vec!["Fire app"]);
        // Also when a mode or a kind: filter names the disabled provider.
        assert!(e.search("fire", Mode::Files, NOW).is_empty());
        assert!(e.search("kind:file fire", Mode::All, NOW).is_empty());
        e.set_disabled(Vec::new());
        assert_eq!(titles(&mut e, "fire").len(), 2);
    }

    #[test]
    fn an_answer_ranks_above_a_better_scored_match() {
        let mut e = Engine::new(
            vec![
                Box::new(Fixed(
                    ProviderId::Apps,
                    vec![("Calculator 2", 5000, Kind::App)],
                )),
                Box::new(Fixed(ProviderId::Answers, vec![("2", 1, Kind::Answer)])),
            ],
            Frecency::default(),
        );
        assert_eq!(titles(&mut e, "2"), vec!["2", "Calculator 2"]);
    }

    #[test]
    fn picking_an_item_lifts_it_over_an_equal_match() {
        let mut e = Engine::new(
            vec![Box::new(Fixed(
                ProviderId::Apps,
                vec![("Fire A", 100, Kind::App), ("Fire B", 100, Kind::App)],
            ))],
            Frecency::default(),
        );
        assert_eq!(titles(&mut e, "fire"), vec!["Fire A", "Fire B"]);
        let b = e
            .search("fire", Mode::All, NOW)
            .into_iter()
            .find(|i| i.title == "Fire B")
            .unwrap();
        assert_eq!(e.activate(&b, NOW), Outcome::Copy("Fire B".into()));
        assert_eq!(titles(&mut e, "fire"), vec!["Fire B", "Fire A"]);
    }

    #[test]
    fn opening_with_an_app_counts_for_the_file_not_the_app() {
        let mut e = Engine::new(
            vec![Box::new(Fixed(
                ProviderId::Apps,
                vec![("Fire app", 100, Kind::App)],
            ))],
            Frecency::default(),
        );
        let app = e.search("fire", Mode::All, NOW).remove(0);
        let file = Item {
            key: "/a/b.txt".to_string(),
            kind: Kind::File,
            ..app.clone()
        };
        assert_eq!(
            e.open_with(&app, &file, NOW),
            Outcome::Copy("Fire app /a/b.txt".into())
        );
        assert_eq!(e.frecency.picks("/a/b.txt"), 1);
        assert_eq!(e.frecency.picks(&app.key), 0);
    }

    #[test]
    fn frecency_does_not_lift_a_fuzzy_match_over_a_prefix_match() {
        // Apps score a name-prefix match about 1000 above a fuzzy one.
        let mut e = Engine::new(
            vec![Box::new(Fixed(
                ProviderId::Apps,
                vec![("Firefox", 1200, Kind::App), ("Fire-ish", 150, Kind::App)],
            ))],
            Frecency::default(),
        );
        let fuzzy = e
            .search("fire", Mode::All, NOW)
            .into_iter()
            .find(|i| i.title == "Fire-ish")
            .unwrap();
        for _ in 0..100 {
            e.activate(&fuzzy, NOW);
        }
        assert_eq!(titles(&mut e, "fire")[0], "Firefox");
    }

    #[test]
    fn rows_keep_their_order_when_late_ones_join_them() {
        let mut e = Engine::new(
            vec![Box::new(Fixed(
                ProviderId::Apps,
                vec![("Firefox", 1200, Kind::App), ("Fire-ish", 150, Kind::App)],
            ))],
            Frecency::default(),
        );
        let fuzzy = e.search("fire", Mode::All, NOW).remove(1);
        for _ in 0..100 {
            e.activate(&fuzzy, NOW);
        }
        let mut results = e.search("fire", Mode::All, NOW);
        for _ in 0..2 {
            e.merge_from(&mut results, ProviderId::Files, Vec::new(), NOW);
        }
        assert_eq!(results[0].title, "Firefox");
    }

    /// Typo matches under a strict one, with `picked` picked many times.
    fn order_after_picking(picked: &str) -> Vec<String> {
        let mut e = Engine::new(
            vec![Box::new(Fixed(
                ProviderId::Apps,
                vec![
                    ("fire strict", 41, Kind::App),
                    ("fire whole", 40, Kind::App),
                    ("fire whole too", 40, Kind::App),
                    ("fire start", 20, Kind::App),
                ],
            ))],
            Frecency::default(),
        );
        let mut results = e.search("fire", Mode::All, NOW);
        let item = results.iter().find(|i| i.title == picked).unwrap().clone();
        for _ in 0..100 {
            e.activate(&item, NOW);
        }
        // Ranking again, as a slow provider's rows arriving does.
        e.merge_from(&mut results, ProviderId::Files, Vec::new(), NOW);
        let again = titles(&mut e, "fire");
        let merged: Vec<String> = results.into_iter().map(|i| i.title).collect();
        assert_eq!(merged, again);
        again
    }

    #[test]
    fn frecency_never_lifts_a_typo_match_over_a_strict_one() {
        assert_eq!(
            order_after_picking("fire whole too"),
            ["fire strict", "fire whole too", "fire whole", "fire start"]
        );
    }

    #[test]
    fn a_whole_word_typo_stays_above_a_picked_beginning() {
        assert_eq!(
            order_after_picking("fire start"),
            ["fire strict", "fire whole", "fire whole too", "fire start"]
        );
    }

    #[test]
    fn typo_matches_of_any_kind_come_after_every_strict_match_and_before_the_web() {
        let mut e = Engine::new(
            vec![Box::new(Fixed(
                ProviderId::Apps,
                vec![
                    ("fire web", 0, Kind::Web),
                    ("fire file typo", 40, Kind::File),
                    ("fire app start", 20, Kind::App),
                    ("fire app typo", 40, Kind::App),
                    ("fire clip", 9999, Kind::Clip),
                    ("fire file", 500, Kind::File),
                    ("fire event", 41, Kind::Event),
                    ("fire answer", 0, Kind::Answer),
                ],
            ))],
            Frecency::default(),
        );
        let app = e
            .search("fire", Mode::All, NOW)
            .into_iter()
            .find(|i| i.title == "fire app typo")
            .unwrap();
        e.activate(&app, NOW);
        assert_eq!(
            titles(&mut e, "fire"),
            [
                "fire answer",
                "fire event",
                "fire file",
                "fire clip",
                "fire app typo",
                "fire app start",
                "fire file typo",
                "fire web"
            ]
        );
    }

    fn engine() -> Engine {
        Engine::new(
            vec![
                Box::new(Fixed(ProviderId::Apps, vec![("Files", 900, Kind::App)])),
                Box::new(Fixed(
                    ProviderId::Actions,
                    vec![("Files Settings", 950, Kind::Action)],
                )),
                Box::new(Fixed(ProviderId::Web, vec![("Files", 0, Kind::Web)])),
            ],
            Frecency::default(),
        )
    }

    #[test]
    fn the_web_row_comes_last_and_answers_first() {
        let mut e = engine();
        let kinds: Vec<Kind> = e
            .search("files", Mode::All, NOW)
            .into_iter()
            .map(|i| i.kind)
            .collect();
        assert_eq!(kinds, vec![Kind::Action, Kind::App, Kind::Web]);
    }

    #[test]
    fn a_mode_keeps_only_its_providers() {
        let mut e = engine();
        let kinds = |e: &mut Engine, m| {
            e.search("files", m, NOW)
                .into_iter()
                .map(|i| i.kind)
                .collect::<Vec<_>>()
        };
        assert_eq!(kinds(&mut e, Mode::Apps), vec![Kind::App]);
        assert_eq!(kinds(&mut e, Mode::Actions), vec![Kind::Action]);
        assert!(kinds(&mut e, Mode::Clipboard).is_empty());
    }

    #[test]
    fn a_kind_filter_narrows_and_is_not_searched_for() {
        let mut e = engine();
        let found = e.search("kind:app files", Mode::All, NOW);
        assert_eq!(
            found.iter().map(|i| i.kind).collect::<Vec<_>>(),
            vec![Kind::App]
        );
        assert_eq!(
            e.search("/settings files", Mode::All, NOW)[0].title,
            "Files Settings"
        );
    }

    #[test]
    fn people_and_events_rank_below_apps_and_above_files() {
        let e = engine();
        let row = |kind, provider, score| Item {
            provider,
            key: format!("{kind:?}"),
            title: format!("{kind:?}"),
            subtitle: None,
            icon: None,
            score,
            kind,
        };
        let ranked = e.rank(
            vec![
                row(Kind::Clip, ProviderId::Clipboard, 9000),
                row(Kind::File, ProviderId::Files, 8000),
                row(Kind::Event, ProviderId::Calendar, 7000),
                row(Kind::Contact, ProviderId::Contacts, 6000),
                row(Kind::App, ProviderId::Apps, 100),
            ],
            NOW,
        );
        let kinds: Vec<Kind> = ranked.iter().map(|i| i.kind).collect();
        assert_eq!(
            kinds,
            [
                Kind::App,
                Kind::Event,
                Kind::Contact,
                Kind::File,
                Kind::Clip
            ]
        );
    }

    #[test]
    fn late_file_rows_go_below_instant_rows_and_above_the_web_row() {
        let mut e = engine();
        let mut results = e.search("files", Mode::All, NOW);
        let file = |t: &str, score| Item {
            provider: ProviderId::Files,
            key: format!("/home/p/{t}"),
            title: t.to_string(),
            subtitle: None,
            icon: None,
            score,
            kind: Kind::File,
        };
        e.merge_from(
            &mut results,
            ProviderId::Files,
            vec![file("files.txt", 5000)],
            NOW,
        );
        let titles: Vec<&str> = results.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles, ["Files Settings", "Files", "files.txt", "Files"]);
        assert_eq!(results[3].kind, Kind::Web);
        // A newer batch replaces the old one.
        e.merge_from(
            &mut results,
            ProviderId::Files,
            vec![file("FILES.md", 10)],
            NOW,
        );
        let titles: Vec<&str> = results.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles, ["Files Settings", "Files", "FILES.md", "Files"]);
    }

    #[test]
    fn typed_queries_and_clipboard_ids_are_never_remembered() {
        let mut e = engine();
        for kind in [Kind::Web, Kind::Clip, Kind::Ask, Kind::Answer, Kind::Window] {
            let item = Item {
                provider: ProviderId::Web,
                key: format!("secret query {kind:?}"),
                title: String::new(),
                subtitle: None,
                icon: None,
                score: 0,
                kind,
            };
            e.activate(&item, NOW);
            assert_eq!(e.frecency.boost(&item.key, NOW), 0, "{kind:?}");
        }
        let app = e
            .search("files", Mode::All, NOW)
            .into_iter()
            .find(|i| i.kind == Kind::App)
            .unwrap();
        e.activate(&app, NOW);
        assert!(e.frecency.boost(&app.key, NOW) > 0);
    }

    #[test]
    fn nothing_typed_lists_nothing_except_inside_a_mode() {
        let mut e = engine();
        assert!(e.search("  ", Mode::All, NOW).is_empty());
    }

    #[test]
    fn the_files_mode_and_filter_search_files() {
        assert!(searches("report", Mode::Files, ProviderId::Files));
        assert!(!searches("report", Mode::Apps, ProviderId::Files));
        assert!(searches("report", Mode::All, ProviderId::Files));
        assert!(searches("kind:folder taxes", Mode::Apps, ProviderId::Files));
        assert!(!searches("kind:app taxes", Mode::All, ProviderId::Files));
    }

    #[test]
    fn an_unknown_kind_is_part_of_the_query() {
        assert!(parse_kind("kind:spaceship x").is_none());
        assert!(parse_kind("/usr/bin").is_none());
        assert!(parse_kind("fire").is_none());
        assert_eq!(parse_kind("kind:app").map(|(_, rest)| rest), Some(""));
    }

    #[test]
    fn results_are_capped() {
        let many: Vec<(&'static str, u32, Kind)> = (0..80)
            .map(|i| (&*Box::leak(format!("x{i}").into_boxed_str()), i, Kind::App))
            .collect();
        let mut e = Engine::new(
            vec![Box::new(Fixed(ProviderId::Apps, many))],
            Frecency::default(),
        );
        assert_eq!(e.search("x", Mode::All, NOW).len(), MAX_RESULTS);
    }

    #[test]
    fn the_pane_says_how_often_an_app_was_opened() {
        let mut e = Engine::new(
            vec![Box::new(Fixed(
                ProviderId::Apps,
                vec![("Firefox", 10, Kind::App)],
            ))],
            Frecency::default(),
        );
        let row = e.search("fire", Mode::All, NOW).remove(0);
        assert!(e.preview(&row).facts.is_empty());
        e.activate(&row, NOW);
        e.activate(&row, NOW);
        assert_eq!(
            e.preview(&row).facts,
            [("Opened".to_string(), "2 times".to_string())]
        );
    }

    #[test]
    fn opened_counts_read_as_words_and_skip_kinds_that_are_not_opened() {
        assert_eq!(opened_fact(Kind::File, 1).unwrap().1, "once");
        // A pasted path is a file too.
        assert_eq!(opened_fact(Kind::Path, 3).unwrap().1, "3 times");
        assert_eq!(opened_fact(Kind::App, 0), None);
        assert_eq!(opened_fact(Kind::Contact, 5), None);
    }

    #[test]
    fn a_command_query_searches_commands_alone() {
        for q in ["> ls", ": ls", "t: ls", "run ls"] {
            assert_eq!(scope(q, Mode::Apps), (Some(&[ProviderId::Commands][..]), q));
            assert!(!searches(q, Mode::All, ProviderId::Files), "{q}");
        }
        assert_eq!(scope("running", Mode::All), (None, "running"));
    }

    #[test]
    fn a_program_to_stop_ranks_below_apps_and_files_and_above_the_clipboard() {
        let fixed = |id, title, score, kind| -> Box<dyn Provider + Send> {
            Box::new(Fixed(id, vec![(title, score, kind)]))
        };
        let mut e = Engine::new(
            vec![
                fixed(ProviderId::Web, "kill x web", 0, Kind::Web),
                fixed(ProviderId::Clipboard, "kill x clip", 9000, Kind::Clip),
                fixed(
                    ProviderId::Programs,
                    "kill x running",
                    9000,
                    Kind::ForceQuit,
                ),
                fixed(ProviderId::Files, "kill x file", 100, Kind::File),
                fixed(ProviderId::Apps, "kill x app", 100, Kind::App),
            ],
            Frecency::default(),
        );
        assert_eq!(
            titles(&mut e, "kill x"),
            [
                "kill x app",
                "kill x file",
                "kill x running",
                "kill x clip",
                "kill x web"
            ]
        );
        // A score as low as a typo match's does not move a program row among the guesses.
        assert_eq!(e.query_one(ProviderId::Programs, "kill x").len(), 1);
        let row = e.search("kill x", Mode::All, NOW).remove(2);
        e.activate(&row, NOW);
        assert_eq!(e.frecency.picks(&row.key), 0);
    }
}
