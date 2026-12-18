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

## Review fixes (answers-fixes)
- Finding 2 (UI-thread budget): `EVAL_BUDGET` is 2 ms; a result text over 200 characters returns None. `Calculator::evaluate_within(&self, query, budget) -> Eval` (`Eval::{Answer, NotAnswer, OutOfTime}`, exported) reports OutOfTime only when fend was interrupted at the deadline; `evaluate` is a thin wrapper with the 2 ms budget (`Calculator` is `Clone`, for a worker thread). The tiny-result retry shares the same deadline. Per-query state (rates handler, rates-used flag) lives on the cloned context, so concurrent `&self` calls and clones do not share it. Tests: `runaway_inputs_run_out_of_time_on_a_short_budget` (10^10^10, 9^9^9, 100000! at 2 ms are OutOfTime) and `runaway_results_are_not_answers_given_time` (1000!, 2^2^2^2^2 at 5 s are NotAnswer; 10^10^10 and 9^9^9 never finish even in 5 s).
- Finding 3 (gmt+N sign): `Etc/*` zones are excluded from place names; `utc|gmt [+-]H[:MM]` (spaces allowed) parses into a fixed offset with the sign people mean (max 14 h). Test: `utc_and_gmt_offsets_use_the_written_sign`.
- Finding 4 (multi-zone countries): `COUNTRY_ZONE` override table keyed by ISO code replaces the first-zone-in-zone1970.tab rule for 22 countries (zones are `Tz` constants, so a bad name fails to compile). "dr congo" alias added. Test: `multi_zone_countries_name_their_main_zone`.
- Finding 8 (tiny results): approximate results with magnitude < 1e-6 or >= 1e15 print as `{:.5e}`; exact results are untouched. fend itself prints "approx. 0" for these, so an approximate result that rounds to 0 is re-evaluated once as `(<query>) to 6 sf` (sharing the deadline) to get the digits. Test: `tiny_and_huge_approximations_use_scientific_notation`.
- Finding 9 (fresh context): `Calculator` keeps a template context (rates handler only); each query evaluates on a clone. Test: `variables_do_not_persist_between_queries`.

Mutation checks for these fixes (each restored): flipping the `+` sign in `parse_utc_offset` turned `utc_and_gmt_offsets_use_the_written_sign` red; `EVAL_BUDGET` back to 20 ms turned `runaway_inputs_give_up_fast` red.

Test approach: every correctness test calls `evaluate_within(q, 5 s)` so machine load cannot fail it; only the OutOfTime test uses 2 ms. Mutation check: mapping OutOfTime to NotAnswer turned the 2 ms runaway test red (restored).
