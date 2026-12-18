# sextant-answers handoff

## API
Exactly as briefed, re-exported from the crate root:
- `Answer { value: String, detail: Option<String> }`
- `Rates::from_ecb_xml(&str) -> Option<Rates>`, `Rates::date()`, `Rates::from_pairs(date, &[(code, per_eur)])`
- `Calculator::new()`, `set_rates(Rates)`, `evaluate(&mut self, &str) -> Option<Answer>`
- `time_answer(query, now: DateTime<Utc>, local: Tz) -> Option<Answer>`

Files: `src/calc.rs` (fend-core), `src/time.rs`, `data/zone1970.tab` and `data/iso3166.tab` (tzdata, public domain, include_str!).
Deps: fend-core 1 (no default features), chrono 0.4 (std), chrono-tz 0.10.

## Tests
`cargo test -p sextant-answers`:
`test result: ok. 14 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out`
All expected values hand-written from the brief's arithmetic.

Mutation checks (each restored afterward):
1. `SIGNIFICANT_DIGITS` 6 -> 7: three calc tests went red (98.8 F, 100 usd, bare amounts).
2. am/pm hour offset flipped in `parse_clock`: `conversions_between_zones` went red.

## Decisions
- Calculator rejects a query with no ASCII digit (so "pi", "e", "c" give None) and anything fend errors on or times out on (20 ms interrupt).
- Result equal (case-insensitive) to the input returns None ("42", "25 lbs").
- Rounding: only fend results prefixed "approx." are rounded, to 6 significant digits without touching the integer part; exact results are untouched. Prefix dropped.
- Currency: `$ € £ ¥` prefixes become "N CODE"; words yen, krone/kroner/kronen (DKK), rupee(s) (INR) map to ISO codes. "krone" is taken as DKK. A bare "<number> <CODE>" where CODE is in the rates converts to USD, or to EUR when it is USD. Without rates set, no bare conversion happens. "pound(s)" is left to fend (a mass unit).
- Detail "Rates from <date>" appears only when fend actually asked for a rate during that evaluation.
- Currency target text is fend's own ("euros" stays "euros").
- Time: fixed-offset abbreviations (pst, est, bst, ist, ...) are literal offsets, so "est" stays -5:00 in summer; pt/mt/ct/et follow daylight saving through America/Los_Angeles, Denver, Chicago, New_York. ist = +5:30 (India). Detail for an abbreviation is just "Weekday, Month D · EST"; for places "... · London (GMT)".
- Country -> first zone listed for it in zone1970.tab; ISO country names (lowercase) and the city part of every IANA zone are place names. 2-letter country codes are not place names (too ambiguous). Small alias table: uk, britain, england, usa, america, south korea, nz.
- Clock needs am/pm, a colon, "noon" or "midnight"; a bare number is not a clock. No source zone means the user's zone; no destination means the user's zone.
- "noon in sydney": the brief says "04:00, Saturday, December 19", but 12:00 New York on Dec 17 is 17:00Z, which is 04:00 on Friday, December 18 in Sydney (+11). The test pins Friday, December 18 (the arithmetic, not the brief's weekday).
- Time rejection: no "time"/"noon"/"midnight" word and no digit means return before any table lookup; tables load once in a LazyLock.

## Known gaps
- No timing benchmark run for either module; fend ~100 µs was taken from the brief.
- DST gap times (e.g. 2:30am on a spring-forward day) return None; ambiguous times take the earlier instant.
- Place lookup is exact match only: no fuzzy or partial names ("san fran"), no US state or region names, no "Europe/Paris" style input.
- Duplicate city names across regions resolve to whichever zone chrono-tz lists first.
- Clock time with a day word ("tomorrow 3pm in paris") is unsupported.
- Currency words beyond yen/krone/rupee need ISO codes or symbols; "kr" is not recognized; "krone" always means DKK.
- Rates with only the ECB set: no rate for currencies the ECB does not publish.
