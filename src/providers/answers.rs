//! Quick answers (math, units, currency, time zones) as the top result row.
//! Enter copies the answer.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cosmic::widget::icon;
use sextant_answers::{Answer, Calculator, Eval, Rates, time_answer};

use super::{Item, Kind, Outcome, Provider, ProviderId};
use crate::ipc::log;

const ECB_URL: &str = "https://www.ecb.europa.eu/stats/eurofxref/eurofxref-daily.xml";
/// The ECB publishes once each working day, around 16:00 CET.
const REFRESH: Duration = Duration::from_secs(12 * 3600);

/// What a keystroke may spend on math inline, on the UI thread.
const INLINE_BUDGET: Duration = Duration::from_millis(2);
/// What a query that ran out of inline time may spend on a worker.
const SLOW_BUDGET: Duration = Duration::from_millis(250);
/// What the pane's related conversions may spend, on a worker.
const RELATED_BUDGET: Duration = Duration::from_millis(50);
/// Related conversions shown in the pane.
const RELATED_MAX: usize = 3;

/// A query that ran out of inline time, with the calculator to finish it on.
/// The app takes it after each search and evaluates it off the UI thread.
#[derive(Clone, Default)]
pub struct SlowAnswers {
    pending: Arc<Mutex<Option<(String, Calculator)>>>,
    icon: Option<icon::Handle>,
    /// The provider's calculator with its current rates, for related conversions.
    calc: Arc<Mutex<Calculator>>,
}

impl SlowAnswers {
    pub fn take(&self) -> Option<(String, Calculator)> {
        self.pending.lock().ok()?.take()
    }

    /// The answer to `query` in a few other units of its kind, as `= 8046.72 m`
    /// lines; for the pane, on the calling (worker) thread.
    pub fn related(&self, query: &str, answer: &str) -> Vec<String> {
        let Some(calc) = self.calc.lock().ok().map(|c| c.clone()) else {
            return Vec::new();
        };
        calc.related(query, answer, RELATED_MAX, RELATED_BUDGET)
            .into_iter()
            .map(|v| format!("= {v}"))
            .collect()
    }

    /// Finishes a query on the calling (worker) thread.
    pub fn finish(&self, query: &str, calc: &Calculator) -> Option<Item> {
        match calc.evaluate_within(query, SLOW_BUDGET) {
            Eval::Answer(a) => Some(answer_item(query, a, self.icon.clone())),
            Eval::NotAnswer | Eval::OutOfTime => None,
        }
    }
}

fn answer_item(query: &str, answer: Answer, icon: Option<icon::Handle>) -> Item {
    Item {
        provider: ProviderId::Answers,
        key: format!("answer:{query}"),
        title: answer.value,
        subtitle: answer.detail,
        icon,
        score: 0,
        kind: Kind::Answer,
    }
}

/// New rates waiting for the provider to pick up on its next query.
pub type RatesSlot = Arc<Mutex<Option<Rates>>>;

pub struct Answers {
    calc: Calculator,
    rates: RatesSlot,
    slow: SlowAnswers,
    calc_icon: icon::Handle,
    clock_icon: icon::Handle,
}

impl Answers {
    pub fn new(rates: RatesSlot) -> Answers {
        let calc_icon = icon::from_name("accessories-calculator").size(32).handle();
        Answers {
            calc: Calculator::new(),
            rates,
            slow: SlowAnswers {
                pending: Arc::default(),
                icon: Some(calc_icon.clone()),
                calc: Arc::default(),
            },
            calc_icon,
            clock_icon: icon::from_name("preferences-system-time").size(32).handle(),
        }
    }

    /// The handle the app finishes slow queries through.
    pub fn slow(&self) -> SlowAnswers {
        self.slow.clone()
    }
}

impl Provider for Answers {
    fn id(&self) -> ProviderId {
        ProviderId::Answers
    }

    fn query(&mut self, query: &str) -> Vec<Item> {
        if let Some(rates) = self.rates.try_lock().ok().and_then(|mut s| s.take()) {
            self.calc.set_rates(rates);
            if let Ok(mut shared) = self.slow.calc.lock() {
                *shared = self.calc.clone();
            }
        }
        let query = query.trim();
        let mut pending = self.slow.pending.lock().unwrap();
        *pending = None;
        if let Some(a) = time_answer(query, chrono::Utc::now(), local_zone()) {
            return vec![answer_item(query, a, Some(self.clock_icon.clone()))];
        }
        match self.calc.evaluate_within(query, INLINE_BUDGET) {
            Eval::Answer(a) => vec![answer_item(query, a, Some(self.calc_icon.clone()))],
            Eval::OutOfTime => {
                *pending = Some((query.to_string(), self.calc.clone()));
                Vec::new()
            }
            Eval::NotAnswer => Vec::new(),
        }
    }

    fn activate(&self, item: &Item) -> Outcome {
        Outcome::Copy(item.title.clone())
    }
}

/// The user's zone from `$TZ` or the `/etc/localtime` link; UTC if neither
/// names one. Read on every time query: the service outlives zone changes.
pub fn local_zone() -> chrono_tz::Tz {
    let link = std::fs::read_link("/etc/localtime").ok();
    zone_from(std::env::var("TZ").ok().as_deref(), link.as_deref())
}

fn zone_from(tz: Option<&str>, link: Option<&std::path::Path>) -> chrono_tz::Tz {
    let from_tz = tz.map(|t| t.trim_start_matches(':').to_string());
    let from_link = link.and_then(|p| {
        let s = p.to_string_lossy().into_owned();
        let (_, name) = s.split_once("zoneinfo/")?;
        let name = name
            .strip_prefix("posix/")
            .or_else(|| name.strip_prefix("right/"))
            .unwrap_or(name);
        Some(name.to_string())
    });
    from_tz
        .into_iter()
        .chain(from_link)
        .find_map(|name| name.parse().ok())
        .unwrap_or(chrono_tz::UTC)
}

fn cache_path() -> PathBuf {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache")
        });
    cache.join("cosmic-ext-sextant/eurofxref-daily.xml")
}

/// Whether the rates feed should be fetched now: only while Answers is switched on, and
/// when there is no cached copy or it is older than [`REFRESH`].
fn refresh_due(age: Option<Duration>, answers_on: bool) -> bool {
    answers_on && age.is_none_or(|a| a >= REFRESH)
}

/// Loads cached rates at once, then refreshes from the ECB in the background
/// whenever the cache is older than [`REFRESH`], unless the Answers switch in Settings is
/// off. The request carries no query text.
pub fn start_rates(slot: RatesSlot) {
    std::thread::Builder::new()
        .name("rates".into())
        .spawn(move || {
            let path = cache_path();
            if let Some(r) = std::fs::read_to_string(&path)
                .ok()
                .and_then(|x| Rates::from_ecb_xml(&x))
            {
                log(&format!("cached exchange rates from {}", r.date()));
                *slot.lock().unwrap() = Some(r);
            }
            loop {
                let age = std::fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok());
                let answers_on =
                    crate::config::Config::load().provider_enabled(ProviderId::Answers);
                if refresh_due(age, answers_on) {
                    match fetch() {
                        Ok(xml) => match Rates::from_ecb_xml(&xml) {
                            Some(r) => {
                                log(&format!("fetched exchange rates from {}", r.date()));
                                if let Some(dir) = path.parent() {
                                    let _ = std::fs::create_dir_all(dir);
                                }
                                let _ = std::fs::write(&path, &xml);
                                *slot.lock().unwrap() = Some(r);
                            }
                            None => log("exchange rate feed did not parse"),
                        },
                        Err(e) => log(&format!("exchange rate fetch failed: {e}")),
                    }
                }
                // Retry a failed fetch within the hour; otherwise check again later.
                std::thread::sleep(Duration::from_secs(3600));
            }
        })
        .expect("spawn rates thread");
}

fn fetch() -> Result<String, Box<dyn std::error::Error>> {
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .new_agent();
    Ok(agent.get(ECB_URL).call()?.body_mut().read_to_string()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn a_query_out_of_inline_time_is_handed_on_and_cleared_by_the_next() {
        let mut a = Answers::new(RatesSlot::default());
        let slow = a.slow();
        // Never finishes, inline or on the worker.
        assert!(a.query("10^10^10").is_empty());
        let (q, calc) = slow.take().expect("handed on");
        assert_eq!(q, "10^10^10");
        assert!(slow.finish(&q, &calc).is_none());
        assert!(slow.take().is_none(), "taken once");
        a.query("10^10^10");
        a.query("2+2");
        assert!(slow.take().is_none(), "a newer query clears it");
        a.query("hello");
        assert!(slow.take().is_none(), "not math is never handed on");
    }

    #[test]
    fn rates_are_fetched_only_when_answers_is_on_and_the_cache_is_old_or_missing() {
        let day = Duration::from_secs(24 * 3600);
        assert!(refresh_due(None, true));
        assert!(refresh_due(Some(day), true));
        assert!(!refresh_due(Some(Duration::from_secs(60)), true));
        assert!(!refresh_due(None, false));
        assert!(!refresh_due(Some(day), false));
    }

    #[test]
    fn the_zone_comes_from_tz_then_the_localtime_link() {
        let link = Path::new("/usr/share/zoneinfo/Europe/Berlin");
        assert_eq!(
            zone_from(Some(":America/Denver"), Some(link)),
            chrono_tz::America::Denver
        );
        assert_eq!(zone_from(None, Some(link)), chrono_tz::Europe::Berlin);
        assert_eq!(
            zone_from(Some("nonsense"), Some(link)),
            chrono_tz::Europe::Berlin
        );
        assert_eq!(zone_from(None, None), chrono_tz::UTC);
    }

    #[test]
    fn posix_and_right_zone_links_resolve() {
        for l in [
            "/usr/share/zoneinfo/posix/Europe/Berlin",
            "../usr/share/zoneinfo/right/Europe/Berlin",
        ] {
            assert_eq!(
                zone_from(None, Some(Path::new(l))),
                chrono_tz::Europe::Berlin,
                "{l}"
            );
        }
    }
}
