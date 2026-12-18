#!/usr/bin/env python3
"""Writes calendar fixtures dated relative to today and what the launcher's
event listing must show for them.

  make-events.py OUT_DIR EXPECTED_FILE

The expected lines are computed here with zoneinfo, independently of the Rust
parser and recurrence expander, and use the `eds-check list` format with
TZ=America/New_York.
"""
import sys
from datetime import date, datetime, timedelta, timezone
from zoneinfo import ZoneInfo

NY = ZoneInfo("America/New_York")
UTC = timezone.utc
out_dir, expected_path = sys.argv[1], sys.argv[2]
now = datetime.now(UTC)
window_from = now - timedelta(days=30)
window_to = now + timedelta(days=365)
today = now.astimezone(NY).date()
expected = []


def ics(name, *components):
    body = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//eds-check//EN\r\n"
    body += "".join(components) + "END:VCALENDAR\r\n"
    with open(f"{out_dir}/{name}.ics", "w", newline="") as f:
        f.write(body)


def vevent(uid, *props):
    return "BEGIN:VEVENT\r\n" + f"UID:{uid}\r\nDTSTAMP:20260101T000000Z\r\n" + "".join(p + "\r\n" for p in props) + "END:VEVENT\r\n"


def ny(d, hh, mm):
    return datetime(d.year, d.month, d.day, hh, mm, tzinfo=NY)


def local(dt):
    return dt.astimezone(NY).strftime("%Y-%m-%d %H:%M")


def stamp(d, hh, mm):
    return f"{d:%Y%m%d}T{hh:02d}{mm:02d}00"


# A timed event in a named zone.
d = today + timedelta(days=1)
ics("dentist", vevent("fx-dentist", "SUMMARY:Dentist appointment", "LOCATION:Elm Street Clinic",
    f"DTSTART;TZID=America/New_York:{stamp(d, 15, 0)}", f"DTEND;TZID=America/New_York:{stamp(d, 16, 0)}"))
expected.append(f"event {local(ny(d, 15, 0))} | Dentist appointment | Elm Street Clinic | timed")

# A UTC event with escaped text.
d = today + timedelta(days=3)
start = datetime(d.year, d.month, d.day, 17, 0, tzinfo=UTC)
ics("lunch", vevent("fx-lunch", r"SUMMARY:Team lunch\, with Ann\; Bob", r"LOCATION:Cafe Uno\, 2nd floor",
    f"DTSTART:{start:%Y%m%dT%H%M%S}Z", f"DTEND:{start + timedelta(minutes=90):%Y%m%dT%H%M%S}Z"))
expected.append(f"event {local(start)} | Team lunch, with Ann; Bob | Cafe Uno, 2nd floor | timed")

# A two-day all-day event.
d = today + timedelta(days=10)
ics("holiday", vevent("fx-holiday", "SUMMARY:Company holiday",
    f"DTSTART;VALUE=DATE:{d:%Y%m%d}", f"DTEND;VALUE=DATE:{d + timedelta(days=2):%Y%m%d}"))
expected.append(f"event {d:%Y-%m-%d} | Company holiday |  | allday")

# A past event inside the window, and one beyond it.
d = today - timedelta(days=10)
ics("old", vevent("fx-old", "SUMMARY:Old design review", f"DTSTART;TZID=America/New_York:{stamp(d, 11, 0)}",
    "DURATION:PT1H"))
expected.append(f"event {local(ny(d, 11, 0))} | Old design review |  | timed")
d = today + timedelta(days=400)
ics("far", vevent("fx-far", "SUMMARY:Far future retreat", f"DTSTART;TZID=America/New_York:{stamp(d, 9, 0)}",
    "DURATION:PT1H"))

# Mondays and Wednesdays at 09:30 New York time since 60 days ago, minus one
# skipped Monday, with one Wednesday moved to the afternoon.
first = today - timedelta(days=60)
first -= timedelta(days=first.weekday())  # that week's Monday
skipped = next(first + timedelta(days=i) for i in range(60, 120) if (first + timedelta(days=i)).weekday() == 0 and first + timedelta(days=i) > today)
moved_from = next(skipped + timedelta(days=i) for i in range(1, 14) if (skipped + timedelta(days=i)).weekday() == 2)
moved_to = ny(moved_from, 16, 0)
ics("standup", vevent("fx-standup", "SUMMARY:Weekly standup", "LOCATION:Room 4",
    f"DTSTART;TZID=America/New_York:{stamp(first, 9, 30)}", "DURATION:PT15M",
    "RRULE:FREQ=WEEKLY;BYDAY=MO,WE", f"EXDATE;TZID=America/New_York:{stamp(skipped, 9, 30)}"))
ics("zz-standup-moved", vevent("fx-standup", "SUMMARY:Weekly standup (moved)", "LOCATION:Room 4",
    f"RECURRENCE-ID;TZID=America/New_York:{stamp(moved_from, 9, 30)}",
    f"DTSTART;TZID=America/New_York:{stamp(moved_from, 16, 0)}", "DURATION:PT15M"))
day = first
while day <= today + timedelta(days=366):
    if day.weekday() in (0, 2) and day != skipped:
        s = ny(day, 9, 30)
        e = s + timedelta(minutes=15)
        if e > window_from and s < window_to:
            if day == moved_from:
                expected.append(f"event {local(moved_to)} | Weekly standup (moved) | Room 4 | timed")
            else:
                expected.append(f"event {local(s)} | Weekly standup | Room 4 | timed")
    day += timedelta(days=1)

with open(expected_path, "w") as f:
    f.write("".join(l + "\n" for l in sorted(expected)))
