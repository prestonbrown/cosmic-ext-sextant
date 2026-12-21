//! The same quantity in a few other units of its kind, for the preview pane:
//! `5 miles in km` also reads as meters, feet and yards.

use std::time::{Duration, Instant};

use crate::calc::{Calculator, Eval};

/// Units of one kind, most familiar first, as fend reads them.
const FAMILIES: &[&[&str]] = &[
    &["km", "m", "mi", "ft", "yd", "in", "cm", "nmi"],
    &["kg", "lb", "g", "oz", "stone", "tonnes"],
    &["celsius", "fahrenheit", "kelvin"],
    &["L", "gallons", "mL", "quarts", "cups"],
    &["km/h", "mph", "m/s", "knots"],
    &["GB", "MB", "kB", "GiB", "MiB", "TB"],
    &["hours", "minutes", "seconds", "days", "weeks"],
    &["m^2", "acres", "hectares", "ft^2", "km^2"],
    &["USD", "EUR", "GBP", "JPY", "CAD"],
];

/// Where a conversion's question ends: " in ", " to " or " as ".
pub fn connector(query: &str) -> Option<usize> {
    let lower = query.to_ascii_lowercase();
    [" in ", " to ", " as "]
        .iter()
        .filter_map(|c| lower.find(c))
        .min()
}

/// The number a quantity starts with: `8046.72` in `8046.72 m`, `5` in `5mi`,
/// `26400` in `approx. 26400 ft`.
fn number(text: &str) -> &str {
    let text = text.trim().strip_prefix("approx. ").unwrap_or(text.trim());
    let end = text
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | ',' | '-')))
        .unwrap_or(text.len());
    &text[..end]
}

impl Calculator {
    /// Up to `max` other units for a conversion query whose answer is
    /// `answer`, each as fend prints it. Empty for anything but a conversion,
    /// and for kinds not in the table. Stops when `budget` runs out.
    pub fn related(&self, query: &str, answer: &str, max: usize, budget: Duration) -> Vec<String> {
        let deadline = Instant::now() + budget;
        self.related_in(query, answer, max, || {
            deadline.checked_duration_since(Instant::now())
        })
    }

    /// [`Calculator::related`] with the time left given by `time_left`, asked
    /// before each evaluation; None stops.
    fn related_in(
        &self,
        query: &str,
        answer: &str,
        max: usize,
        mut time_left: impl FnMut() -> Option<Duration>,
    ) -> Vec<String> {
        let Some(at) = connector(query) else {
            return Vec::new();
        };
        let left = query[..at].trim();
        let given = number(left);
        let mut convert = |unit: &str| -> Option<String> {
            let budget = time_left()?;
            match self.evaluate_within(&format!("{left} to {unit}"), budget) {
                Eval::Answer(a) => Some(a.value),
                Eval::NotAnswer | Eval::OutOfTime => None,
            }
        };
        // The family is the first one whose lead unit the quantity converts to.
        let Some((family, lead)) = FAMILIES.iter().find_map(|f| convert(f[0]).map(|v| (*f, v)))
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (i, unit) in family.iter().enumerate() {
            if out.len() == max {
                break;
            }
            let Some(value) = (if i == 0 {
                Some(lead.clone())
            } else {
                convert(unit)
            }) else {
                continue;
            };
            // Leave out the answer itself and the quantity as typed.
            if value == answer || (!given.is_empty() && number(&value) == given) {
                continue;
            }
            out.push(value);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Generous, so a loaded machine cannot fail a correctness test.
    const BUDGET: Duration = Duration::from_secs(5);

    #[test]
    fn a_length_reads_in_other_lengths_but_not_the_answer_or_the_input() {
        let c = Calculator::new();
        let got = c.related("5 miles in km", "8.04672 km", 3, BUDGET);
        assert_eq!(got, ["8046.72 m", "26400 ft", "8800 yd"]);
    }

    #[test]
    fn a_temperature_gives_the_third_scale() {
        let mut c = Calculator::new();
        let query = "100 fahrenheit to celsius";
        let Eval::Answer(answer) = c.evaluate_within(query, BUDGET) else {
            panic!("{query:?} gave no answer");
        };
        let answer = answer.value;
        assert_eq!(answer, "37.7778 celsius");
        assert_eq!(c.related(query, &answer, 3, BUDGET), ["310.928 kelvin"]);
    }

    #[test]
    fn plain_math_and_unknown_kinds_have_none() {
        let c = Calculator::new();
        assert!(c.related("12*34", "408", 3, BUDGET).is_empty());
        assert!(
            c.related("5 volts in millivolts", "5000 mV", 3, BUDGET)
                .is_empty()
        );
    }

    #[test]
    fn a_quantity_typed_without_a_space_is_not_shown_back() {
        let c = Calculator::new();
        let got = c.related("5mi in km", "8.04672 km", 3, BUDGET);
        assert_eq!(got, ["8046.72 m", "26400 ft", "8800 yd"]);
    }

    #[test]
    fn a_currency_reads_in_the_other_currencies_with_rates() {
        let mut c = Calculator::new();
        // Per EUR: USD 1.10, GBP 0.85, JPY 160; no CAD rate.
        c.set_rates(crate::Rates::from_pairs(
            "2026-12-17",
            &[("USD", 1.10), ("GBP", 0.85), ("JPY", 160.0)],
        ));
        let query = "110 usd in eur";
        let Eval::Answer(answer) = c.evaluate_within(query, BUDGET) else {
            panic!("{query:?} gave no answer");
        };
        let answer = answer.value;
        assert_eq!(answer, "100 EUR");
        // 110 USD = 100 EUR = 85 GBP = 16000 JPY; the typed USD and the answer are left out.
        assert_eq!(
            c.related(query, &answer, 3, BUDGET),
            ["85 GBP", "16000 JPY"]
        );
    }

    #[test]
    fn running_out_of_time_partway_keeps_what_was_found() {
        let c = Calculator::new();
        // Time for the family's lead unit (km, the answer, left out) and one more.
        let mut evaluations = 0;
        let got = c.related_in("5 miles in km", "8.04672 km", 3, || {
            evaluations += 1;
            (evaluations <= 2).then_some(BUDGET)
        });
        assert_eq!(got, ["8046.72 m"]);
    }

    #[test]
    fn the_number_is_the_leading_digits() {
        assert_eq!(number("5mi"), "5");
        assert_eq!(number("approx. 26400 ft"), "26400");
        assert_eq!(number("1,000.5 kg"), "1,000.5");
        assert_eq!(number("km"), "");
    }

    #[test]
    fn no_time_no_rows() {
        let c = Calculator::new();
        assert!(
            c.related("5 miles in km", "8.04672 km", 3, Duration::ZERO)
                .is_empty()
        );
    }
}
