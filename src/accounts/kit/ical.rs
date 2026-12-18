//! iCalendar (RFC 5545) parsing of VEVENTs.
//!
//! An event keeps its start as a wall-clock time in its own zone, because
//! recurrences repeat at the same wall-clock time across DST changes.

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;

use super::vcard::{split_line, unescape, unfold};

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub uid: String,
    pub summary: String,
    pub location: String,
    pub description: String,
    pub all_day: bool,
    /// Wall-clock start in `tz`; midnight for an all-day event.
    pub start: NaiveDateTime,
    pub tz: Tz,
    /// An all-day event's duration is whole days.
    pub duration: Duration,
    pub rrule: Option<String>,
    pub exdates: Vec<NaiveDateTime>,
    /// Set on a detached instance: the start it replaces, in the master's zone.
    pub recurrence_id: Option<NaiveDateTime>,
}

impl Event {
    pub fn start_utc(&self) -> DateTime<Utc> {
        to_utc(self.tz, self.start)
    }

    pub fn end_utc(&self) -> DateTime<Utc> {
        to_utc(self.tz, self.start + self.duration)
    }
}

/// A wall-clock time as an instant. A time skipped by a DST jump moves
/// forward by the jump; an ambiguous one takes the earlier reading.
pub fn to_utc(tz: Tz, local: NaiveDateTime) -> DateTime<Utc> {
    match tz.from_local_datetime(&local) {
        chrono::LocalResult::Single(t) => t.with_timezone(&Utc),
        chrono::LocalResult::Ambiguous(a, _) => a.with_timezone(&Utc),
        chrono::LocalResult::None => tz
            .from_local_datetime(&(local + Duration::hours(1)))
            .earliest()
            .map(|t| t.with_timezone(&Utc))
            .unwrap_or_else(|| Utc.from_utc_datetime(&local)),
    }
}

/// A zone from a TZID. Evolution writes either an Olson name or a
/// `/freeassociation.sourceforge.net/…/Area/City` path; anything else is None.
pub fn zone_from_tzid(tzid: &str) -> Option<Tz> {
    let tzid = tzid.trim().trim_matches('"');
    if let Ok(tz) = tzid.parse::<Tz>() {
        return Some(tz);
    }
    let parts: Vec<&str> = tzid.split('/').filter(|p| !p.is_empty()).collect();
    for take in [3, 2, 1] {
        if parts.len() >= take {
            let name = parts[parts.len() - take..].join("/");
            if let Ok(tz) = name.parse::<Tz>() {
                return Some(tz);
            }
        }
    }
    None
}

/// A parsed DATE or DATE-TIME: the wall-clock time, its zone and whether it is
/// a date.
struct When {
    local: NaiveDateTime,
    tz: Tz,
    date_only: bool,
}

fn parse_when(value: &str, params: &[(String, String)], floating: Tz) -> Option<When> {
    let value = value.trim();
    let date_only = params
        .iter()
        .any(|(k, v)| k == "VALUE" && v.eq_ignore_ascii_case("DATE"))
        || (value.len() == 8 && !value.contains('T'));
    if date_only {
        let d = NaiveDate::parse_from_str(value.get(..8)?, "%Y%m%d").ok()?;
        return Some(When {
            local: d.and_time(NaiveTime::MIN),
            tz: floating,
            date_only: true,
        });
    }
    let (body, utc) = match value.strip_suffix(['Z', 'z']) {
        Some(b) => (b, true),
        None => (value, false),
    };
    let local = NaiveDateTime::parse_from_str(body, "%Y%m%dT%H%M%S").ok()?;
    let tz = if utc {
        Tz::UTC
    } else {
        params
            .iter()
            .find(|(k, _)| k == "TZID")
            .and_then(|(_, v)| zone_from_tzid(v))
            .unwrap_or(floating)
    };
    Some(When {
        local,
        tz,
        date_only: false,
    })
}

/// `P1DT2H30M`, `PT45M`, `P2W`; a leading `-` negates.
pub fn parse_duration(text: &str) -> Option<Duration> {
    let text = text.trim();
    let (neg, text) = match text.strip_prefix('-') {
        Some(t) => (true, t),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let text = text.strip_prefix('P')?;
    let mut total = Duration::zero();
    let mut num = String::new();
    let mut in_time = false;
    for c in text.chars() {
        match c {
            'T' => in_time = true,
            '0'..='9' => num.push(c),
            unit => {
                let n: i64 = num.parse().ok()?;
                num.clear();
                total += match (unit, in_time) {
                    ('W', _) => Duration::weeks(n),
                    ('D', _) => Duration::days(n),
                    ('H', true) => Duration::hours(n),
                    ('M', true) => Duration::minutes(n),
                    ('S', true) => Duration::seconds(n),
                    _ => return None,
                };
            }
        }
    }
    if !num.is_empty() {
        return None;
    }
    Some(if neg { -total } else { total })
}

#[derive(Default)]
struct Raw {
    uid: String,
    summary: String,
    location: String,
    description: String,
    dtstart: Option<(String, Vec<(String, String)>)>,
    dtend: Option<(String, Vec<(String, String)>)>,
    duration: Option<String>,
    rrule: Option<String>,
    exdates: Vec<(String, Vec<(String, String)>)>,
    recurrence_id: Option<(String, Vec<(String, String)>)>,
}

/// Every VEVENT in `text`, which may be a whole VCALENDAR with several events
/// (a master and its detached instances). `floating` is the zone for times
/// written without one.
pub fn parse_events(text: &str, floating: Tz) -> Vec<Event> {
    let mut events = Vec::new();
    // A bare VEVENT and one wrapped in a VCALENDAR both parse.
    let mut stack: Vec<String> = Vec::new();
    let mut cur: Option<Raw> = None;
    for line in unfold(text) {
        let Some((name, params, value)) = split_line(&line) else {
            continue;
        };
        match name.as_str() {
            "BEGIN" => {
                let component = value.trim().to_uppercase();
                if component == "VEVENT" && cur.is_none() {
                    cur = Some(Raw::default());
                }
                stack.push(component);
            }
            "END" => {
                let done = stack.pop();
                if done.as_deref() == Some("VEVENT")
                    && stack.last().map(String::as_str) != Some("VEVENT")
                {
                    if let Some(e) = cur.take().and_then(|r| build(r, floating)) {
                        events.push(e);
                    }
                }
            }
            // Only properties of the VEVENT itself, not of a nested VALARM.
            _ if stack.last().map(String::as_str) != Some("VEVENT") => {}
            _ => {
                let Some(r) = cur.as_mut() else { continue };
                match name.as_str() {
                    "UID" => r.uid = unescape(value),
                    "SUMMARY" => r.summary = unescape(value),
                    "LOCATION" => r.location = unescape(value),
                    "DESCRIPTION" => r.description = unescape(value),
                    "DTSTART" => r.dtstart = Some((value.to_string(), params)),
                    "DTEND" | "DUE" => r.dtend = Some((value.to_string(), params)),
                    "DURATION" => r.duration = Some(value.to_string()),
                    "RRULE" => r.rrule = Some(value.to_string()),
                    "EXDATE" => {
                        for v in value.split(',') {
                            r.exdates.push((v.to_string(), params.clone()));
                        }
                    }
                    "RECURRENCE-ID" => r.recurrence_id = Some((value.to_string(), params)),
                    _ => {}
                }
            }
        }
    }
    events
}

fn build(r: Raw, floating: Tz) -> Option<Event> {
    let (sv, sp) = r.dtstart.as_ref()?;
    let start = parse_when(sv, sp, floating)?;
    let duration = if let Some((ev, ep)) = &r.dtend {
        let end = parse_when(ev, ep, floating)?;
        if start.date_only {
            end.local - start.local
        } else {
            to_utc(end.tz, end.local) - to_utc(start.tz, start.local)
        }
    } else if let Some(d) = r.duration.as_deref().and_then(parse_duration) {
        d
    } else if start.date_only {
        Duration::days(1)
    } else {
        Duration::zero()
    };
    // A start-to-end span cannot run backwards.
    let duration = duration.max(Duration::zero());
    // Exceptions and replaced instances compare in the event's own zone.
    let in_zone = |(v, p): &(String, Vec<(String, String)>)| {
        let w = parse_when(v, p, floating)?;
        Some(if w.date_only || w.tz == start.tz {
            w.local
        } else {
            to_utc(w.tz, w.local).with_timezone(&start.tz).naive_local()
        })
    };
    Some(Event {
        uid: r.uid,
        summary: r.summary,
        location: r.location,
        description: r.description,
        all_day: start.date_only,
        start: start.local,
        tz: start.tz,
        duration,
        rrule: r.rrule,
        exdates: r.exdates.iter().filter_map(in_zone).collect(),
        recurrence_id: r.recurrence_id.as_ref().and_then(in_zone),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrap(body: &str) -> String {
        format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\n{body}END:VEVENT\r\nEND:VCALENDAR\r\n"
        )
    }

    fn one(body: &str) -> Event {
        let mut v = parse_events(&wrap(body), chrono_tz::America::New_York);
        assert_eq!(v.len(), 1);
        v.remove(0)
    }

    fn dt(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()
    }

    #[test]
    fn a_tzid_start_keeps_its_zone_and_converts_to_the_right_instant() {
        let e = one(
            "UID:a\r\nSUMMARY:Standup\r\nDTSTART;TZID=America/Los_Angeles:20261222T090000\r\nDTEND;TZID=America/Los_Angeles:20261222T093000\r\n",
        );
        assert_eq!(e.tz, chrono_tz::America::Los_Angeles);
        assert_eq!(e.start, dt("2026-12-22 09:00"));
        assert_eq!(e.duration, Duration::minutes(30));
        // 09:00 PST is 17:00 UTC.
        assert_eq!(e.start_utc().to_rfc3339(), "2026-12-22T17:00:00+00:00");
    }

    #[test]
    fn a_utc_start_is_in_utc() {
        let e = one("UID:a\r\nDTSTART:20261222T200000Z\r\nDTEND:20261222T210000Z\r\n");
        assert_eq!(e.tz, Tz::UTC);
        assert_eq!(e.end_utc().to_rfc3339(), "2026-12-22T21:00:00+00:00");
    }

    #[test]
    fn a_floating_start_uses_the_given_zone() {
        let e = one("UID:a\r\nDTSTART:20261222T150000\r\n");
        assert_eq!(e.tz, chrono_tz::America::New_York);
        assert_eq!(e.start_utc().to_rfc3339(), "2026-12-22T20:00:00+00:00");
        assert_eq!(e.duration, Duration::zero());
    }

    #[test]
    fn an_evolution_style_tzid_path_resolves() {
        let e = one(
            "UID:a\r\nDTSTART;TZID=/freeassociation.sourceforge.net/Tzfile/Europe/Berlin:20261222T100000\r\n",
        );
        assert_eq!(e.tz, chrono_tz::Europe::Berlin);
    }

    #[test]
    fn a_date_value_is_an_all_day_event_with_an_exclusive_end() {
        let e = one("UID:a\r\nDTSTART;VALUE=DATE:20261224\r\nDTEND;VALUE=DATE:20261227\r\n");
        assert!(e.all_day);
        assert_eq!(e.start, dt("2026-12-24 00:00"));
        assert_eq!(e.duration, Duration::days(3));
        let e = one("UID:a\r\nDTSTART;VALUE=DATE:20261224\r\n");
        assert_eq!(e.duration, Duration::days(1));
    }

    #[test]
    fn duration_replaces_dtend() {
        let e = one("UID:a\r\nDTSTART:20261222T200000Z\r\nDURATION:PT1H30M\r\n");
        assert_eq!(e.duration, Duration::minutes(90));
        assert_eq!(parse_duration("P1DT2H"), Some(Duration::hours(26)));
        assert_eq!(parse_duration("P2W"), Some(Duration::weeks(2)));
        assert_eq!(parse_duration("-PT15M"), Some(Duration::minutes(-15)));
        assert_eq!(parse_duration("PT"), Some(Duration::zero()));
        assert_eq!(parse_duration("garbage"), None);
        assert_eq!(parse_duration("P5"), None);
    }

    #[test]
    fn folded_and_escaped_text_is_unfolded_and_unescaped() {
        let e = one(
            "UID:a\r\nSUMMARY:Lunch\\, with\\; Ann and a very long\r\n  title\r\nLOCATION:Room 4\\nFloor 2\r\nDESCRIPTION:Bring\\\\bag\r\nDTSTART:20261222T200000Z\r\n",
        );
        assert_eq!(e.summary, "Lunch, with; Ann and a very long title");
        assert_eq!(e.location, "Room 4\nFloor 2");
        assert_eq!(e.description, "Bring\\bag");
    }

    #[test]
    fn alarms_and_timezone_blocks_do_not_leak_into_the_event() {
        let text = "BEGIN:VCALENDAR\r\nBEGIN:VTIMEZONE\r\nTZID:X\r\nBEGIN:STANDARD\r\nDTSTART:19701101T020000\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:a\r\nSUMMARY:Real\r\nDTSTART:20261222T200000Z\r\nBEGIN:VALARM\r\nSUMMARY:Alarm text\r\nDESCRIPTION:ring\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let v = parse_events(text, Tz::UTC);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].summary, "Real");
        assert_eq!(v[0].description, "");
    }

    #[test]
    fn exdates_and_recurrence_ids_convert_into_the_masters_zone() {
        let e = one(
            "UID:a\r\nDTSTART;TZID=America/New_York:20261222T090000\r\nRRULE:FREQ=DAILY\r\nEXDATE:20261223T140000Z,20261224T140000Z\r\nEXDATE;TZID=America/New_York:20261225T090000\r\n",
        );
        assert_eq!(
            e.exdates,
            [
                dt("2026-12-23 09:00"),
                dt("2026-12-24 09:00"),
                dt("2026-12-25 09:00")
            ]
        );
        assert_eq!(e.rrule.as_deref(), Some("FREQ=DAILY"));
    }

    #[test]
    fn a_bare_vevent_without_a_calendar_wrapper_parses() {
        let v = parse_events(
            "BEGIN:VEVENT\r\nUID:a\r\nSUMMARY:Bare\r\nDTSTART:20261222T200000Z\r\nEND:VEVENT\r\n",
            Tz::UTC,
        );
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].summary, "Bare");
    }

    #[test]
    fn an_event_without_a_start_is_skipped_and_several_events_parse() {
        let text = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:bad\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:one\r\nDTSTART:20261222T200000Z\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:one\r\nRECURRENCE-ID:20261223T200000Z\r\nDTSTART:20261223T220000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let v = parse_events(text, Tz::UTC);
        assert_eq!(v.len(), 2);
        assert_eq!(v[1].recurrence_id, Some(dt("2026-12-23 20:00")));
    }
}
