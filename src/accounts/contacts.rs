//! Contacts from Evolution Data Server, matched by name, nickname, email,
//! phone and organization. Enter copies the primary email.

use std::sync::{Arc, Mutex};

use cosmic::widget::icon;

use super::kit::eds::Shared;
use super::kit::vcard::Contact;
use crate::fuzzy::Fuzzy;
use crate::providers::{Item, Kind, Outcome, Preview, Provider, ProviderId};

/// Rows returned for a query.
const MAX_ROWS: usize = 8;
/// A shorter query matches too much to be worth a row.
const MIN_QUERY_CHARS: usize = 2;
/// Digits typed that must appear in a phone number to match it.
const MIN_PHONE_DIGITS: usize = 3;
/// What a phone-number hit scores: a weak match, below any name hit.
const PHONE_SCORE: u32 = 150;

/// One thing Enter could do instead of its default, for a menu of alternates.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(not(test), allow(dead_code))] // for a per-row action menu
pub struct Alternate {
    pub label: String,
    pub outcome: Outcome,
}

pub struct Contacts {
    shared: Arc<Mutex<Shared>>,
    snapshot: Arc<Vec<Contact>>,
    version: u64,
    fuzzy: Fuzzy,
    icon: icon::Handle,
}

fn digits(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).collect()
}

impl Contacts {
    pub fn new(shared: Arc<Mutex<Shared>>) -> Contacts {
        Contacts {
            shared,
            snapshot: Arc::new(Vec::new()),
            version: 0,
            fuzzy: Fuzzy::default(),
            icon: icon::from_name("avatar-default").size(32).handle(),
        }
    }

    #[cfg(test)]
    fn with_contacts(contacts: Vec<Contact>) -> Contacts {
        let shared = Arc::new(Mutex::new(Shared {
            contacts: Arc::new(contacts),
            version: 1,
            ..Shared::default()
        }));
        Contacts::new(shared)
    }

    /// Takes the refresh thread's list when it changed. A lock the thread holds
    /// at this instant means this keystroke searches the previous list.
    fn refresh(&mut self) {
        if let Ok(s) = self.shared.try_lock()
            && s.version != self.version
        {
            self.snapshot = s.contacts.clone();
            self.version = s.version;
        }
    }

    fn find(&self, item: &Item) -> Option<&Contact> {
        self.snapshot.iter().find(|c| key(c) == item.key)
    }

    /// What else Enter could do with a contact row: copy each email and phone,
    /// compose a mail to each email address.
    #[cfg_attr(not(test), allow(dead_code))] // for a per-row action menu
    pub fn alternates(&self, item: &Item) -> Vec<Alternate> {
        let Some(c) = self.find(item) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for e in &c.emails {
            out.push(Alternate {
                label: format!("Copy {e}"),
                outcome: Outcome::Copy(e.clone()),
            });
            out.push(Alternate {
                label: format!("Write to {e}"),
                outcome: mail_to(e),
            });
        }
        for p in &c.phones {
            out.push(Alternate {
                label: format!("Copy {p}"),
                outcome: Outcome::Copy(p.clone()),
            });
        }
        out.push(Alternate {
            label: format!("Copy {}", c.name),
            outcome: Outcome::Copy(c.name.clone()),
        });
        out
    }
}

fn key(c: &Contact) -> String {
    if c.uid.is_empty() {
        format!("contact:{}", c.name)
    } else {
        format!("contact:{}", c.uid)
    }
}

/// "email · phone · organization", whichever exist.
pub fn subtitle(c: &Contact) -> Option<String> {
    let parts: Vec<&str> = [
        c.emails.first().map(String::as_str),
        c.phones.first().map(String::as_str),
        Some(c.org.as_str()),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

impl Provider for Contacts {
    fn id(&self) -> ProviderId {
        ProviderId::Contacts
    }

    fn query(&mut self, query: &str) -> Vec<Item> {
        self.refresh();
        if query.trim().chars().count() < MIN_QUERY_CHARS || self.snapshot.is_empty() {
            return Vec::new();
        }
        let Some(q) = self.fuzzy.prepare(query) else {
            return Vec::new();
        };
        let typed_digits = digits(query);
        let mut hits: Vec<(u32, &Contact)> = Vec::new();
        for c in self.snapshot.iter() {
            let mut best = self.fuzzy.name_score(&q, &c.name);
            let mut consider = |s: Option<u32>| best = best.max(s);
            if !c.nickname.is_empty() {
                consider(self.fuzzy.name_score(&q, &c.nickname));
            }
            for e in &c.emails {
                consider(self.fuzzy.score(&q, e));
            }
            if !c.org.is_empty() {
                consider(self.fuzzy.score(&q, &c.org));
            }
            for p in &c.phones {
                consider(self.fuzzy.score(&q, p));
                if typed_digits.len() >= MIN_PHONE_DIGITS && digits(p).contains(&typed_digits) {
                    consider(Some(PHONE_SCORE));
                }
            }
            if let Some(score) = best {
                hits.push((score, c));
            }
        }
        hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
        hits.truncate(MAX_ROWS);
        hits.into_iter()
            .map(|(score, c)| Item {
                provider: ProviderId::Contacts,
                key: key(c),
                title: c.name.clone(),
                subtitle: subtitle(c),
                icon: Some(self.icon.clone()),
                score,
                kind: Kind::Contact,
            })
            .collect()
    }

    /// Enter writes to the first email address; a contact with none copies
    /// its phone number, or its name.
    fn activate(&self, item: &Item) -> Outcome {
        if item.key == super::SIGN_IN_KEY {
            return super::sign_in_outcome();
        }
        let Some(c) = self.find(item) else {
            return Outcome::Nothing;
        };
        match c.emails.first() {
            Some(e) => mail_to(e),
            None => Outcome::Copy(copy_text(c)),
        }
    }

    /// Ctrl-Enter copies the first email address, phone number or name.
    fn secondary(&self, item: &Item) -> Option<Outcome> {
        self.find(item).map(|c| Outcome::Copy(copy_text(c)))
    }

    /// Every address and number, and the organization. Enter writes to the
    /// first address when there is one.
    fn preview(&self, item: &Item) -> Preview {
        let Some(c) = self.find(item) else {
            return Preview::default();
        };
        let mut facts = Vec::new();
        for e in &c.emails {
            facts.push(("Email".to_string(), e.clone()));
        }
        for p in &c.phones {
            facts.push(("Phone".to_string(), p.clone()));
        }
        Preview {
            description: (!c.org.is_empty()).then(|| c.org.clone()),
            facts,
            enter: (!c.emails.is_empty()).then_some("Write email"),
            ..Preview::default()
        }
    }
}

fn mail_to(address: &str) -> Outcome {
    Outcome::Spawn(vec!["xdg-open".into(), format!("mailto:{address}")])
}

fn copy_text(c: &Contact) -> String {
    c.emails
        .first()
        .or(c.phones.first())
        .unwrap_or(&c.name)
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_on_the_sign_in_warning_opens_online_accounts() {
        let row = crate::accounts::sign_in_row(&["me@example.com".to_string()]);
        assert!(row.subtitle.as_deref().unwrap().contains("me@example.com"));
        match Contacts::with_contacts(Vec::new()).activate(&row) {
            Outcome::Spawn(argv) => assert_eq!(argv, ["gnome-online-accounts-gtk"]),
            other => panic!("{other:?}"),
        }
    }

    fn contact(uid: &str, name: &str) -> Contact {
        Contact {
            uid: uid.into(),
            name: name.into(),
            ..Contact::default()
        }
    }

    fn book() -> Contacts {
        let mut ada = contact("1", "Ada Lovelace");
        ada.nickname = "Countess".into();
        ada.emails = vec!["ada@home.example".into(), "ada@work.example".into()];
        ada.phones = vec!["+1 (555) 014-2000".into()];
        ada.org = "Analytical Engines".into();
        let mut grace = contact("2", "Grace Hopper");
        grace.emails = vec!["grace@navy.example".into()];
        let mut adam = contact("3", "Adam Smith");
        adam.org = "Moral Philosophy Dept".into();
        let mut lead = contact("4", "Someone Else");
        lead.emails = vec!["adam.lead@corp.example".into()];
        Contacts::with_contacts(vec![ada, grace, adam, lead])
    }

    fn titles(c: &mut Contacts, q: &str) -> Vec<String> {
        c.query(q).into_iter().map(|i| i.title).collect()
    }

    #[test]
    fn name_nickname_email_phone_and_org_all_match() {
        let mut c = book();
        assert_eq!(titles(&mut c, "lovelace"), ["Ada Lovelace"]);
        assert_eq!(titles(&mut c, "countess"), ["Ada Lovelace"]);
        assert_eq!(titles(&mut c, "grace@navy"), ["Grace Hopper"]);
        assert_eq!(titles(&mut c, "analytical"), ["Ada Lovelace"]);
        assert_eq!(titles(&mut c, "555 014"), ["Ada Lovelace"]);
        // Typed digits match across the number's own punctuation.
        assert_eq!(titles(&mut c, "5550142"), ["Ada Lovelace"]);
    }

    #[test]
    fn a_typo_finds_a_name_or_nickname_but_no_other_detail() {
        let mut c = book();
        assert_eq!(titles(&mut c, "lovelcae"), ["Ada Lovelace"]);
        assert_eq!(titles(&mut c, "countses"), ["Ada Lovelace"]);
        // The organization "Analytical Engines" stays strict.
        assert!(titles(&mut c, "anaylti").is_empty());
    }

    #[test]
    fn a_name_prefix_outranks_the_same_text_elsewhere() {
        let mut c = book();
        // "adam" starts Adam Smith's name and appears inside another contact's email.
        // (The fuzzy matcher also lets "Ada" through as a near miss, after both.)
        assert_eq!(titles(&mut c, "adam")[..2], ["Adam Smith", "Someone Else"]);
    }

    #[test]
    fn one_character_and_blank_queries_show_nothing() {
        let mut c = book();
        assert!(c.query("a").is_empty());
        assert!(c.query("  ").is_empty());
        assert!(c.query("zzzzqq").is_empty());
    }

    #[test]
    fn the_pane_lists_every_address_and_says_enter_writes_to_the_first() {
        let mut c = book();
        let ada = c.query("lovelace").remove(0);
        let p = c.preview(&ada);
        assert_eq!(p.enter, Some("Write email"));
        assert_eq!(p.description.as_deref(), Some("Analytical Engines"));
        let pair = |l: &str, v: &str| (l.to_string(), v.to_string());
        assert_eq!(
            p.facts,
            [
                pair("Email", "ada@home.example"),
                pair("Email", "ada@work.example"),
                pair("Phone", "+1 (555) 014-2000"),
            ]
        );
        // No address: Enter copies, as the row's kind says.
        let adam = c.query("adam smith").remove(0);
        assert_eq!(c.preview(&adam).enter, None);
    }

    #[test]
    fn the_subtitle_joins_what_exists() {
        let mut c = book();
        let rows = c.query("lovelace");
        assert_eq!(
            rows[0].subtitle.as_deref(),
            Some("ada@home.example · +1 (555) 014-2000 · Analytical Engines")
        );
        let rows = c.query("grace");
        assert_eq!(rows[0].subtitle.as_deref(), Some("grace@navy.example"));
        assert_eq!(
            c.query("adam smith")[0].subtitle.as_deref(),
            Some("Moral Philosophy Dept")
        );
        assert_eq!(subtitle(&contact("9", "Nobody")), None);
    }

    #[test]
    fn enter_writes_to_the_primary_email_and_otherwise_copies() {
        let mut c = book();
        let ada = c.query("lovelace").remove(0);
        assert_eq!(
            c.activate(&ada),
            Outcome::Spawn(vec!["xdg-open".into(), "mailto:ada@home.example".into()])
        );
        assert_eq!(
            c.secondary(&ada),
            Some(Outcome::Copy("ada@home.example".into()))
        );
        let mut only_phone = contact("5", "Phone Only");
        only_phone.phones = vec!["555 0100".into()];
        let mut c = Contacts::with_contacts(vec![only_phone, contact("6", "Bare Name")]);
        let row = c.query("phone only").remove(0);
        assert_eq!(c.activate(&row), Outcome::Copy("555 0100".into()));
        assert_eq!(c.secondary(&row), Some(Outcome::Copy("555 0100".into())));
        let row = c.query("bare name").remove(0);
        assert_eq!(c.activate(&row), Outcome::Copy("Bare Name".into()));
    }

    #[test]
    fn alternates_offer_copy_and_mail_for_each_address() {
        let mut c = book();
        let ada = c.query("lovelace").remove(0);
        let alts = c.alternates(&ada);
        assert!(alts.contains(&Alternate {
            label: "Write to ada@work.example".into(),
            outcome: Outcome::Spawn(vec!["xdg-open".into(), "mailto:ada@work.example".into()]),
        }));
        assert!(
            alts.iter()
                .any(|a| a.outcome == Outcome::Copy("+1 (555) 014-2000".into()))
        );
        assert_eq!(
            alts.last().unwrap().outcome,
            Outcome::Copy("Ada Lovelace".into())
        );
    }

    #[test]
    fn an_empty_book_returns_nothing_and_a_new_snapshot_is_picked_up() {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let mut c = Contacts::new(shared.clone());
        assert!(c.query("ada").is_empty());
        {
            let mut s = shared.lock().unwrap();
            s.contacts = Arc::new(vec![contact("1", "Ada Lovelace")]);
            s.version = 1;
        }
        assert_eq!(titles(&mut c, "ada"), ["Ada Lovelace"]);
    }
}
