//! Runs a query through every provider and ranks the merged results.

use crate::frecency::Frecency;
use crate::providers::{Item, Kind, Outcome, Provider};

/// Rows kept for the list; nobody scrolls past this in a launcher.
const MAX_RESULTS: usize = 50;

pub struct Engine {
    providers: Vec<Box<dyn Provider + Send>>,
    frecency: Frecency,
}

impl Engine {
    pub fn new(providers: Vec<Box<dyn Provider + Send>>, frecency: Frecency) -> Engine {
        Engine { providers, frecency }
    }

    pub fn add(&mut self, provider: Box<dyn Provider + Send>) {
        self.providers.push(provider);
    }

    /// Ranked results: a quick answer first when the query is one, then
    /// everything else by match score plus frecency.
    pub fn search(&mut self, query: &str, now: u64) -> Vec<Item> {
        let mut items: Vec<Item> = self.providers.iter_mut().flat_map(|p| p.query(query)).collect();
        for item in &mut items {
            item.score = item.score.saturating_add(self.frecency.boost(&item.key, now));
        }
        items.sort_by(|a, b| {
            let answer = |i: &Item| i.kind == Kind::Answer;
            answer(b).cmp(&answer(a)).then(b.score.cmp(&a.score)).then(a.title.cmp(&b.title))
        });
        items.truncate(MAX_RESULTS);
        items
    }

    /// What Enter does with `item`; records the pick for ranking.
    pub fn activate(&mut self, item: &Item, now: u64) -> Outcome {
        let outcome = self
            .providers
            .iter()
            .find(|p| p.id() == item.provider)
            .map_or(Outcome::Nothing, |p| p.activate(item));
        if outcome != Outcome::Nothing && item.kind != Kind::Answer {
            self.frecency.record(&item.key, now);
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ProviderId;

    /// A provider returning fixed items whose title contains the query.
    struct Fixed(ProviderId, Vec<(&'static str, u32, Kind)>);
    impl Provider for Fixed {
        fn id(&self) -> ProviderId {
            self.0
        }
        fn query(&mut self, q: &str) -> Vec<Item> {
            self.1
                .iter()
                .filter(|(t, _, _)| t.to_lowercase().contains(&q.to_lowercase()))
                .map(|&(t, score, kind)| Item {
                    provider: self.0,
                    key: format!("k:{t}"),
                    title: t.to_string(),
                    subtitle: None,
                    icon: None,
                    score,
                    kind,
                })
                .collect()
        }
        fn activate(&self, item: &Item) -> Outcome {
            Outcome::Copy(item.title.clone())
        }
    }

    const NOW: u64 = 1_797_566_400;

    fn titles(e: &mut Engine, q: &str) -> Vec<String> {
        e.search(q, NOW).into_iter().map(|i| i.title).collect()
    }

    #[test]
    fn an_answer_ranks_above_a_better_scored_match() {
        let mut e = Engine::new(
            vec![
                Box::new(Fixed(ProviderId::Apps, vec![("Calculator 2", 5000, Kind::App)])),
                Box::new(Fixed(ProviderId::Answers, vec![("2", 1, Kind::Answer)])),
            ],
            Frecency::default(),
        );
        assert_eq!(titles(&mut e, "2"), vec!["2", "Calculator 2"]);
    }

    #[test]
    fn picking_an_item_lifts_it_over_an_equal_match() {
        let mut e = Engine::new(
            vec![Box::new(Fixed(ProviderId::Apps, vec![("Fire A", 100, Kind::App), ("Fire B", 100, Kind::App)]))],
            Frecency::default(),
        );
        assert_eq!(titles(&mut e, "fire"), vec!["Fire A", "Fire B"]);
        let b = e.search("fire", NOW).into_iter().find(|i| i.title == "Fire B").unwrap();
        assert_eq!(e.activate(&b, NOW), Outcome::Copy("Fire B".into()));
        assert_eq!(titles(&mut e, "fire"), vec!["Fire B", "Fire A"]);
    }

    #[test]
    fn frecency_does_not_lift_a_fuzzy_match_over_a_prefix_match() {
        // Apps score a name-prefix match about 1000 above a fuzzy one.
        let mut e = Engine::new(
            vec![Box::new(Fixed(ProviderId::Apps, vec![("Firefox", 1200, Kind::App), ("Fire-ish", 150, Kind::App)]))],
            Frecency::default(),
        );
        let fuzzy = e.search("fire", NOW).into_iter().find(|i| i.title == "Fire-ish").unwrap();
        for _ in 0..100 {
            e.activate(&fuzzy, NOW);
        }
        assert_eq!(titles(&mut e, "fire")[0], "Firefox");
    }

    #[test]
    fn results_are_capped() {
        let many: Vec<(&'static str, u32, Kind)> =
            (0..80).map(|i| (&*Box::leak(format!("x{i}").into_boxed_str()), i, Kind::App)).collect();
        let mut e = Engine::new(vec![Box::new(Fixed(ProviderId::Apps, many))], Frecency::default());
        assert_eq!(e.search("x", NOW).len(), MAX_RESULTS);
    }
}
