//! What the launcher window shows, as pure functions: which section each row
//! belongs to, the order the sections appear in, what Enter will do, and how
//! tall the panel is. The view draws exactly these sizes, so the surface can be
//! resized to the content before the content is drawn.

use crate::providers::{Item, Kind};

/// Logical pixels. Every drawn row has a fixed height so the panel's height
/// is known from the rows alone.
pub const PANEL_WIDTH: u32 = 760;
/// Transparent border around the panel; the drop shadow is drawn into it.
pub const SHADOW_PAD: u32 = 40;
pub const FIELD_HEIGHT: u32 = 60;
pub const CHIPS_HEIGHT: u32 = 40;
pub const SEPARATOR_HEIGHT: u32 = 1;
/// Space above and below the list, inside the panel.
pub const LIST_PAD_TOP: u32 = 6;
pub const LIST_PAD_BOTTOM: u32 = 8;
pub const ROW_HEIGHT: u32 = 46;
pub const HEADER_HEIGHT: u32 = 28;
pub const CARD_HEIGHT: u32 = 128;
/// Sextant's own corner radii, independent of the theme's.
pub const PANEL_RADIUS: f32 = 14.0;
pub const ROW_RADIUS: f32 = 8.0;
/// Larger than any chip is tall: fully rounded ends.
pub const PILL_RADIUS: f32 = 100.0;
/// The list never grows past this; it scrolls instead.
pub const LIST_MAX: u32 = 416;
/// The AI answer takes the panel's full height.
pub const AI_LIST_HEIGHT: u32 = LIST_MAX;
/// Horizontal padding of the search field's row.
pub const FIELD_PAD_X: u16 = 18;
/// Padding left and right of the text inside the search input.
pub const INPUT_PAD_X: u16 = 8;
pub const SEARCH_GLYPH_SIZE: u16 = 18;
pub const SEARCH_GLYPH_PAD: u16 = 8;
/// Gap between mode chips, and between a chip's label and its key.
pub const CHIP_GAP: u16 = 6;
pub const CHIP_INNER_GAP: u16 = 4;
pub const CHIP_PAD_Y: u16 = 3;
pub const CHIP_PAD_X: u16 = 10;
pub const CHIPS_PAD_X: u16 = 16;
/// Space left and right of the list, inside the panel.
pub const LIST_PAD_X: u16 = 8;
pub const HEADER_PAD_X: u16 = 12;
pub const HEADER_PAD_BOTTOM: u16 = 4;
/// Gap between a row's icon and its text.
pub const ROW_GAP: u16 = 12;
pub const ROW_PAD_LEFT: u16 = 9;
pub const ROW_PAD_RIGHT: u16 = 12;
pub const CARD_PAD_X: u16 = 20;
pub const CARD_PAD_Y: u16 = 14;
/// Space above and below the card inside its fixed height.
pub const CARD_MARGIN_Y: u16 = 4;
pub const CARD_LINE_GAP: u16 = 2;
/// The answer card's corner radius, a little inside the panel's.
pub const CARD_RADIUS: f32 = PANEL_RADIUS - 2.0;
/// Horizontal padding of the AI answer panel.
pub const AI_PAD_X: u16 = 16;
/// The answer value's size, and the smallest it shrinks to.
pub const ANSWER_SIZE: f32 = 34.0;
pub const ANSWER_SIZE_MIN: f32 = 14.0;
/// Characters of the answer value that fit the card at `ANSWER_SIZE`.
pub const ANSWER_FIT_CHARS: usize = 34;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Apps,
    Windows,
    Actions,
    Files,
    Clipboard,
    People,
    Events,
    Web,
}

impl Section {
    pub fn label(self) -> &'static str {
        match self {
            Section::Apps => "Apps",
            Section::Windows => "Windows",
            Section::Actions => "Actions",
            Section::Files => "Files",
            Section::Clipboard => "Clipboard",
            Section::People => "People",
            Section::Events => "Events",
            Section::Web => "Web",
        }
    }
}

/// The section a row is listed under; answers stand alone, as a card.
pub fn section(kind: Kind) -> Option<Section> {
    match kind {
        Kind::App => Some(Section::Apps),
        Kind::Answer => None,
        Kind::Window => Some(Section::Windows),
        Kind::Action => Some(Section::Actions),
        Kind::File | Kind::Path => Some(Section::Files),
        Kind::Clip => Some(Section::Clipboard),
        Kind::Contact => Some(Section::People),
        Kind::Event => Some(Section::Events),
        Kind::Ask | Kind::Web => Some(Section::Web),
    }
}

/// Groups ranked rows by section. Groups come in the order of their
/// best-ranked row; rows keep their rank order inside a group.
pub fn group(items: Vec<Item>) -> Vec<Item> {
    let mut groups: Vec<(Option<Section>, Vec<Item>)> = Vec::new();
    for item in items {
        let s = section(item.kind);
        match groups.iter_mut().find(|(g, _)| *g == s) {
            Some((_, rows)) => rows.push(item),
            None => groups.push((s, vec![item])),
        }
    }
    groups.into_iter().flat_map(|(_, rows)| rows).collect()
}

/// What Enter does with a row, for the hint at its right edge. None for rows
/// Enter does nothing on.
pub fn enter_hint(item: &Item) -> Option<&'static str> {
    if item.key.starts_with("hint:") && item.key != crate::accounts::SIGN_IN_KEY {
        return None;
    }
    Some(match item.kind {
        Kind::App | Kind::File | Kind::Path | Kind::Event => "Open",
        Kind::Answer | Kind::Clip | Kind::Contact => "Copy",
        Kind::Window => "Switch",
        Kind::Action => "Run",
        Kind::Web => "Search",
        Kind::Ask => "Ask",
    })
}

/// Text size for an answer value of `chars` characters: full size while it
/// fits the card's width, smaller for longer values, never below the minimum.
pub fn answer_size(chars: usize) -> f32 {
    if chars <= ANSWER_FIT_CHARS {
        return ANSWER_SIZE;
    }
    (ANSWER_SIZE * ANSWER_FIT_CHARS as f32 / chars as f32).max(ANSWER_SIZE_MIN)
}

/// The subtitle of a Web or Ask row. An Ask row says nothing has been sent.
pub fn web_subtitle(kind: Kind, quoted: &str) -> String {
    match kind {
        Kind::Ask => format!("{quoted} · sent only when you press Enter"),
        _ => quoted.to_string(),
    }
}

/// A Web or Ask row's title split into a short title and the quoted query:
/// `Search Google for “fire”` becomes `Search Google` and `“fire”`.
pub fn short_web(title: &str) -> Option<(&str, &str)> {
    let at = title.find('“')?;
    let head = title[..at].trim_end();
    let head = head
        .strip_suffix(':')
        .or_else(|| head.strip_suffix(" for"))
        .unwrap_or(head)
        .trim_end();
    (!head.is_empty()).then(|| (head, &title[at..]))
}

/// Where a conversion's question ends: " in ", " to " or " as ".
fn connector(query: &str) -> Option<usize> {
    let lower = query.to_ascii_lowercase();
    [" in ", " to ", " as "]
        .iter()
        .filter_map(|c| lower.find(c))
        .min()
}

/// The line above an answer's value: the question's left side, as in
/// `5 miles =` for `5 miles in km`.
pub fn question_lead(query: &str) -> String {
    let query = query.trim();
    let left = connector(query).map_or(query, |at| query[..at].trim_end());
    format!("{left} =")
}

/// What kind of answer a query without a detail line gets.
pub fn answer_label(query: &str) -> &'static str {
    if connector(query).is_some() {
        "Unit conversion"
    } else {
        "Calculation"
    }
}

/// One line of the list as drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    Header(Section),
    /// Index into the results.
    Row(usize),
}

/// The list's lines for grouped rows: a header where the section changes.
pub fn entries(items: &[Item]) -> Vec<Entry> {
    let mut out = Vec::with_capacity(items.len() + 4);
    let mut last = None;
    for (i, item) in items.iter().enumerate() {
        let s = section(item.kind);
        if s != last {
            if let Some(s) = s {
                out.push(Entry::Header(s));
            }
            last = s;
        }
        out.push(Entry::Row(i));
    }
    out
}

pub fn entry_height(items: &[Item], entry: Entry) -> u32 {
    match entry {
        Entry::Header(_) => HEADER_HEIGHT,
        Entry::Row(i) if items[i].kind == Kind::Answer => CARD_HEIGHT,
        Entry::Row(_) => ROW_HEIGHT,
    }
}

/// Height of the list area: all the lines, up to [`LIST_MAX`].
pub fn list_height(heights: &[u32]) -> u32 {
    heights.iter().sum::<u32>().min(LIST_MAX)
}

/// How many rows (not headers) are drawn whole from line `top` within `avail`
/// pixels; at least one, so a page key always moves.
pub fn rows_in_view(entries: &[Entry], heights: &[u32], top: usize, avail: u32) -> usize {
    let mut used = 0;
    let mut rows = 0;
    for (entry, h) in entries.iter().zip(heights).skip(top) {
        if used + h > avail {
            break;
        }
        used += h;
        if matches!(entry, Entry::Row(_)) {
            rows += 1;
        }
    }
    rows.max(1)
}

/// The panel's height for a list area of `list` pixels (0 for no rows).
pub fn panel_height(list: u32) -> u32 {
    let chrome = FIELD_HEIGHT + CHIPS_HEIGHT;
    if list == 0 {
        chrome
    } else {
        chrome + SEPARATOR_HEIGHT + LIST_PAD_TOP + list + LIST_PAD_BOTTOM
    }
}

/// The layer surface's height: the panel and its shadow border.
pub fn surface_height(panel: u32) -> u32 {
    panel + 2 * SHADOW_PAD
}

/// The first line to draw so that lines `first..=last` are fully inside
/// `avail` pixels, moving `top` as little as possible.
pub fn keep_visible(heights: &[u32], top: usize, first: usize, last: usize, avail: u32) -> usize {
    if first < top {
        return first;
    }
    let mut top = top;
    while top < first && heights[top..=last].iter().sum::<u32>() > avail {
        top += 1;
    }
    top
}

/// The line of `entries` holding results row `row`.
pub fn entry_of_row(entries: &[Entry], row: usize) -> Option<usize> {
    entries.iter().position(|e| *e == Entry::Row(row))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ProviderId;

    fn item(kind: Kind, title: &str) -> Item {
        Item {
            provider: ProviderId::Web,
            key: title.to_string(),
            title: title.to_string(),
            subtitle: None,
            icon: None,
            score: 0,
            kind,
        }
    }

    fn titles(items: &[Item]) -> Vec<&str> {
        items.iter().map(|i| i.title.as_str()).collect()
    }

    #[test]
    fn groups_follow_their_best_row_and_keep_rank_order_inside() {
        let ranked = vec![
            item(Kind::App, "a1"),
            item(Kind::File, "f1"),
            item(Kind::App, "a2"),
            item(Kind::Ask, "ask"),
            item(Kind::File, "f2"),
            item(Kind::Web, "web"),
        ];
        let grouped = group(ranked);
        assert_eq!(titles(&grouped), ["a1", "a2", "f1", "f2", "ask", "web"]);
    }

    #[test]
    fn ask_and_web_share_one_group_placed_by_the_better_of_the_two() {
        let grouped = group(vec![
            item(Kind::Clip, "c"),
            item(Kind::Web, "web"),
            item(Kind::App, "a"),
            item(Kind::Ask, "ask"),
        ]);
        assert_eq!(titles(&grouped), ["c", "web", "ask", "a"]);
    }

    #[test]
    fn answers_get_no_header_and_stay_first() {
        let grouped = group(vec![item(Kind::Answer, "8 km"), item(Kind::Web, "web")]);
        let lines = entries(&grouped);
        assert_eq!(
            lines,
            [Entry::Row(0), Entry::Header(Section::Web), Entry::Row(1)]
        );
    }

    #[test]
    fn a_header_comes_before_each_new_section() {
        let rows = vec![
            item(Kind::App, "a1"),
            item(Kind::App, "a2"),
            item(Kind::Contact, "p"),
            item(Kind::Event, "e"),
        ];
        assert_eq!(
            entries(&rows),
            [
                Entry::Header(Section::Apps),
                Entry::Row(0),
                Entry::Row(1),
                Entry::Header(Section::People),
                Entry::Row(2),
                Entry::Header(Section::Events),
                Entry::Row(3),
            ]
        );
    }

    #[test]
    fn web_and_ask_titles_split_into_name_and_quoted_query() {
        assert_eq!(
            short_web("Ask Claude: “what is a sextant”"),
            Some(("Ask Claude", "“what is a sextant”"))
        );
        assert_eq!(
            short_web("Search Google for “rust lifetimes”"),
            Some(("Search Google", "“rust lifetimes”"))
        );
        assert_eq!(short_web("Open example.com"), None);
        assert_eq!(short_web("“quoted first”"), None);
    }

    #[test]
    fn a_page_is_the_rows_that_fit_without_the_headers() {
        let entries = [
            Entry::Header(Section::Apps),
            Entry::Row(0),
            Entry::Row(1),
            Entry::Header(Section::Files),
            Entry::Row(2),
            Entry::Row(3),
        ];
        let heights = [
            HEADER_HEIGHT,
            ROW_HEIGHT,
            ROW_HEIGHT,
            HEADER_HEIGHT,
            ROW_HEIGHT,
            ROW_HEIGHT,
        ];
        let all = heights.iter().sum();
        assert_eq!(rows_in_view(&entries, &heights, 0, all), 4);
        assert_eq!(
            rows_in_view(&entries, &heights, 0, HEADER_HEIGHT + 2 * ROW_HEIGHT),
            2
        );
        assert_eq!(rows_in_view(&entries, &heights, 0, 5), 1);
    }

    #[test]
    fn long_answers_shrink_to_fit_the_card() {
        assert_eq!(answer_size(5), ANSWER_SIZE);
        assert_eq!(answer_size(ANSWER_FIT_CHARS), ANSWER_SIZE);
        assert!(answer_size(61) < ANSWER_SIZE);
        assert!(answer_size(61) >= ANSWER_SIZE_MIN);
        assert_eq!(answer_size(10_000), ANSWER_SIZE_MIN);
    }

    #[test]
    fn an_ask_row_says_nothing_is_sent_yet() {
        assert_eq!(
            web_subtitle(Kind::Ask, "“tips”"),
            "“tips” · sent only when you press Enter"
        );
        assert_eq!(web_subtitle(Kind::Web, "“tips”"), "“tips”");
    }

    #[test]
    fn the_question_lead_is_the_left_side_of_a_conversion() {
        assert_eq!(question_lead("5 miles in km"), "5 miles =");
        assert_eq!(question_lead("100 USD TO eur"), "100 USD =");
        assert_eq!(question_lead(" 12*34 "), "12*34 =");
        assert_eq!(answer_label("5 miles in km"), "Unit conversion");
        assert_eq!(answer_label("12*34"), "Calculation");
        assert_eq!(question_lead("5 miles as km"), "5 miles =");
        assert_eq!(answer_label("5 miles as km"), "Unit conversion");
    }

    #[test]
    fn enter_hints_name_what_enter_does() {
        let hint = |k| enter_hint(&item(k, "x"));
        assert_eq!(hint(Kind::App), Some("Open"));
        assert_eq!(hint(Kind::File), Some("Open"));
        assert_eq!(hint(Kind::Answer), Some("Copy"));
        assert_eq!(hint(Kind::Clip), Some("Copy"));
        assert_eq!(hint(Kind::Window), Some("Switch"));
        assert_eq!(hint(Kind::Action), Some("Run"));
        assert_eq!(hint(Kind::Web), Some("Search"));
        assert_eq!(hint(Kind::Ask), Some("Ask"));
    }

    #[test]
    fn rows_enter_does_nothing_on_have_no_hint_but_the_sign_in_row_does() {
        let mut super_hint = item(Kind::Action, "Super");
        super_hint.key = "hint:super".to_string();
        assert_eq!(enter_hint(&super_hint), None);
        let mut sign_in = item(Kind::Action, "Sign in");
        sign_in.key = crate::accounts::SIGN_IN_KEY.to_string();
        assert_eq!(enter_hint(&sign_in), Some("Run"));
    }

    #[test]
    fn panel_height_follows_the_list_up_to_the_cap() {
        // No rows: field and chips only.
        assert_eq!(panel_height(0), 100);
        // Three rows: chrome 100 + separator 1 + pads 6 + 8 + three rows.
        let rows = 3 * ROW_HEIGHT;
        assert_eq!(panel_height(list_height(&[ROW_HEIGHT; 3])), 115 + rows);
        // Many rows stop at the cap.
        assert_eq!(list_height(&[ROW_HEIGHT; 30]), 416);
        assert_eq!(panel_height(416), 531);
        assert_eq!(surface_height(259), 339);
    }

    #[test]
    fn scrolling_keeps_the_target_lines_in_view() {
        let h = [28, 48, 48, 48, 28, 48, 48];
        // Lines 0..=3 are 172 px and fit exactly: stays put.
        assert_eq!(keep_visible(&h, 0, 3, 3, 172), 0);
        // One pixel less and line 0 scrolls away.
        assert_eq!(keep_visible(&h, 0, 3, 3, 171), 1);
        // Line 6 needs lines 4..=6 (124 px) to fit in 150.
        assert_eq!(keep_visible(&h, 0, 6, 6, 150), 4);
        // Moving up past the top pulls the top back.
        assert_eq!(keep_visible(&h, 5, 4, 4, 150), 4);
        // A header (4) and its row (5) must both be in view with row 6 below.
        assert_eq!(keep_visible(&h, 0, 4, 5, 76), 4);
    }
}
