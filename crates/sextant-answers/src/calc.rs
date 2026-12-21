//! Math, unit conversion and currency, on top of fend-core.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::Answer;

/// Longest a single evaluation may run. Evaluation happens on the UI thread per keystroke.
const EVAL_BUDGET: Duration = Duration::from_millis(2);
/// Longest result text kept; anything longer is not a quick answer.
const MAX_RESULT_LEN: usize = 200;
/// Significant digits kept when fend reports an approximate result.
const SIGNIFICANT_DIGITS: i32 = 6;

/// EUR-based exchange rates (units of a currency per 1 EUR) and their date.
#[derive(Debug, Clone)]
pub struct Rates {
    date: String,
    per_eur: Arc<HashMap<String, f64>>,
}

impl Rates {
    /// Parses the ECB daily feed. `<Cube time='2026-12-17'>` wraps
    /// `<Cube currency='USD' rate='1.0432'/>` entries; EUR itself is 1.
    pub fn from_ecb_xml(xml: &str) -> Option<Rates> {
        let date = attr_after(xml, "time=")?;
        let mut per_eur = HashMap::new();
        let mut rest = xml;
        while let Some(i) = rest.find("currency=") {
            rest = &rest[i..];
            let code = attr_after(rest, "currency=")?;
            let rate: f64 = attr_after(rest, "rate=")?.parse().ok()?;
            if rate > 0.0 && rate.is_finite() {
                per_eur.insert(code.to_ascii_uppercase(), rate);
            }
            rest = &rest["currency=".len()..];
        }
        if per_eur.is_empty() {
            return None;
        }
        per_eur.insert("EUR".into(), 1.0);
        Some(Rates {
            date: date.to_string(),
            per_eur: Arc::new(per_eur),
        })
    }

    /// The date the rates are for, e.g. "2026-12-17".
    pub fn date(&self) -> &str {
        &self.date
    }

    /// For tests and a cached copy: (ISO code, units per 1 EUR).
    pub fn from_pairs(date: &str, pairs: &[(&str, f64)]) -> Rates {
        let mut per_eur: HashMap<String, f64> = pairs
            .iter()
            .map(|(c, r)| (c.to_ascii_uppercase(), *r))
            .collect();
        per_eur.insert("EUR".into(), 1.0);
        Rates {
            date: date.to_string(),
            per_eur: Arc::new(per_eur),
        }
    }
}

/// The quoted value following `key` (key='v' or key="v"), searching from the start of `s`.
fn attr_after<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    let at = s.find(key)? + key.len();
    let rest = &s[at..];
    let quote = rest.chars().next().filter(|c| *c == '\'' || *c == '"')?;
    let body = &rest[1..];
    Some(&body[..body.find(quote)?])
}

struct RateLookup {
    per_eur: Arc<HashMap<String, f64>>,
    used: Arc<AtomicBool>,
}

impl fend_core::ExchangeRateFnV2 for RateLookup {
    fn relative_to_base_currency(
        &self,
        currency: &str,
        _options: &fend_core::ExchangeRateFnV2Options,
    ) -> Result<f64, Box<dyn std::error::Error + Send + Sync + 'static>> {
        let rate = self
            .per_eur
            .get(&currency.to_ascii_uppercase())
            .ok_or_else(|| format!("no rate for {currency}"))?;
        self.used.store(true, Ordering::Relaxed);
        Ok(*rate)
    }
}

/// Interrupts fend at a deadline and remembers that it did.
struct Deadline {
    at: Instant,
    fired: AtomicBool,
}

impl fend_core::Interrupt for Deadline {
    fn should_interrupt(&self) -> bool {
        let over = Instant::now() >= self.at;
        if over {
            self.fired.store(true, Ordering::Relaxed);
        }
        over
    }
}

/// The outcome of one evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Eval {
    Answer(Answer),
    /// The query is not math, units or currency (or has no usable result).
    NotAnswer,
    /// Evaluation hit the budget before finishing; the query may still be math.
    OutOfTime,
}

/// Evaluates math, unit and currency queries.
#[derive(Clone)]
pub struct Calculator {
    /// A bare fend context; every query evaluates on a clone of it.
    template: fend_core::Context,
    rates: Option<Rates>,
}

impl Default for Calculator {
    fn default() -> Self {
        Self::new()
    }
}

impl Calculator {
    pub fn new() -> Calculator {
        Calculator {
            template: fend_core::Context::new(),
            rates: None,
        }
    }

    /// Replaces the rates fend uses for currency conversion.
    pub fn set_rates(&mut self, rates: Rates) {
        self.rates = Some(rates);
    }

    /// The answer for a math, unit or currency query; None for anything else,
    /// or when it takes longer than `EVAL_BUDGET`.
    pub fn evaluate(&mut self, query: &str) -> Option<Answer> {
        match self.evaluate_within(query, EVAL_BUDGET) {
            Eval::Answer(a) => Some(a),
            Eval::NotAnswer | Eval::OutOfTime => None,
        }
    }

    /// Evaluates `query`, giving up after `budget` (the retry for tiny results shares it).
    pub fn evaluate_within(&self, query: &str, budget: Duration) -> Eval {
        let trimmed = query.trim();
        // Every real query has a digit; this rejects words like "e" or "pi" cheaply.
        if trimmed.is_empty() || trimmed.len() > 200 || !trimmed.bytes().any(|b| b.is_ascii_digit())
        {
            return Eval::NotAnswer;
        }
        let input = self.normalize_currency(trimmed);
        let rates_used = Arc::new(AtomicBool::new(false));
        let deadline = Deadline {
            at: Instant::now() + budget,
            fired: AtomicBool::new(false),
        };
        let run = |input: &str| -> Result<String, Eval> {
            let mut context = self.template.clone();
            if let Some(rates) = &self.rates {
                context.set_exchange_rate_handler_v2(RateLookup {
                    per_eur: rates.per_eur.clone(),
                    used: rates_used.clone(),
                });
            }
            match fend_core::evaluate_with_interrupt(input, &mut context, &deadline) {
                Ok(r) => Ok(r.get_main_result().trim().to_string()),
                Err(_) if deadline.fired.load(Ordering::Relaxed) => Err(Eval::OutOfTime),
                Err(_) => Err(Eval::NotAnswer),
            }
        };
        let mut text = match run(&input) {
            Ok(t) => t,
            Err(e) => return e,
        };
        // fend prints a tiny approximate value as "approx. 0"; asking for significant
        // figures makes it show the digits.
        if text.starts_with("approx.") && tidy_result(&text).split(' ').next() == Some("0") {
            text = match run(&format!("({input}) to {SIGNIFICANT_DIGITS} sf")) {
                Ok(t) => t,
                Err(e) => return e,
            };
        }
        if text.is_empty()
            || text.len() > MAX_RESULT_LEN
            || text.eq_ignore_ascii_case(&input)
            || text.eq_ignore_ascii_case(trimmed)
        {
            return Eval::NotAnswer;
        }
        let value = tidy_result(&text);
        let detail = rates_used
            .load(Ordering::Relaxed)
            .then_some(self.rates.as_ref())
            .flatten()
            .map(|r| format!("ECB rates from {}", r.date()));
        Eval::Answer(Answer { value, detail })
    }

    /// Rewrites currency symbols and names fend does not know to ISO codes,
    /// and gives a bare amount a target: USD, or EUR when it is already USD.
    fn normalize_currency(&self, query: &str) -> String {
        let rewritten = rewrite_currency_words(query);
        let Some(rates) = &self.rates else {
            return rewritten;
        };
        match bare_amount(&rewritten) {
            Some(code) if rates.per_eur.contains_key(&code) => {
                let target = if code == "USD" { "EUR" } else { "USD" };
                format!("{rewritten} to {target}")
            }
            _ => rewritten,
        }
    }
}

const SYMBOLS: [(char, &str); 4] = [('$', "USD"), ('€', "EUR"), ('£', "GBP"), ('¥', "JPY")];
const WORDS: [(&str, &str); 6] = [
    ("yen", "JPY"),
    ("krone", "DKK"),
    ("kroner", "DKK"),
    ("kronen", "DKK"),
    ("rupee", "INR"),
    ("rupees", "INR"),
];

/// "$100" becomes "100 USD"; "300 krone" becomes "300 DKK".
fn rewrite_currency_words(query: &str) -> String {
    let mut out = String::with_capacity(query.len() + 8);
    let mut chars = query.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some((_, code)) = SYMBOLS.iter().find(|(s, _)| *s == c) {
            let mut amount = String::new();
            while let Some(&d) = chars.peek() {
                if d.is_ascii_digit() || d == '.' {
                    amount.push(d);
                    chars.next();
                } else if d == ',' {
                    chars.next();
                } else {
                    break;
                }
            }
            if amount.is_empty() {
                out.push(c);
            } else {
                out.push_str(&format!("{amount} {code}"));
            }
        } else {
            out.push(c);
        }
    }
    let words: Vec<String> = out
        .split_whitespace()
        .map(|w| {
            let lower = w.to_lowercase();
            match WORDS.iter().find(|(name, _)| *name == lower) {
                Some((_, code)) => (*code).to_string(),
                None => w.to_string(),
            }
        })
        .collect();
    words.join(" ")
}

/// For input of the form "<number> <ABC>" returns the uppercased code.
fn bare_amount(input: &str) -> Option<String> {
    let mut parts = input.split_whitespace();
    let number = parts.next()?;
    let code = parts.next()?;
    if parts.next().is_some()
        || number.parse::<f64>().is_err()
        || code.len() != 3
        || !code.bytes().all(|b| b.is_ascii_alphabetic())
    {
        return None;
    }
    Some(code.to_ascii_uppercase())
}

/// Drops fend's "approx. " prefix and rounds the number in an approximate result.
fn tidy_result(text: &str) -> String {
    let Some(rest) = text.strip_prefix("approx.") else {
        return text.to_string();
    };
    let rest = rest.trim_start();
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | 'e' | 'E' | '+')))
        .unwrap_or(rest.len());
    let (number, unit) = rest.split_at(end);
    match number.parse::<f64>() {
        Ok(n) if n.is_finite() => format!("{}{unit}", round_significant(n)),
        _ => rest.to_string(),
    }
}

/// Rounds to `SIGNIFICANT_DIGITS` significant digits without touching the integer part;
/// values below 1e-6 or from 1e15 up use scientific notation.
fn round_significant(n: f64) -> String {
    if n == 0.0 {
        return "0".into();
    }
    if n.abs() < 1e-6 || n.abs() >= 1e15 {
        return format!("{n:.5e}");
    }
    let magnitude = n.abs().log10().floor() as i32;
    let decimals = (SIGNIFICANT_DIGITS - 1 - magnitude).clamp(0, 20) as usize;
    let text = format!("{n:.decimals$}");
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calculator() -> Calculator {
        let mut c = Calculator::new();
        c.set_rates(Rates::from_pairs(
            "2026-12-17",
            &[("USD", 1.10), ("JPY", 160.0), ("DKK", 7.46), ("GBP", 0.85)],
        ));
        c
    }

    /// Generous budget so a loaded machine cannot fail a correctness test.
    const PATIENT: Duration = Duration::from_secs(5);

    fn answer(query: &str) -> Option<Answer> {
        match calculator().evaluate_within(query, PATIENT) {
            Eval::Answer(a) => Some(a),
            Eval::NotAnswer => None,
            Eval::OutOfTime => panic!("{query:?} ran out of {PATIENT:?}"),
        }
    }

    fn value(query: &str) -> Option<String> {
        answer(query).map(|a| a.value)
    }

    #[test]
    fn math_is_exact_where_it_can_be() {
        assert_eq!(value("(17.5*3)^2/7").as_deref(), Some("393.75"));
        assert_eq!(value("15% of 85").as_deref(), Some("12.75"));
        assert_eq!(value("sqrt(144)").as_deref(), Some("12"));
        assert_eq!(value("2^64").as_deref(), Some("18446744073709551616"));
    }

    #[test]
    fn unit_conversions() {
        assert_eq!(value("5 miles in km").as_deref(), Some("8.04672 km"));
        assert_eq!(value("32 ft to meters").as_deref(), Some("9.7536 meters"));
        assert_eq!(value("340K in F").as_deref(), Some("152.33 °F"));
    }

    #[test]
    fn approximate_results_round_to_six_digits_without_the_prefix() {
        assert_eq!(value("98.8 F to C").as_deref(), Some("37.1111 °C"));
        assert_eq!(value("1/3").as_deref(), Some("0.333333"));
    }

    #[test]
    fn currency_uses_the_given_rates_and_names_their_date() {
        let a = answer("100 usd to eur").unwrap();
        assert_eq!(a.value, "90.9091 EUR");
        assert_eq!(a.detail.as_deref(), Some("ECB rates from 2026-12-17"));
        assert_eq!(
            value("300 krone in euros").as_deref(),
            Some("40.2145 euros")
        );
        assert_eq!(value("300 DKK in EUR").as_deref(), Some("40.2145 EUR"));
        assert_eq!(value("€50 in usd").as_deref(), Some("55 USD"));
    }

    #[test]
    fn bare_amounts_convert_to_usd_or_eur_for_usd() {
        // 100 yen = 100/160 EUR = 100/160*1.10 USD = 0.6875
        assert_eq!(value("100 yen").as_deref(), Some("0.6875 USD"));
        // $100 = 100/1.10 EUR
        assert_eq!(value("$100").as_deref(), Some("90.9091 EUR"));
    }

    #[test]
    fn plain_math_has_no_rates_detail() {
        assert_eq!(answer("5 miles in km").unwrap().detail, None);
    }

    #[test]
    fn non_math_is_none() {
        for q in [
            "firef",
            "sextant launcher",
            "2 +",
            "previewer.rs",
            "hello",
            "42",
            "25 lbs",
            "pi",
            "",
            "   ",
        ] {
            assert_eq!(value(q), None, "{q:?}");
        }
    }

    #[test]
    fn runaway_inputs_run_out_of_time_on_a_short_budget() {
        let c = calculator();
        for q in ["10^10^10", "9^9^9", "100000!"] {
            assert_eq!(
                c.evaluate_within(q, Duration::from_millis(2)),
                Eval::OutOfTime,
                "{q:?}"
            );
        }
    }

    #[test]
    fn runaway_results_are_not_answers_given_time() {
        // These finish quickly but have far more than 200 digits (1000! has 2568), so they are
        // rejected. 10^10^10 and 9^9^9 never finish in any sensible time, so they stay OutOfTime.
        let c = calculator();
        for q in ["1000!", "2^2^2^2^2"] {
            assert_eq!(c.evaluate_within(q, PATIENT), Eval::NotAnswer, "{q:?}");
        }
    }

    #[test]
    fn tiny_and_huge_approximations_use_scientific_notation() {
        // 1 nm = 1e-9 m; 1 ly = 9.4607304725808e15 m; 1e-9/9.4607304725808e15 = 1.05700e-25.
        assert_eq!(
            value("1 nm to light years").as_deref(),
            Some("1.05700e-25 light_years")
        );
        // 1e-30 / 3 = 3.33333e-31.
        assert_eq!(value("1e-30/3").as_deref(), Some("3.33333e-31"));
    }

    #[test]
    fn variables_do_not_persist_between_queries() {
        let c = calculator();
        let first = c.evaluate_within("x = 5", PATIENT);
        assert!(
            matches!(first, Eval::Answer(ref a) if a.value == "5"),
            "{first:?}"
        );
        assert_eq!(c.evaluate_within("x + 1", PATIENT), Eval::NotAnswer);
    }

    #[test]
    fn parses_the_ecb_feed() {
        let xml = "<?xml version='1.0'?><gesmes:Envelope><Cube><Cube time='2026-12-17'>\
            <Cube currency='USD' rate='1.0432'/><Cube currency='JPY' rate='160.5'/></Cube></Cube></gesmes:Envelope>";
        let rates = Rates::from_ecb_xml(xml).unwrap();
        assert_eq!(rates.date(), "2026-12-17");
        let mut c = Calculator::new();
        c.set_rates(rates);
        // 160.5 JPY = 1 EUR, so 1605 JPY = 10 EUR
        let a = c.evaluate_within("1605 jpy to eur", PATIENT);
        assert!(
            matches!(a, Eval::Answer(ref a) if a.value == "10 EUR"),
            "{a:?}"
        );
        assert!(Rates::from_ecb_xml("<html>nope</html>").is_none());
    }
}
