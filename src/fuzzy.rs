//! Fuzzy matching shared by every provider that matches names, so all of them
//! agree on what counts as a match and how a name match outranks the rest.
//!
//! A match is strict (the query's letters in order, close together) or, for
//! names only, by typo: one word of the query is one letter off. Typo matches
//! score 1 to [`TYPO_WHOLE`], below every strict match.

use nucleo_matcher::chars::{normalize, to_lower_case};
use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

/// How close to an exact match a fuzzy match must score, in percent. Typos
/// ("firfox") score 85% or more; letters scattered across a long name
/// ("fire" in "LibreOffice Impress") 60% or less.
const FLOOR_PERCENT: u32 = 75;
/// Added when a name starts with the query: a prefix match beats any fuzzy one.
pub const PREFIX_BONUS: u32 = 1000;
/// What a name matched by typo scores when the word it matched is whole.
pub const TYPO_WHOLE: u32 = 40;
/// And when only the word's beginning was typed.
pub const TYPO_BEGINNING: u32 = 20;
/// The shortest query word forgiven a typo; shorter ones are close to too much.
const TYPO_MIN_CHARS: usize = 4;
/// And the shortest matched against a word's beginning: four letters with one
/// free are too few to tell words apart ("docs" starts like "Document").
const TYPO_MIN_BEGINNING_CHARS: usize = 5;

/// Whether `score` is a typo match's. Zero marks rows that aren't matched at all.
pub fn is_typo(score: u32) -> bool {
    (1..=TYPO_WHOLE).contains(&score)
}

/// [`TYPO_WHOLE`] or [`TYPO_BEGINNING`], whichever band a typo score is in.
pub fn typo_class(score: u32) -> u32 {
    if score > TYPO_BEGINNING {
        TYPO_WHOLE
    } else {
        TYPO_BEGINNING
    }
}

/// Makes the typo scores among `scores`, given best first, fall one step at a
/// time within each class, so that ranking them keeps a provider's own order.
pub fn keep_typo_order<'a>(scores: impl Iterator<Item = &'a mut u32>) {
    let (mut whole, mut beginning) = (0, 0);
    for score in scores.filter(|s| is_typo(**s)) {
        let class = typo_class(*score);
        let place = if class == TYPO_WHOLE {
            &mut whole
        } else {
            &mut beginning
        };
        *score = class - (*place).min(TYPO_BEGINNING - 1);
        *place += 1;
    }
}

/// The words of a query that may hold one typo.
pub struct Typos {
    words: Vec<Word>,
}

struct Word {
    text: String,
    chars: Vec<char>,
    /// No accents typed, so the name's are ignored.
    plain: bool,
}

impl Word {
    /// Numbers, versions and dates are meant as typed.
    fn may_be_wrong(&self) -> bool {
        self.chars.len() >= TYPO_MIN_CHARS && !self.chars.iter().any(|c| c.is_numeric())
    }
}

impl Typos {
    /// None when no word is long enough to forgive. `fold` is the case folding
    /// the names are searched with.
    pub fn new(query: &str, fold: impl Fn(&str) -> String) -> Option<Typos> {
        let words: Vec<Word> = query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(|w| {
                let text = fold(w);
                Word {
                    chars: text.chars().collect(),
                    plain: text.chars().all(|c| normalize(c) == c),
                    text,
                }
            })
            .collect();
        words
            .iter()
            .any(Word::may_be_wrong)
            .then_some(Typos { words })
    }

    /// The words, folded, in the order typed.
    pub fn words(&self) -> impl Iterator<Item = &str> {
        self.words.iter().map(|w| w.text.as_str())
    }

    /// How `name` matches when exactly one query word is a typo and `matches`
    /// says each of the others (by its place in [`words`](Self::words)) is in
    /// it: [`TYPO_WHOLE`], [`TYPO_BEGINNING`] or not at all. `name` gives
    /// the folded name, without accents when asked for the plain one. `buf`
    /// is scratch space.
    pub fn class<'a>(
        &self,
        name: impl Fn(bool) -> &'a str,
        matches: impl Fn(usize) -> bool,
        buf: &mut Vec<char>,
    ) -> Option<u32> {
        let mut wrong = None;
        for (i, w) in self.words.iter().enumerate() {
            if matches(i) {
                continue;
            }
            if wrong.is_some() || !w.may_be_wrong() {
                return None;
            }
            wrong = Some((w, name(w.plain)));
        }
        let (word, name) = wrong?;
        let q = &word.chars;
        let mut best = None;
        for w in name.split(|c: char| !c.is_alphanumeric()) {
            if !w.starts_with([q[0], q[1]]) {
                continue;
            }
            buf.clear();
            // Longer words can only match by their beginning, which this covers.
            buf.extend(w.chars().take(q.len() + 2));
            best = best.max(near(q, buf));
            if best == Some(TYPO_WHOLE) {
                break;
            }
        }
        best
    }
}

/// Whether the typed `q` is one edit from the word `w` or from its beginning.
/// The first letter has to be right, unless the first two are swapped.
fn near(q: &[char], w: &[char]) -> Option<u32> {
    let beginning = (q.len() >= TYPO_MIN_BEGINNING_CHARS).then_some(TYPO_BEGINNING);
    if w.first() != q.first() {
        let swapped = w.len() >= q.len() && w[0] == q[1] && w[1] == q[0] && w[2..q.len()] == q[2..];
        return match swapped {
            true if w.len() == q.len() => Some(TYPO_WHOLE),
            true => beginning,
            false => None,
        };
    }
    if one_edit(q, w) {
        return Some(TYPO_WHOLE);
    }
    // A beginning also needs its second letter, typed there or one late or
    // early: "paint" is not the start of "Printers".
    let second = q.len() > 2 && w.len() > 2 && (w[1] == q[1] || (w[1] == q[2] && w[2] == q[1]));
    (q.len() - 1..=q.len() + 1)
        .any(|n| n < w.len() && one_edit(q, &w[..n]))
        .then_some(beginning.filter(|_| second))
        .flatten()
}

/// At most one letter inserted, deleted or replaced, or two neighbors swapped.
fn one_edit(a: &[char], b: &[char]) -> bool {
    let same = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[same..], &b[same..]);
    match (a, b) {
        ([], rest) | (rest, []) => rest.len() <= 1,
        _ => {
            a[1..] == b[1..]
                || a[1..] == *b
                || *a == b[1..]
                || (a.len() >= 2
                    && b.len() >= 2
                    && a[0] == b[1]
                    && a[1] == b[0]
                    && a[2..] == b[2..])
        }
    }
}

pub struct Fuzzy {
    matcher: Matcher,
    buf: Vec<char>,
}

/// A query parsed once per keystroke and matched against many texts.
pub struct Prepared {
    pattern: Pattern,
    lower: String,
    floor: u32,
    typos: Option<Typos>,
    /// Each typo word on its own, for the words that have to match strictly.
    words: Vec<Prepared>,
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
        let mut prepared = self.strict(query)?;
        let typos = Typos::new(&prepared.lower, |w| {
            w.chars().map(to_lower_case).collect::<String>()
        });
        if let Some(typos) = &typos {
            prepared.words = typos.words().filter_map(|w| self.strict(w)).collect();
        }
        prepared.typos = typos;
        Some(prepared)
    }

    /// `query` parsed for strict matching alone.
    fn strict(&mut self, query: &str) -> Option<Prepared> {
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
            typos: None,
            words: Vec::new(),
        })
    }

    /// The strict match score of `text`, or None when it doesn't match well
    /// enough.
    pub fn score(&mut self, q: &Prepared, text: &str) -> Option<u32> {
        let s = q
            .pattern
            .score(Utf32Str::new(text, &mut self.buf), &mut self.matcher)?;
        (s >= q.floor).then_some(s.max(TYPO_WHOLE + 1))
    }

    /// The typo match of a name: [`TYPO_WHOLE`] or [`TYPO_BEGINNING`].
    pub fn typo_score(&mut self, q: &Prepared, name: &str) -> Option<u32> {
        let typos = q.typos.as_ref()?;
        // Two words that don't match are two typos: most names stop here.
        let mut wrong = None;
        for (i, w) in q.words.iter().enumerate() {
            if self.score(w, name).is_none() && wrong.replace(i).is_some() {
                return None;
            }
        }
        let wrong = wrong?;
        // Folded as the strict match sees it: case always, accents when none
        // were typed.
        let chars: Vec<char> = Utf32Str::new(name, &mut self.buf).chars().collect();
        let accented: String = chars.iter().map(|&c| to_lower_case(c)).collect();
        let plain: String = chars.iter().map(|&c| to_lower_case(normalize(c))).collect();
        typos.class(
            |p| if p { &plain } else { &accented },
            |i| i != wrong,
            &mut self.buf,
        )
    }

    /// Like [`score`](Self::score) for an item's own name: counts double, plus
    /// [`PREFIX_BONUS`] when the name starts with the query. A name that doesn't
    /// match strictly may still match by typo.
    pub fn name_score(&mut self, q: &Prepared, name: &str) -> Option<u32> {
        let Some(s) = self.score(q, name) else {
            return self.typo_score(q, name);
        };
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

    fn name(query: &str, name: &str) -> Option<u32> {
        let mut f = Fuzzy::default();
        let p = f.prepare(query).unwrap();
        f.name_score(&p, name)
    }

    #[test]
    fn one_wrong_letter_of_each_kind_is_forgiven() {
        // Replaced, extra, two swapped, and a swap of the first two.
        for q in ["firefix", "fireffox", "fierfox", "ifrefox", "FIREFIX"] {
            assert_eq!(name(q, "Firefox"), Some(40), "{q}");
        }
    }

    #[test]
    fn one_edit_is_an_insert_delete_replace_or_neighbor_swap() {
        let edit = |a: &str, b: &str| {
            let chars = |s: &str| s.chars().collect::<Vec<_>>();
            one_edit(&chars(a), &chars(b))
        };
        for (a, b) in [
            ("abcd", "abcd"),
            ("abd", "abcd"),
            ("abcd", "abd"),
            ("abc", "abcd"),
            ("abxd", "abcd"),
            ("abdc", "abcd"),
        ] {
            assert!(edit(a, b), "{a} {b}");
        }
        for (a, b) in [("ab", "abcd"), ("axyd", "abcd"), ("adcb", "abcd")] {
            assert!(!edit(a, b), "{a} {b}");
        }
    }

    #[test]
    fn a_typo_in_the_beginning_of_a_word_matches_while_typing() {
        for q in ["firrf", "fierf", "ifref"] {
            assert_eq!(name(q, "Firefox"), Some(20), "{q}");
        }
        assert_eq!(name("frief", "Firefox"), Some(20));
        // A beginning keeps its second letter.
        assert_eq!(name("paint", "Printers"), None);
        assert_eq!(name("paint", "Print"), Some(40));
        // Four letters have to be a whole word.
        assert_eq!(name("docz", "Docs"), Some(40));
        assert_eq!(name("docz", "Document Viewer"), None);
    }

    #[test]
    fn short_words_wrong_first_letters_and_two_typos_find_nothing() {
        assert_eq!(name("fix", "Fox"), None);
        assert_eq!(name("dirt", "Dirk"), Some(40));
        assert_eq!(name("direfox", "Firefox"), None);
        assert_eq!(name("firrfix", "Firefox"), None);
        // One typo in each of two words is two typos.
        // A dropped letter is a strict match, so it isn't the one typo.
        assert_eq!(name("libreofice wroter", "LibreOffice Writer"), Some(40));
        assert_eq!(name("libreoffoce wroter", "LibreOffice Writer"), None);
        assert_eq!(name("libreoffoce writer", "LibreOffice Writer"), Some(40));
        assert_eq!(name("wroter libre", "LibreOffice Writer"), Some(40));
        // Every word has to be there.
        assert_eq!(name("wroter paint", "LibreOffice Writer"), None);
    }

    #[test]
    fn words_with_digits_match_strictly() {
        assert_eq!(name("2027", "Taxes 2026"), None);
        assert_eq!(name("mp3x", "mp3s"), None);
        assert_eq!(name("taxse 2026", "Taxes 2026"), Some(40));
        assert_eq!(name("taxse 2025", "Taxes 2026"), None);
    }

    #[test]
    fn typos_count_characters_and_fold_case_and_accents() {
        // One character, two bytes.
        assert_eq!(name("zürixh", "Zürich"), Some(40));
        assert_eq!(name("zurixh", "Zürich"), Some(40));
        assert_eq!(name("ubersichr", "Übersicht"), Some(40));
        // A typed accent is meant, as in the strict match.
        assert_eq!(name("cafés", "cafe"), None);
        assert_eq!(name("ñand", "nanu"), None);
    }

    #[test]
    fn a_typo_match_scores_below_any_strict_match_and_gets_no_prefix_bonus() {
        assert!(name("firefox", "Firefox").unwrap() > 1000);
        assert!(name("fire", "Open Firefox").unwrap() > 40);
        let mut f = Fuzzy::default();
        let p = f.prepare("firefix").unwrap();
        // Text that isn't a name stays strict.
        assert_eq!(f.score(&p, "Firefox"), None);
    }
}
