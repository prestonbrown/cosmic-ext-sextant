//! Fuzzy matching shared by every provider that matches names, so all of them
//! agree on what counts as a match and how a name match outranks the rest.

use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

/// How close to an exact match a fuzzy match must score, in percent. Typos
/// ("firfox") score 85% or more; letters scattered across a long name
/// ("fire" in "LibreOffice Impress") 60% or less.
const FLOOR_PERCENT: u32 = 75;
/// Added when a name starts with the query: a prefix match beats any fuzzy one.
pub const PREFIX_BONUS: u32 = 1000;

pub struct Fuzzy {
    matcher: Matcher,
    buf: Vec<char>,
}

/// A query parsed once per keystroke and matched against many texts.
pub struct Prepared {
    pattern: Pattern,
    lower: String,
    floor: u32,
}

impl Prepared {
    /// The query in lower case.
    pub fn lower(&self) -> &str {
        &self.lower
    }
}

impl Default for Fuzzy {
    fn default() -> Fuzzy {
        Fuzzy {
            matcher: Matcher::new(Config::DEFAULT),
            buf: Vec::new(),
        }
    }
}

impl Fuzzy {
    /// None for a query with nothing to match.
    pub fn prepare(&mut self, query: &str) -> Option<Prepared> {
        let query = query.trim();
        if query.is_empty() {
            return None;
        }
        // Plain fuzzy words: `$`, `!`, `^` and `'` are text people type ("$100"),
        // not nucleo's pattern syntax.
        let pattern = Pattern::new(
            query,
            CaseMatching::Ignore,
            Normalization::Smart,
            AtomKind::Fuzzy,
        );
        // The query matched against itself is the best score possible.
        let perfect = pattern
            .score(Utf32Str::new(query, &mut self.buf), &mut self.matcher)
            .unwrap_or(0);
        if perfect == 0 {
            return None;
        }
        Some(Prepared {
            pattern,
            lower: query.to_lowercase(),
            floor: perfect * FLOOR_PERCENT / 100,
        })
    }

    /// The match score of `text`, or None when it doesn't match well enough.
    pub fn score(&mut self, q: &Prepared, text: &str) -> Option<u32> {
        let s = q
            .pattern
            .score(Utf32Str::new(text, &mut self.buf), &mut self.matcher)?;
        (s >= q.floor).then_some(s)
    }

    /// Like [`score`](Self::score) for an item's own name: counts double, plus
    /// [`PREFIX_BONUS`] when the name starts with the query.
    pub fn name_score(&mut self, q: &Prepared, name: &str) -> Option<u32> {
        let s = self.score(q, name)?;
        let prefix = if name.to_lowercase().starts_with(&q.lower) {
            PREFIX_BONUS
        } else {
            0
        };
        Some(s * 2 + prefix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pattern_syntax_characters_are_plain_text() {
        let mut f = Fuzzy::default();
        for q in ["$", "!", "^", "'", "!fire", "$100"] {
            let p = f.prepare(q);
            let hit = p.as_ref().and_then(|p| f.score(p, "Firefox"));
            assert!(hit.is_none(), "{q:?} matched Firefox");
        }
        let p = f.prepare("$").unwrap();
        assert!(f.score(&p, "Pay $5").is_some());
    }

    #[test]
    fn a_name_prefix_gets_the_bonus() {
        let mut f = Fuzzy::default();
        let p = f.prepare("fire").unwrap();
        let prefix = f.name_score(&p, "Firefox").unwrap();
        let inside = f.name_score(&p, "Open Firefox").unwrap();
        assert!(prefix >= inside + PREFIX_BONUS);
    }
}
