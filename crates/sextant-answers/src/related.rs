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

/// The leading number of a result such as `8046.72 m` or `approx. 26400 ft`.
fn number(text: &str) -> Option<&str> {
    let text = text.strip_prefix("approx. ").unwrap_or(text);
    text.split(' ').next()
}

impl Calculator {
    /// Up to `max` other units for a conversion query whose answer is
    /// `answer`, each as fend prints it. Empty for anything but a conversion,
    /// and for kinds not in the table. Stops when `budget` runs out.
    pub fn related(&self, query: &str, answer: &str, max: usize, budget: Duration) -> Vec<String> {
        let Some(at) = connector(query) else {
            return Vec::new();
        };
        let left = query[..at].trim();
        let given = number(left);
        let deadline = Instant::now() + budget;
        let convert = |unit: &str| -> Option<String> {
            let left_time = deadline.checked_duration_since(Instant::now())?;
            match self.evaluate_within(&format!("{left} to {unit}"), left_time) {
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
            if value == answer || number(&value) == given {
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

    const BUDGET: Duration = Duration::from_millis(200);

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
        let answer = c.evaluate(query).unwrap().value;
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
    fn no_time_no_rows() {
        let c = Calculator::new();
        assert!(
            c.related("5 miles in km", "8.04672 km", 3, Duration::ZERO)
                .is_empty()
        );
    }
}
