//! What the preview pane shows and whether a late worker result still
//! belongs to it. Pure state, so the decisions test without a display.

use crate::providers::{Item, Preview};
use crate::thumb_image::PanePicture;

/// Body lines and facts a worker found for one fill.
pub type Extra = (Vec<String>, Vec<(String, String)>);

/// The pane as last filled: the row it is for (kept, so the pane can be drawn
/// after the row has left the results), what its provider said, and what a
/// worker added.
struct Filled {
    item: Item,
    base: Preview,
    shown: Preview,
    generation: u64,
}

/// The pane's content and the fill it came from. Every fill and every reset
/// takes a new generation; a worker result carries the generation of the fill
/// that started it and is dropped unless that fill is still the one shown.
#[derive(Default)]
pub struct PaneSlot {
    filled: Option<Filled>,
    generation: u64,
}

impl PaneSlot {
    /// Empties the pane (the launcher was shown again) and orphans every
    /// worker still running for an earlier fill.
    pub fn reset(&mut self) {
        self.filled = None;
        self.generation += 1;
    }

    /// Whether the pane shows something other than the `selected` row as it is
    /// now: another row, or the same row whose title or subtitle changed (a
    /// pinned clip, a window that renamed itself).
    pub fn stale(&self, selected: Option<&Item>) -> bool {
        let shown = self.filled.as_ref().map(|f| &f.item);
        match (selected, shown) {
            (None, None) => false,
            (Some(s), Some(f)) => s.key != f.key || s.title != f.title || s.subtitle != f.subtitle,
            _ => true,
        }
    }

    /// Shows `item` with its provider's `preview`; returns the generation a
    /// worker for this fill must carry.
    pub fn fill(&mut self, item: Item, preview: Preview) -> u64 {
        self.generation += 1;
        self.filled = Some(Filled {
            item,
            shown: preview.clone(),
            base: preview,
            generation: self.generation,
        });
        self.generation
    }

    /// Takes a worker's lines for the row keyed `key` from fill `generation`.
    /// They replace any earlier worker lines. False when the pane has moved on.
    pub fn accept(&mut self, key: &str, generation: u64, (body, facts): Extra) -> bool {
        let Some(f) = self
            .filled
            .as_mut()
            .filter(|f| f.generation == generation && f.item.key == key)
        else {
            return false;
        };
        f.shown = f.base.clone();
        f.shown.body.extend(body);
        f.shown.facts.extend(facts);
        true
    }

    /// Takes a thumbnail for the row keyed `key`. False when the pane shows another row,
    /// or none. It survives later worker results for the same fill.
    /// A sharper copy of the picture that is shown is drawn at exactly the same size: rounding
    /// can make the two differ by a pixel.
    pub fn accept_thumbnail(&mut self, key: &str, mut thumbnail: PanePicture) -> bool {
        let Some(f) = self.filled.as_mut().filter(|f| f.item.key == key) else {
            return false;
        };
        let near = |a: u32, b: u32| a.abs_diff(b) <= 2;
        if let Some(shown) = &f.shown.thumbnail
            && near(shown.size.0, thumbnail.size.0)
            && near(shown.size.1, thumbnail.size.1)
        {
            thumbnail.size = shown.size;
        }
        f.base.thumbnail = Some(thumbnail.clone());
        f.shown.thumbnail = Some(thumbnail);
        true
    }

    /// Takes the picture a worker made for the row keyed `key` from fill `generation`;
    /// `None` is a stored image that could not be read, which leaves the pane text-only.
    /// False when the pane has moved on.
    pub fn accept_picture(
        &mut self,
        key: &str,
        generation: u64,
        picture: Option<PanePicture>,
    ) -> bool {
        let Some(f) = self
            .filled
            .as_mut()
            .filter(|f| f.generation == generation && f.item.key == key)
        else {
            return false;
        };
        match picture {
            Some(h) => {
                f.base.thumbnail = Some(h.clone());
                f.shown.thumbnail = Some(h);
            }
            None => {
                f.base.picture_source = None;
                f.shown.picture_source = None;
            }
        }
        true
    }

    /// The generation of the fill that shows the row keyed `key`, if it is the one shown.
    pub fn generation_of(&self, key: &str) -> Option<u64> {
        self.filled
            .as_ref()
            .filter(|f| f.item.key == key)
            .map(|f| f.generation)
    }

    /// The row the pane shows and its content.
    pub fn shown(&self) -> Option<(&Item, &Preview)> {
        self.filled.as_ref().map(|f| (&f.item, &f.shown))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{Kind, ProviderId};
    use cosmic::widget::image::Handle;

    fn item(key: &str) -> Item {
        Item {
            provider: ProviderId::Files,
            key: key.to_string(),
            title: key.to_string(),
            subtitle: None,
            icon: None,
            score: 0,
            kind: Kind::File,
        }
    }

    fn picture(size: (u32, u32)) -> PanePicture {
        PanePicture {
            handle: Handle::from_rgba(1, 1, vec![1, 2, 3, 4]),
            size,
        }
    }

    fn size(bytes: &str) -> Extra {
        (Vec::new(), vec![("Size".to_string(), bytes.to_string())])
    }

    fn facts(slot: &PaneSlot) -> Vec<String> {
        let (_, p) = slot.shown().unwrap();
        p.facts.iter().map(|(_, v)| v.clone()).collect()
    }

    #[test]
    fn a_worker_from_an_earlier_fill_of_the_same_row_is_dropped() {
        let mut slot = PaneSlot::default();
        // Select A, move away to B and back to A before A's first stat returns.
        let first = slot.fill(item("/a"), Preview::default());
        slot.fill(item("/b"), Preview::default());
        let second = slot.fill(item("/a"), Preview::default());
        assert!(!slot.accept("/a", first, size("5 B")));
        assert!(slot.accept("/a", second, size("5 B")));
        assert_eq!(facts(&slot), ["5 B"]);
    }

    #[test]
    fn a_thumbnail_is_kept_for_its_row_and_survives_the_metadata_that_follows() {
        let mut slot = PaneSlot::default();
        let g = slot.fill(item("/a"), Preview::default());
        let thumb = picture((10, 10));
        assert!(!slot.accept_thumbnail("/b", thumb.clone()));
        assert!(slot.shown().unwrap().1.thumbnail.is_none());
        assert!(slot.accept_thumbnail("/a", thumb.clone()));
        assert!(slot.accept("/a", g, size("5 B")));
        assert_eq!(slot.shown().unwrap().1.thumbnail, Some(thumb.clone()));
        // A new fill starts without it; an emptied pane takes none.
        slot.fill(item("/b"), Preview::default());
        assert!(slot.shown().unwrap().1.thumbnail.is_none());
        slot.reset();
        assert!(!slot.accept_thumbnail("/b", thumb));
    }

    #[test]
    fn a_sharper_picture_takes_the_size_of_the_one_it_replaces() {
        let mut slot = PaneSlot::default();
        slot.fill(item("/a"), Preview::default());
        let shown = |slot: &PaneSlot| slot.shown().unwrap().1.thumbnail.clone().unwrap();
        slot.accept_thumbnail("/a", picture((254, 170)));
        let sharp = picture((255, 170));
        slot.accept_thumbnail("/a", sharp.clone());
        assert_eq!(shown(&slot).size, (254, 170));
        assert_eq!(shown(&slot).handle, sharp.handle);
        // Another picture: the file was changed meanwhile.
        slot.accept_thumbnail("/a", picture((120, 170)));
        assert_eq!(shown(&slot).size, (120, 170));
    }

    #[test]
    fn a_late_picture_from_an_older_fill_or_for_another_row_is_dropped() {
        let mut slot = PaneSlot::default();
        let pic = picture((10, 10));
        let first = slot.fill(item("clip:1"), Preview::default());
        let second = slot.fill(item("clip:2"), Preview::default());
        assert!(!slot.accept_picture("clip:1", first, Some(pic.clone())));
        assert!(!slot.accept_picture("clip:1", second, Some(pic.clone())));
        assert!(!slot.accept_picture("clip:2", first, Some(pic.clone())));
        assert!(slot.shown().unwrap().1.thumbnail.is_none());
        assert!(slot.accept_picture("clip:2", second, Some(pic.clone())));
        assert_eq!(slot.shown().unwrap().1.thumbnail, Some(pic));
    }

    #[test]
    fn only_the_row_the_pane_shows_has_a_fill_generation() {
        let mut slot = PaneSlot::default();
        assert_eq!(slot.generation_of("clip:1"), None);
        let g = slot.fill(item("clip:1"), Preview::default());
        assert_eq!(slot.generation_of("clip:1"), Some(g));
        assert_eq!(slot.generation_of("clip:2"), None);
        let g2 = slot.fill(item("clip:2"), Preview::default());
        assert_eq!(slot.generation_of("clip:1"), None);
        assert_eq!(slot.generation_of("clip:2"), Some(g2));
    }

    #[test]
    fn an_unreadable_image_leaves_the_pane_without_a_picture_or_its_box() {
        let mut slot = PaneSlot::default();
        let base = Preview {
            picture_source: Some("/store/1.blob".into()),
            ..Preview::default()
        };
        let g = slot.fill(item("clip:1"), base);
        assert!(slot.shown().unwrap().1.picture_source.is_some());
        assert!(slot.accept_picture("clip:1", g, None));
        let shown = slot.shown().unwrap().1;
        assert!(shown.picture_source.is_none() && shown.thumbnail.is_none());
        // A worker result for the same fill keeps it that way.
        slot.accept("clip:1", g, size("5 B"));
        assert!(slot.shown().unwrap().1.picture_source.is_none());
    }

    #[test]
    fn a_result_for_another_row_is_dropped() {
        let mut slot = PaneSlot::default();
        let g = slot.fill(item("/a"), Preview::default());
        assert!(!slot.accept("/b", g, size("5 B")));
        assert!(facts(&slot).is_empty());
    }

    #[test]
    fn a_second_result_for_the_same_fill_replaces_the_first() {
        let mut slot = PaneSlot::default();
        let base = Preview {
            facts: vec![("Opened".to_string(), "once".to_string())],
            ..Preview::default()
        };
        let g = slot.fill(item("/a"), base);
        slot.accept("/a", g, size("5 B"));
        slot.accept("/a", g, size("6 B"));
        assert_eq!(facts(&slot), ["once", "6 B"]);
    }

    #[test]
    fn showing_the_launcher_again_empties_the_pane_and_orphans_running_workers() {
        let mut slot = PaneSlot::default();
        let g = slot.fill(item("/a"), Preview::default());
        slot.reset();
        assert!(slot.shown().is_none());
        assert!(slot.stale(Some(&item("/a"))));
        assert!(!slot.accept("/a", g, size("5 B")));
        // The same row filled again after the show takes a new generation.
        let again = slot.fill(item("/a"), Preview::default());
        assert_ne!(again, g);
        assert!(!slot.accept("/a", g, size("5 B")));
    }

    #[test]
    fn the_pane_is_stale_until_filled_for_the_selected_row_and_keeps_its_row() {
        let mut slot = PaneSlot::default();
        assert!(slot.stale(Some(&item("/a"))));
        assert!(!slot.stale(None));
        slot.fill(item("/a"), Preview::default());
        assert!(!slot.stale(Some(&item("/a"))));
        assert!(slot.stale(Some(&item("/b"))));
        // The row stays drawable after it left the results.
        assert_eq!(slot.shown().unwrap().0.key, "/a");
    }

    #[test]
    fn the_same_row_with_new_text_is_stale() {
        // Pinning a clip keeps its key and changes its subtitle; a window keeps
        // its key when its title changes.
        let mut slot = PaneSlot::default();
        slot.fill(item("/a"), Preview::default());
        let mut pinned = item("/a");
        pinned.subtitle = Some("Pinned".to_string());
        assert!(slot.stale(Some(&pinned)));
        let mut renamed = item("/a");
        renamed.title = "/a (2)".to_string();
        assert!(slot.stale(Some(&renamed)));
    }
}
