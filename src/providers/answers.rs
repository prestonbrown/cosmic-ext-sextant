//! Quick answers (math, units, currency, time zones) as the top result row.
//! Enter copies the answer.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cosmic::widget::icon;
use sextant_answers::{Answer, Calculator, Rates, time_answer};

use super::{Item, Kind, Outcome, Provider, ProviderId};
use crate::ipc::log;

const ECB_URL: &str = "https://www.ecb.europa.eu/stats/eurofxref/eurofxref-daily.xml";
/// The ECB publishes once each working day, around 16:00 CET.
const REFRESH: Duration = Duration::from_secs(12 * 3600);

/// New rates waiting for the provider to pick up on its next query.
pub type RatesSlot = Arc<Mutex<Option<Rates>>>;

pub struct Answers {
    calc: Calculator,
    rates: RatesSlot,
    calc_icon: icon::Handle,
    clock_icon: icon::Handle,
}

impl Answers {
    pub fn new(rates: RatesSlot) -> Answers {
        Answers {
            calc: Calculator::new(),
            rates,
            calc_icon: icon::from_name("accessories-calculator").size(32).handle(),
            clock_icon: icon::from_name("preferences-system-time").size(32).handle(),
        }
    }

    fn item(&self, query: &str, answer: Answer, icon: &icon::Handle) -> Item {
        Item {
            provider: ProviderId::Answers,
            key: format!("answer:{query}"),
            title: answer.value,
            subtitle: answer.detail,
            icon: Some(icon.clone()),
            score: 0,
            kind: Kind::Answer,
        }
    }
}

impl Provider for Answers {
    fn id(&self) -> ProviderId {
        ProviderId::Answers
    }

    fn query(&mut self, query: &str) -> Vec<Item> {
        if let Some(rates) = self.rates.try_lock().ok().and_then(|mut s| s.take()) {
            self.calc.set_rates(rates);
        }
        let query = query.trim();
        if let Some(a) = time_answer(query, chrono::Utc::now(), local_zone()) {
            return vec![self.item(query, a, &self.clock_icon.clone())];
        }
        match self.calc.evaluate(query) {
            Some(a) => vec![self.item(query, a, &self.calc_icon.clone())],
            None => Vec::new(),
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

/// Loads cached rates at once, then refreshes from the ECB in the background
/// whenever the cache is older than [`REFRESH`]. The request carries no query text.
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
                if age.is_none_or(|a| a >= REFRESH) {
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
