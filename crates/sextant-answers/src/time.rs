//! Time-zone answers: "time in paris", "3pm pst in london", "noon in sydney".

use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::{DateTime, FixedOffset, LocalResult, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;

use crate::Answer;

const ZONE_TAB: &str = include_str!("../data/zone1970.tab");
const COUNTRY_TAB: &str = include_str!("../data/iso3166.tab");

/// A zone a query can name: an IANA zone, or a fixed-offset abbreviation.
#[derive(Clone, Copy)]
enum Zone {
    Named(Tz),
    Fixed(FixedOffset, Option<&'static str>),
}

/// A zone plus the label shown for it.
struct Place {
    zone: Zone,
    label: String,
}

/// (abbreviation, UTC offset in minutes). Fixed: "est" stays -5:00 in summer.
const FIXED: [(&str, i32); 18] = [
    ("utc", 0),
    ("gmt", 0),
    ("z", 0),
    ("pst", -480),
    ("pdt", -420),
    ("mst", -420),
    ("mdt", -360),
    ("cst", -360),
    ("cdt", -300),
    ("est", -300),
    ("edt", -240),
    ("bst", 60),
    ("cet", 60),
    ("cest", 120),
    ("ist", 330),
    ("jst", 540),
    ("aest", 600),
    ("aedt", 660),
];

/// Abbreviations that follow daylight saving, so they name a zone.
const FLOATING: [(&str, Tz); 4] = [
    ("pt", Tz::America__Los_Angeles),
    ("mt", Tz::America__Denver),
    ("ct", Tz::America__Chicago),
    ("et", Tz::America__New_York),
];

/// Names people type that are not an ISO country or zone city name.
const ALIASES: [(&str, Tz); 8] = [
    ("dr congo", Tz::Africa__Kinshasa),
    ("uk", Tz::Europe__London),
    ("britain", Tz::Europe__London),
    ("england", Tz::Europe__London),
    ("usa", Tz::America__New_York),
    ("america", Tz::America__New_York),
    ("south korea", Tz::Asia__Seoul),
    ("nz", Tz::Pacific__Auckland),
];

/// The zone people mean by a country that spans several; zone1970.tab's first line is not it.
const COUNTRY_ZONE: [(&str, Tz); 22] = [
    ("CA", Tz::America__Toronto),
    ("US", Tz::America__New_York),
    ("AU", Tz::Australia__Sydney),
    ("BR", Tz::America__Sao_Paulo),
    ("RU", Tz::Europe__Moscow),
    ("MX", Tz::America__Mexico_City),
    ("ID", Tz::Asia__Jakarta),
    ("CN", Tz::Asia__Shanghai),
    ("KZ", Tz::Asia__Almaty),
    ("AR", Tz::America__Argentina__Buenos_Aires),
    ("CL", Tz::America__Santiago),
    ("ES", Tz::Europe__Madrid),
    ("PT", Tz::Europe__Lisbon),
    ("NZ", Tz::Pacific__Auckland),
    ("MN", Tz::Asia__Ulaanbaatar),
    ("GL", Tz::America__Nuuk),
    ("KI", Tz::Pacific__Tarawa),
    ("FM", Tz::Pacific__Pohnpei),
    ("CD", Tz::Africa__Kinshasa),
    ("EC", Tz::America__Guayaquil),
    ("MY", Tz::Asia__Kuala_Lumpur),
    ("UA", Tz::Europe__Kyiv),
];

struct Tables {
    /// Lowercase city or country name to zone.
    places: HashMap<String, Tz>,
}

static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    let mut places: HashMap<String, Tz> = HashMap::new();
    for tz in chrono_tz::TZ_VARIANTS {
        let name = tz.name();
        if name.starts_with("Etc/") {
            continue;
        }
        if let Some(city) = name.rsplit('/').next().filter(|_| name.contains('/')) {
            places
                .entry(city.replace('_', " ").to_lowercase())
                .or_insert(tz);
        }
    }
    // Country -> first zone listed for it in zone1970.tab, unless overridden.
    let mut country_zone: HashMap<&str, Tz> = HashMap::new();
    for line in ZONE_TAB.lines().filter(|l| !l.starts_with('#')) {
        let mut cols = line.split('\t');
        let (Some(codes), _, Some(zone)) = (cols.next(), cols.next(), cols.next()) else {
            continue;
        };
        let Ok(tz) = zone.parse::<Tz>() else { continue };
        for code in codes.split(',') {
            country_zone.entry(code).or_insert(tz);
        }
    }
    for (code, tz) in COUNTRY_ZONE {
        country_zone.insert(code, tz);
    }
    for line in COUNTRY_TAB.lines().filter(|l| !l.starts_with('#')) {
        let mut cols = line.split('\t');
        let (Some(code), Some(name)) = (cols.next(), cols.next()) else {
            continue;
        };
        if let Some(tz) = country_zone.get(code) {
            places.entry(name.to_lowercase()).or_insert(*tz);
        }
    }
    for (name, tz) in ALIASES {
        places.insert(name.to_string(), tz);
    }
    Tables { places }
});

/// Answers a time-zone query, or None. `now` is the current instant and `local` the user's zone.
pub fn time_answer(query: &str, now: DateTime<Utc>, local: Tz) -> Option<Answer> {
    let q = query.trim();
    if q.len() > 80 {
        return None;
    }
    let lower = q.to_lowercase();
    // Cheap rejection before any table work: a time word or a clock-like token.
    let has_time_word =
        lower.contains("time") || lower.contains("noon") || lower.contains("midnight");
    if !has_time_word && !lower.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    let words: Vec<&str> = lower.split_whitespace().collect();
    if let Some((clock, rest)) = take_clock(&words) {
        return convert_clock(clock, rest, now, local);
    }
    let target = time_target(&words)?;
    let dest = place_for(&target)?;
    Some(render(now, &dest))
}

/// The place named by "time in X", "X time", "X local time", "what time is it in X".
fn time_target(words: &[&str]) -> Option<String> {
    const LEADS: [&[&str]; 5] = [
        &["what", "time", "is", "it", "in"],
        &["current", "time", "in"],
        &["local", "time", "in"],
        &["time", "in"],
        &["time", "at"],
    ];
    for lead in LEADS {
        if words.len() > lead.len() && words[..lead.len()] == *lead {
            return Some(words[lead.len()..].join(" "));
        }
    }
    let mut end = words.len();
    if words.ends_with(&["time", "now"]) {
        end -= 1;
    }
    if end >= 2 && words[end - 1] == "time" {
        end -= 1;
        if end >= 2 && words[end - 1] == "local" {
            end -= 1;
        }
        return Some(words[..end].join(" "));
    }
    None
}

/// A clock time at the front of the query, and the words after it.
fn take_clock<'a, 'b>(words: &'b [&'a str]) -> Option<(NaiveTime, &'b [&'a str])> {
    let first = *words.first()?;
    match first {
        "noon" => return Some((NaiveTime::from_hms_opt(12, 0, 0)?, &words[1..])),
        "midnight" => return Some((NaiveTime::from_hms_opt(0, 0, 0)?, &words[1..])),
        _ => {}
    }
    // "3 pm" as two words.
    if let Some(&meridiem) = words.get(1).filter(|w| matches!(**w, "am" | "pm")) {
        if let Some(t) = parse_clock(&format!("{first}{meridiem}")) {
            return Some((t, &words[2..]));
        }
    }
    parse_clock(first).map(|t| (t, &words[1..]))
}

/// "3pm", "3:30pm", "15:30". A bare number is not a clock time.
fn parse_clock(token: &str) -> Option<NaiveTime> {
    let (body, meridiem) = match token.strip_suffix("am") {
        Some(b) => (b, Some(false)),
        None => match token.strip_suffix("pm") {
            Some(b) => (b, Some(true)),
            None => (token, None),
        },
    };
    let (h, m) = match body.split_once(':') {
        Some((h, m)) if m.len() == 2 => (h, m.parse::<u32>().ok()?),
        Some(_) => return None,
        None if meridiem.is_some() => (body, 0),
        None => return None,
    };
    if h.is_empty() || h.len() > 2 || !h.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut hour: u32 = h.parse().ok()?;
    match meridiem {
        Some(pm) => {
            if !(1..=12).contains(&hour) {
                return None;
            }
            hour = hour % 12 + if pm { 12 } else { 0 };
        }
        None if hour > 23 => return None,
        None => {}
    }
    NaiveTime::from_hms_opt(hour, m, 0)
}

/// "<clock> [source] in|to <destination>": today's clock time in the source zone, shown in the destination.
fn convert_clock(clock: NaiveTime, rest: &[&str], now: DateTime<Utc>, local: Tz) -> Option<Answer> {
    if rest.is_empty() {
        return None;
    }
    let sep = rest.iter().position(|w| matches!(*w, "in" | "to"));
    let (source, dest) = match sep {
        Some(i) => {
            let dest = rest[i + 1..].join(" ");
            let source = rest[..i].join(" ");
            let source = if source.is_empty() {
                None
            } else {
                Some(source)
            };
            (source, dest)
        }
        None => (Some(rest.join(" ")), String::new()),
    };
    let source = match source {
        Some(s) => place_for(&s)?,
        None => Place {
            zone: Zone::Named(local),
            label: String::new(),
        },
    };
    let dest = if dest.is_empty() {
        Place {
            zone: Zone::Named(local),
            label: String::new(),
        }
    } else {
        place_for(&dest)?
    };
    let today = zone_date(now, source.zone);
    let instant = from_local(source.zone, today.and_time(clock))?;
    Some(render(instant, &dest))
}

fn zone_date(instant: DateTime<Utc>, zone: Zone) -> chrono::NaiveDate {
    match zone {
        Zone::Named(tz) => instant.with_timezone(&tz).date_naive(),
        Zone::Fixed(off, _) => instant.with_timezone(&off).date_naive(),
    }
}

fn from_local(zone: Zone, naive: chrono::NaiveDateTime) -> Option<DateTime<Utc>> {
    match zone {
        Zone::Named(tz) => match tz.from_local_datetime(&naive) {
            LocalResult::Single(t) => Some(t.with_timezone(&Utc)),
            LocalResult::Ambiguous(t, _) => Some(t.with_timezone(&Utc)),
            LocalResult::None => None,
        },
        Zone::Fixed(off, _) => off
            .from_local_datetime(&naive)
            .single()
            .map(|t| t.with_timezone(&Utc)),
    }
}

/// Resolves a typed place or abbreviation. An empty label means "the user's own zone".
fn place_for(name: &str) -> Option<Place> {
    if let Some(offset) = parse_utc_offset(name.trim()) {
        return Some(Place {
            zone: Zone::Fixed(offset, None),
            label: String::new(),
        });
    }
    let name = name.trim().replace(['_', '-'], " ");
    if let Some((abbr, minutes)) = FIXED.iter().find(|(a, _)| *a == name) {
        let offset = FixedOffset::east_opt(minutes * 60)?;
        return Some(Place {
            zone: Zone::Fixed(offset, Some(abbr)),
            label: String::new(),
        });
    }
    if let Some((_, tz)) = FLOATING.iter().find(|(a, _)| *a == name) {
        return Some(Place {
            zone: Zone::Named(*tz),
            label: name.to_uppercase(),
        });
    }
    let tz = TABLES.places.get(&name)?;
    Some(Place {
        zone: Zone::Named(*tz),
        label: title_case(&name),
    })
}

/// "utc+5", "gmt -3", "UTC+05:30": the offset as written (east is plus).
fn parse_utc_offset(name: &str) -> Option<FixedOffset> {
    let rest = name
        .strip_prefix("utc")
        .or_else(|| name.strip_prefix("gmt"))?
        .trim_start();
    let (sign, body) = match rest.as_bytes().first()? {
        b'+' => (1, &rest[1..]),
        b'-' => (-1, &rest[1..]),
        _ => return None,
    };
    let (h, m) = match body.split_once(':') {
        Some((h, m)) if m.len() == 2 => (h, m),
        Some(_) => return None,
        None => (body, "0"),
    };
    let all_digits =
        |s: &str| !s.is_empty() && s.len() <= 2 && s.bytes().all(|b| b.is_ascii_digit());
    if !all_digits(h) || !all_digits(m) {
        return None;
    }
    let (h, m): (i32, i32) = (h.parse().ok()?, m.parse().ok()?);
    if h > 14 || m > 59 {
        return None;
    }
    FixedOffset::east_opt(sign * (h * 3600 + m * 60))
}

/// "UTC+5", "UTC-3:30".
fn offset_label(off: FixedOffset) -> String {
    let secs = off.local_minus_utc();
    let sign = if secs < 0 { '-' } else { '+' };
    let (h, m) = (secs.abs() / 3600, secs.abs() % 3600 / 60);
    if m == 0 {
        format!("UTC{sign}{h}")
    } else {
        format!("UTC{sign}{h}:{m:02}")
    }
}

fn title_case(s: &str) -> String {
    s.split(' ')
        .map(|w| {
            let mut c = w.chars();
            c.next().map_or(String::new(), |f| {
                f.to_uppercase().collect::<String>() + c.as_str()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The answer for `instant` shown in `dest`.
fn render(instant: DateTime<Utc>, dest: &Place) -> Answer {
    let (clock, day, abbr) = match dest.zone {
        Zone::Named(tz) => {
            let t = instant.with_timezone(&tz);
            (
                t.format("%H:%M").to_string(),
                t.format("%A, %B %-d").to_string(),
                t.format("%Z").to_string(),
            )
        }
        Zone::Fixed(off, name) => {
            let t = instant.with_timezone(&off);
            (
                t.format("%H:%M").to_string(),
                t.format("%A, %B %-d").to_string(),
                name.map_or_else(|| offset_label(off), str::to_uppercase),
            )
        }
    };
    let place = if dest.label.is_empty() {
        abbr
    } else {
        format!("{} ({abbr})", dest.label)
    };
    Answer {
        value: clock,
        detail: Some(format!("{day} · {place}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn winter() -> DateTime<Utc> {
        // 2026-12-17T22:00 in New York.
        "2026-12-18T03:00:00Z".parse().unwrap()
    }

    fn ask(query: &str) -> Option<Answer> {
        time_answer(query, winter(), Tz::America__New_York)
    }

    fn check(query: &str, value: &str, detail_start: &str) {
        let a = ask(query).unwrap_or_else(|| panic!("no answer for {query:?}"));
        assert_eq!(a.value, value, "{query:?}");
        let d = a.detail.unwrap();
        assert!(
            d.starts_with(detail_start),
            "{query:?}: {d:?} should start with {detail_start:?}"
        );
    }

    #[test]
    fn time_in_a_place() {
        check("time in paris", "04:00", "Friday, December 18");
        check("paris time", "04:00", "Friday, December 18");
        check("japan local time", "12:00", "Friday, December 18");
        check("time in utc", "03:00", "Friday, December 18");
        check("what time is it in tokyo", "12:00", "Friday, December 18");
    }

    #[test]
    fn conversions_between_zones() {
        check("3pm pst in london", "23:00", "Thursday, December 17");
        check("9am tokyo in new york", "19:00", "Thursday, December 17");
        check("15:30 utc to est", "10:30", "Friday, December 18");
        check("3 pm pst in london", "23:00", "Thursday, December 17");
    }

    #[test]
    fn a_clock_with_no_source_means_the_users_zone_today() {
        // Noon in New York on Dec 17 is 17:00Z, which is 04:00 on Friday Dec 18 in Sydney (+11).
        check("noon in sydney", "04:00", "Friday, December 18");
    }

    #[test]
    fn utc_and_gmt_offsets_use_the_written_sign() {
        check("time in gmt+5", "08:00", "Friday, December 18");
        check("time in utc-3", "00:00", "Friday, December 18");
        check("time in utc+5:30", "08:30", "Friday, December 18");
        check("time in utc +5", "08:00", "Friday, December 18");
        check("time in UTC+05:30", "08:30", "Friday, December 18");
        check("3pm utc+1 in london", "14:00", "Friday, December 18");
        assert!(ask("time in gmt+15").is_none());
    }

    #[test]
    fn multi_zone_countries_name_their_main_zone() {
        check("time in canada", "22:00", "Thursday, December 17");
        check("time in australia", "14:00", "Friday, December 18");
        check("time in russia", "06:00", "Friday, December 18");
        check("time in brazil", "00:00", "Friday, December 18");
    }

    #[test]
    fn detail_names_the_place_and_its_abbreviation() {
        assert_eq!(
            ask("3pm pst in london").unwrap().detail.as_deref(),
            Some("Thursday, December 17 · London (GMT)")
        );
        assert_eq!(
            ask("15:30 utc to est").unwrap().detail.as_deref(),
            Some("Friday, December 18 · EST")
        );
    }

    #[test]
    fn daylight_saving_applies() {
        let summer: DateTime<Utc> = "2026-07-01T12:00:00Z".parse().unwrap();
        let a = time_answer("time in london", summer, Tz::America__New_York).unwrap();
        assert_eq!(a.value, "13:00");
        assert!(a.detail.unwrap().ends_with("London (BST)"));
    }

    #[test]
    fn everything_else_is_none() {
        for q in [
            "firefox",
            "paris",
            "timer",
            "3",
            "",
            "time",
            "time in",
            "time in narnia",
            "3pm firefox",
            "25:00 in paris",
            "13pm in paris",
        ] {
            assert!(ask(q).is_none(), "{q:?}");
        }
    }
}
