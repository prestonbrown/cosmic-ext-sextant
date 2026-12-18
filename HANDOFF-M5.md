# M5 handoff: contacts and calendar from Evolution Data Server

Branch `m5-accounts`. Contacts and calendar search through EDS, plus the Gmail,
Drive and Calendar browser-handoff rows. Not wired into `app.rs` / `engine.rs`.

## API for app.rs / engine.rs

```rust
use crate::accounts::Accounts;

let accounts = Accounts::start();       // spawns the "eds" thread; returns at once
let poke = accounts.handle();           // clone, to keep after the providers move
providers.push(Box::new(accounts.contacts)); // ProviderId::Contacts, Kind::Contact
providers.push(Box::new(accounts.calendar)); // ProviderId::Calendar, Kind::Event
poke.poke();                            // when the launcher opens
```

Wiring notes:

- `query` returns nothing for a query under 2 characters, and nothing while the
  first snapshot is loading.
- Scores sit in the same range as app matches (fuzzy score x2, +1000 for a name
  prefix; calendar adds up to 99 for nearness in time). Both kinds fall in
  `engine::rank`'s default tier 1 beside apps. I suggest giving `Kind::Contact`
  and `Kind::Event` their own tier after apps and before files, so a person never
  pushes an app down.
- `Engine::activate` records frecency by `item.key`; keys are `contact:<uid>` and
  `event:<uid>:<local start>`, stable across refreshes.
- `kind:` words to add in engine.rs if wanted:
  `"contact" | "contacts" | "people" => &[ProviderId::Contacts]`,
  `"calendar" | "event" | "events" => &[ProviderId::Calendar]`.
- Dead-code warnings for `accounts` and the new `ProviderId`/`Kind` variants go
  away once wired.

### Alternate outcomes (for an action menu)

- Contacts: `Contacts::alternates(&self, &Item) -> Vec<Alternate { label, outcome }>`:
  for each email `Copy <email>` and `Write to <email>`
  (`Outcome::Spawn(["xdg-open", "mailto:<email>"])`), for each phone `Copy <phone>`,
  and last `Copy <name>`. Enter itself copies the primary email, else the first
  phone, else the name. Call `alternates` before moving the provider into the
  engine, or keep a second route to it; the engine owns it afterward.
- Calendar: `Calendar::copy_outcome(&self, &Item) -> Outcome::Copy("summary, when, location")`.
  `activate` spawns a calendar app if one is on `PATH` (`gnome-calendar`,
  `io.elementary.calendar`, `merkuro-calendar`, `korganizer`, `evolution -c calendar`,
  in that order), else copies. No calendar app is installed on this machine (only
  `org.gnome.Evolution-alarm-notify`), so Enter copies here. No app can be told
  to open one event, so the app just opens.

## What works

- `src/accounts/kit/` (no UI dependencies; `examples/eds-check.rs` compiles it as is):
  - `vcard.rs`: folded lines, escapes, groups, quoted parameters, several
    EMAIL/TEL with the PREF one first, UTF-8, FN missing -> N -> nickname -> org -> email.
  - `ical.rs`: VEVENT with TZID (Olson names and Evolution's
    `/freeassociation.sourceforge.net/.../Area/City` form), UTC `Z`, floating
    (read in the local zone), `VALUE=DATE` all-day, DTEND/DURATION, folded and
    escaped text, VALARM/VTIMEZONE ignored, bare or VCALENDAR-wrapped.
  - `recur.rs`: my own expander (the `rrule` crate is not in Cargo.lock and the
    machine builds slowly; the subset below is what calendars emit). FREQ
    DAILY/WEEKLY/MONTHLY/YEARLY, INTERVAL, COUNT, UNTIL (date, UTC, local), BYDAY
    with ordinals (`1TH`, `-1FR`), BYMONTHDAY (negative too), BYMONTH, EXDATE,
    RECURRENCE-ID overrides replacing the occurrence they name, wall-clock times
    kept across DST. Not supported: BYSETPOS, BYYEARDAY, BYWEEKNO, BYHOUR and
    sub-daily frequencies; such an event shows only its first occurrence.
  - `eds.rs`: zbus blocking client. Lists sources through `Sources5`
    `GetManagedObjects`, keeps those whose key file has `[Address Book]` or
    `[Calendar]`, `Enabled` not false, backend not `ldap` or `weather`. Opens each
    with `OpenAddressBook` / `OpenCalendar`, calls `Open`, reads with
    `GetContactList("(contains \"x-evolution-any-field\" \"\")")` and
    `GetObjectList("(occur-in-time-range? ...)")` over now-30 days .. now+365 days,
    then `Close`. Calendar objects come back as bare VEVENT strings, a master and
    its detached instances as separate entries; expansion groups them by UID.
- Refresh policy (my call): a timer, not the view signals. The thread reads at
  start, every 10 minutes, and on `poke()` when the last attempt is over 2 minutes
  old (a failed attempt counts, so a missing EDS is retried at most every 2
  minutes while the launcher is used). Never on the UI thread; providers copy the
  snapshot with `try_lock` and a version counter. EDS is bus-activatable, so the
  first read starts it.
- Providers: `contacts.rs` (name and nickname with the prefix bonus; email, org,
  phone by fuzzy score; typed digits match across a number's punctuation from 3
  digits; 8 rows), `calendar.rs` (summary with prefix bonus, location, first 200
  characters of the description; 10 rows; the nearness bonus puts the soonest
  upcoming first, then the most recent past, among equal matches; times in
  `answers::local_zone()`).
- Subtitle formats (tests, hand-computed in America/New_York):
  `Tue Dec 22, 3:00 – 4:00 PM · Room 4`, `Tue Dec 22, 11:30 AM – 1:00 PM`,
  `Tue Dec 22, 10:00 PM – Wed Dec 23, 1:00 AM`, `Thu Dec 24 – Sat Dec 26, All day`,
  with the year after the date when it is not the current year.
- `web.rs`: `gmail <q>`, `drive <q>`, `cal <q>` shortcuts to the web searches.

## Verification

```
cd /home/pbrown/Code/cosmic-ext-sextant-m5
cargo test --release            # 169 passed, 1 ignored (50 new in accounts, 1 in web)
TMPDIR=<scratch dir> tools/eds-check.sh
```

`tools/eds-check.sh` starts a private session bus with HOME and the XDG
directories in a fresh `mktemp -d`, its own source registry and factories, and a
local book and calendar created from `.source` files. It loads
`tools/eds-fixtures/*.vcf` and calendar fixtures generated relative to today by
`make-events.py` (a timed TZID event, a UTC event with escaped text, a two-day
all-day event, a past event, an event beyond the window, a Monday/Wednesday series
with an EXDATE and one moved instance), runs `examples/eds-check.rs`, and diffs
the listing against what `make-events.py` computes with `zoneinfo`. Last run:

```
ok    contacts: 4 match the fixtures
ok    events: 116 occurrences match the fixtures
eds-check: all passed
```

Mutation checks (each turned a test red, then reverted): preferred-email
reordering disabled (`several_emails_and_phones_keep_order_with_the_preferred_first`
failed); weekly interval ignored (`weekly_byday_repeats_on_those_weekdays_every_interval`
failed).

The real session's EDS was never queried for contents.

## What is left

- Wire into `app.rs` / `engine.rs` as above (a tier, `kind:` words, poke on show).
- An actions menu for the alternates, if wanted.
- Settings UI (out of scope here).
- The fixture check has a rare flake window: an occurrence starting within a
  minute of exactly now-30 days or now+365 days could differ between the script's
  clock and the client's.

## Risks

- Google contacts and calendars appear only after the user adds the account in
  `gnome-online-accounts-gtk` and EDS syncs; until then the providers are empty.
- `GetObjectList` for a large calendar runs once per refresh over the window;
  recurring events are expanded in memory (a daily event is about 400 entries).
  Not measured on a real account.
- An unknown TZID (Windows zone names, for example) falls back to the local zone.
- Birthday and anniversary calendars (EDS's `contacts` backend) are included like
  any other calendar.
- The EDS interfaces are not shipped as XML here; signatures were taken by
  introspecting a private instance (EDS 3.50): `OpenCalendar(s) -> (s path, s name)`,
  `GetObjectList(s) -> as`, `CreateObjects(as, u) -> as`, `ModifyObjects(as, s, u)`.
