//! Calendar events from Evolution Data Server, matched by summary, location
//! and the start of the description. Enter opens a calendar app when one is
//! installed, else copies "summary, time, location".

use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Datelike, Timelike, Utc};
use chrono_tz::Tz;
use cosmic::widget::icon;

use super::kit::eds::Shared;
use super::kit::ical::Event;
use crate::fuzzy::{Fuzzy, is_typo, keep_typo_order};
use crate::providers::answers::local_zone;
use crate::providers::{Item, Kind, Outcome, Provider, ProviderId};

const MAX_ROWS: usize = 10;
const MIN_QUERY_CHARS: usize = 2;
/// How much of a description is searched.
const DESCRIPTION_CHARS: usize = 200;
/// Added to a match for how near the event is: up to this many for an event
/// still to come (one fewer per day away), half that for one already over.
const NEAR_BONUS: u32 = 99;

/// Calendar apps and the argv that opens each, in order of preference.
const CALENDAR_APPS: &[(&str, &[&str])] = &[
    ("gnome-calendar", &["gnome-calendar"]),
    ("io.elementary.calendar", &["io.elementary.calendar"]),
    ("merkuro-calendar", &["merkuro-calendar"]),
    ("korganizer", &["korganizer"]),
    ("evolution", &["evolution", "-c", "calendar"]),
];

/// The first calendar app found in `path_var` (a `PATH` value), as an argv.
pub fn calendar_app(path_var: &str) -> Option<Vec<String>> {
    CALENDAR_APPS.iter().find_map(|(bin, argv)| {
        std::env::split_paths(path_var)
            .any(|dir| Path::new(&dir).join(bin).is_file())
            .then(|| argv.iter().map(|a| a.to_string()).collect())
    })
}

pub struct Calendar {
    shared: Arc<Mutex<Shared>>,
    snapshot: Arc<Vec<Event>>,
    version: u64,
    fuzzy: Fuzzy,
    icon: icon::Handle,
    app: Option<Vec<String>>,
}

fn clock(h: u32, m: u32, meridiem: bool) -> String {
    let h12 = match h % 12 {
        0 => 12,
        h => h,
    };
    let suffix = if meridiem {
        if h < 12 { " AM" } else { " PM" }
    } else {
        ""
    };
    format!("{h12}:{m:02}{suffix}")
}

/// "Tue Dec 22": the year follows when it is not the current one.
fn day_label(d: chrono::NaiveDate, now_year: i32) -> String {
    let base = d.format("%a %b %-d").to_string();
    if d.year() == now_year {
        base
    } else {
        format!("{base} {}", d.year())
    }
}

/// When an event happens, in `zone`: "Tue Dec 22, 3:00 – 4:00 PM", or
/// "Tue Dec 22, All day".
pub fn when_text(ev: &Event, zone: Tz, now: DateTime<Utc>) -> String {
    let now_year = now.with_timezone(&zone).year();
    if ev.all_day {
        // Dates, not instants: an all-day event is on the same days everywhere.
        let first = ev.start.date();
        let last = (ev.start + ev.duration - chrono::Duration::days(1))
            .date()
            .max(first);
        let range = if last == first {
            day_label(first, now_year)
        } else {
            format!(
                "{} – {}",
                day_label(first, now_year),
                day_label(last, now_year)
            )
        };
        return format!("{range}, All day");
    }
    let start = ev.start_utc().with_timezone(&zone);
    let end = ev.end_utc().with_timezone(&zone);
    let (sd, ed) = (start.date_naive(), end.date_naive());
    if end == start {
        return format!(
            "{}, {}",
            day_label(sd, now_year),
            clock(start.hour(), start.minute(), true)
        );
    }
    if sd == ed {
        let same_half = (start.hour() < 12) == (end.hour() < 12);
        return format!(
            "{}, {} – {}",
            day_label(sd, now_year),
            clock(start.hour(), start.minute(), !same_half),
            clock(end.hour(), end.minute(), true)
        );
    }
    format!(
        "{}, {} – {}, {}",
        day_label(sd, now_year),
        clock(start.hour(), start.minute(), true),
        day_label(ed, now_year),
        clock(end.hour(), end.minute(), true)
    )
}

/// The row subtitle: the time, then the first line of the location.
pub fn subtitle(ev: &Event, zone: Tz, now: DateTime<Utc>) -> String {
    let when = when_text(ev, zone, now);
    match ev.location.lines().next().map(str::trim) {
        Some(l) if !l.is_empty() => format!("{when} · {l}"),
        _ => when,
    }
}

fn key(ev: &Event) -> String {
    format!("event:{}:{}", ev.uid, ev.start.format("%Y%m%dT%H%M%S"))
}

impl Calendar {
    pub fn new(shared: Arc<Mutex<Shared>>) -> Calendar {
        Calendar::with_app(
            shared,
            std::env::var("PATH").ok().and_then(|p| calendar_app(&p)),
        )
    }

    fn with_app(shared: Arc<Mutex<Shared>>, app: Option<Vec<String>>) -> Calendar {
        Calendar {
            shared,
            snapshot: Arc::new(Vec::new()),
            version: 0,
            fuzzy: Fuzzy::default(),
            icon: icon::from_name("x-office-calendar").size(32).handle(),
            app,
        }
    }

    #[cfg(test)]
    fn with_events(events: Vec<Event>, app: Option<Vec<String>>) -> Calendar {
        let shared = Arc::new(Mutex::new(Shared {
            events: Arc::new(events),
            version: 1,
            ..Shared::default()
        }));
        Calendar::with_app(shared, app)
    }

    fn refresh(&mut self) {
        if let Ok(s) = self.shared.try_lock()
            && s.version != self.version
        {
            self.snapshot = s.events.clone();
            self.version = s.version;
        }
    }

    /// `query` as of `now`, in `zone`.
    pub fn query_at(&mut self, query: &str, zone: Tz, now: DateTime<Utc>) -> Vec<Item> {
        self.refresh();
        if query.trim().chars().count() < MIN_QUERY_CHARS || self.snapshot.is_empty() {
            return Vec::new();
        }
        let Some(q) = self.fuzzy.prepare(query) else {
            return Vec::new();
        };
        let mut hits: Vec<(u32, u32, &Event)> = Vec::new();
        for ev in self.snapshot.iter() {
            let mut best = self.fuzzy.name_score(&q, &ev.summary);
            if !ev.location.is_empty() {
                best = best.max(self.fuzzy.score(&q, &ev.location));
            }
            if !ev.description.is_empty() {
                let head: String = ev.description.chars().take(DESCRIPTION_CHARS).collect();
                best = best.max(self.fuzzy.score(&q, &head));
            }
            let Some(score) = best else { continue };
            let (start, end) = (ev.start_utc(), ev.end_utc());
            let near = if end > now {
                NEAR_BONUS.saturating_sub((start - now).num_days().max(0) as u32)
            } else {
                (NEAR_BONUS / 2).saturating_sub((now - end).num_days().max(0) as u32)
            };
            // A typo match stays in its own band; nearness only orders it.
            if is_typo(score) {
                hits.push((score, near, ev));
            } else {
                hits.push((score + near, 0, ev));
            }
        }
        hits.sort_by(|a, b| {
            (b.0, b.1)
                .cmp(&(a.0, a.1))
                .then_with(|| a.2.start_utc().cmp(&b.2.start_utc()))
        });
        hits.truncate(MAX_ROWS);
        keep_typo_order(hits.iter_mut().map(|h| &mut h.0));
        hits.into_iter()
            .map(|(score, _, ev)| Item {
                provider: ProviderId::Calendar,
                key: key(ev),
                title: ev.summary.clone(),
                subtitle: Some(subtitle(ev, zone, now)),
                icon: Some(self.icon.clone()),
                score,
                kind: Kind::Event,
            })
            .collect()
    }

    fn copy_text(&self, ev: &Event) -> String {
        let when = when_text(ev, local_zone(), Utc::now());
        let mut parts = vec![ev.summary.clone(), when];
        if let Some(l) = ev
            .location
            .lines()
            .next()
            .map(str::trim)
            .filter(|l| !l.is_empty())
        {
            parts.push(l.to_string());
        }
        parts.join(", ")
    }

    /// The other thing Enter can do: copy the event as text. (The default is
    /// to open the calendar app when there is one.)
    pub fn copy_outcome(&self, item: &Item) -> Outcome {
        self.snapshot
            .iter()
            .find(|e| key(e) == item.key)
            .map_or(Outcome::Nothing, |e| Outcome::Copy(self.copy_text(e)))
    }
}

impl Provider for Calendar {
    fn id(&self) -> ProviderId {
        ProviderId::Calendar
    }

    fn query(&mut self, query: &str) -> Vec<Item> {
        self.query_at(query, local_zone(), Utc::now())
    }

    fn activate(&self, item: &Item) -> Outcome {
        match &self.app {
            Some(argv) => Outcome::Spawn(argv.clone()),
            None => self.copy_outcome(item),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, NaiveDate, TimeZone};
    use chrono_tz::America::New_York;

    fn ny(y: i32, m: u32, d: u32, h: u32, min: u32) -> chrono::NaiveDateTime {
        NaiveDate::from_ymd_opt(y, m, d)
            .unwrap()
            .and_hms_opt(h, min, 0)
            .unwrap()
    }

    fn event(summary: &str, start: chrono::NaiveDateTime, minutes: i64) -> Event {
        Event {
            uid: summary.to_lowercase().replace(' ', "-"),
            summary: summary.into(),
            location: String::new(),
            description: String::new(),
            all_day: false,
            start,
            tz: New_York,
            duration: Duration::minutes(minutes),
            rrule: None,
            exdates: Vec::new(),
            recurrence_id: None,
        }
    }

    /// 2026-12-18 12:00 in New York.
    fn now() -> DateTime<Utc> {
        New_York
            .with_ymd_and_hms(2026, 12, 18, 12, 0, 0)
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn same_half_day_spans_share_one_meridiem() {
        let e = event("x", ny(2026, 12, 22, 15, 0), 60);
        assert_eq!(when_text(&e, New_York, now()), "Tue Dec 22, 3:00 – 4:00 PM");
        let e = event("x", ny(2026, 12, 22, 9, 15), 90);
        assert_eq!(
            when_text(&e, New_York, now()),
            "Tue Dec 22, 9:15 – 10:45 AM"
        );
    }

    #[test]
    fn spans_across_noon_midnight_and_days_name_both_ends() {
        let e = event("x", ny(2026, 12, 22, 11, 30), 90);
        assert_eq!(
            when_text(&e, New_York, now()),
            "Tue Dec 22, 11:30 AM – 1:00 PM"
        );
        let e = event("x", ny(2026, 12, 22, 22, 0), 180);
        assert_eq!(
            when_text(&e, New_York, now()),
            "Tue Dec 22, 10:00 PM – Wed Dec 23, 1:00 AM"
        );
        let e = event("x", ny(2026, 12, 22, 0, 0), 30);
        assert_eq!(
            when_text(&e, New_York, now()),
            "Tue Dec 22, 12:00 – 12:30 AM"
        );
    }

    #[test]
    fn a_zero_length_event_shows_its_start_alone() {
        let e = event("x", ny(2026, 12, 22, 12, 0), 0);
        assert_eq!(when_text(&e, New_York, now()), "Tue Dec 22, 12:00 PM");
    }

    #[test]
    fn times_show_in_the_viewers_zone_not_the_events() {
        // 15:00 in Los Angeles is 18:00 in New York.
        let mut e = event("x", ny(2026, 12, 22, 15, 0), 60);
        e.tz = chrono_tz::America::Los_Angeles;
        assert_eq!(when_text(&e, New_York, now()), "Tue Dec 22, 6:00 – 7:00 PM");
        // A 22:00 Los Angeles start is already the next day in New York.
        let mut e = event("x", ny(2026, 12, 22, 22, 0), 60);
        e.tz = chrono_tz::America::Los_Angeles;
        assert_eq!(when_text(&e, New_York, now()), "Wed Dec 23, 1:00 – 2:00 AM");
    }

    #[test]
    fn all_day_events_say_all_day_with_an_inclusive_last_day() {
        let mut e = event("x", ny(2026, 12, 24, 0, 0), 0);
        e.all_day = true;
        e.duration = Duration::days(1);
        assert_eq!(when_text(&e, New_York, now()), "Thu Dec 24, All day");
        e.duration = Duration::days(3);
        assert_eq!(
            when_text(&e, New_York, now()),
            "Thu Dec 24 – Sat Dec 26, All day"
        );
    }

    #[test]
    fn another_years_events_carry_the_year() {
        let e = event("x", ny(2027, 1, 5, 15, 0), 60);
        assert_eq!(
            when_text(&e, New_York, now()),
            "Tue Jan 5 2027, 3:00 – 4:00 PM"
        );
    }

    #[test]
    fn the_subtitle_adds_the_first_line_of_the_location() {
        let mut e = event("x", ny(2026, 12, 22, 15, 0), 60);
        e.location = "Room 4\n1 Main St".into();
        assert_eq!(
            subtitle(&e, New_York, now()),
            "Tue Dec 22, 3:00 – 4:00 PM · Room 4"
        );
    }

    fn cal(events: Vec<Event>) -> Calendar {
        Calendar::with_events(events, None)
    }

    fn titles(c: &mut Calendar, q: &str) -> Vec<String> {
        c.query_at(q, New_York, now())
            .into_iter()
            .map(|i| i.title)
            .collect()
    }

    #[test]
    fn summary_location_and_description_match_and_late_description_text_does_not() {
        let mut dentist = event("Dentist", ny(2026, 12, 22, 15, 0), 60);
        dentist.location = "Elm Street Clinic".into();
        let mut review = event("Quarterly review", ny(2026, 12, 23, 10, 0), 60);
        review.description = "Agenda: budget".into();
        let mut late = event("Offsite", ny(2026, 12, 24, 10, 0), 60);
        late.description = format!("{}budget", "x ".repeat(150));
        let mut c = cal(vec![dentist, review, late]);
        assert_eq!(titles(&mut c, "dentist"), ["Dentist"]);
        assert_eq!(titles(&mut c, "elm street"), ["Dentist"]);
        assert_eq!(titles(&mut c, "budget"), ["Quarterly review"]);
        assert!(c.query_at("a", New_York, now()).is_empty());
    }

    #[test]
    fn a_typo_finds_a_summary_whole_words_first_then_the_nearest() {
        let mut party = event("Dentists party", ny(2026, 12, 22, 9, 0), 60);
        party.location = "Clinic".into();
        let mut c = cal(vec![
            party,
            event("Dentist old", ny(2026, 11, 2, 9, 0), 60),
            event("Dentist soon", ny(2026, 12, 23, 9, 0), 60),
        ]);
        let rows = c.query_at("dentsit", New_York, now());
        let got: Vec<_> = rows.iter().map(|r| (r.title.as_str(), r.score)).collect();
        // "Dentists" matches by its beginning only.
        assert_eq!(
            got,
            [
                ("Dentist soon", 40),
                ("Dentist old", 39),
                ("Dentists party", 20)
            ]
        );
        // The location stays strict.
        assert!(c.query_at("clibic", New_York, now()).is_empty());
    }

    #[test]
    fn among_equal_matches_the_soonest_upcoming_comes_first_then_the_recent_past() {
        let mut c = cal(vec![
            event("Sync", ny(2026, 12, 10, 10, 0), 30),
            event("Sync", ny(2026, 12, 28, 10, 0), 30),
            event("Sync", ny(2026, 12, 20, 10, 0), 30),
            event("Sync", ny(2026, 11, 20, 10, 0), 30),
        ]);
        let rows = c.query_at("sync", New_York, now());
        let subs: Vec<_> = rows.iter().map(|r| r.subtitle.clone().unwrap()).collect();
        assert_eq!(
            subs,
            [
                "Sun Dec 20, 10:00 – 10:30 AM",
                "Mon Dec 28, 10:00 – 10:30 AM",
                "Thu Dec 10, 10:00 – 10:30 AM",
                "Fri Nov 20, 10:00 – 10:30 AM",
            ]
        );
    }

    #[test]
    fn a_nearer_event_leads_when_both_names_start_with_the_query() {
        let mut c = cal(vec![
            event("Dentist appointment", ny(2026, 12, 19, 10, 0), 30),
            event("Dentist", ny(2027, 3, 1, 10, 0), 30),
        ]);
        assert_eq!(titles(&mut c, "dentist")[0], "Dentist appointment");
    }

    #[test]
    fn enter_opens_the_calendar_app_or_copies_the_event_as_text() {
        let mut e = event("Dentist", ny(2026, 12, 22, 15, 0), 60);
        e.location = "Elm Street".into();
        let mut with_app =
            Calendar::with_events(vec![e.clone()], Some(vec!["gnome-calendar".into()]));
        let item = with_app.query_at("dentist", New_York, now()).remove(0);
        assert_eq!(
            with_app.activate(&item),
            Outcome::Spawn(vec!["gnome-calendar".into()])
        );
        let mut without = cal(vec![e]);
        let item = without.query_at("dentist", New_York, now()).remove(0);
        let Outcome::Copy(text) = without.activate(&item) else {
            panic!("expected a copy");
        };
        assert!(
            text.starts_with("Dentist, ") && text.ends_with(", Elm Street"),
            "{text}"
        );
    }

    #[test]
    fn the_calendar_app_is_found_on_the_path() {
        let dir = std::env::temp_dir().join(format!("sextant-cal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.to_string_lossy().to_string();
        assert_eq!(calendar_app(&path), None);
        std::fs::write(dir.join("evolution"), "").unwrap();
        assert_eq!(
            calendar_app(&path),
            Some(vec!["evolution".into(), "-c".into(), "calendar".into()])
        );
        std::fs::write(dir.join("gnome-calendar"), "").unwrap();
        assert_eq!(calendar_app(&path), Some(vec!["gnome-calendar".into()]));
        std::fs::remove_file(dir.join("evolution")).unwrap();
        std::fs::remove_file(dir.join("gnome-calendar")).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }
}
