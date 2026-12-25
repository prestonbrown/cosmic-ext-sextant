//! What the compositor is told about the panel inside the launcher's surface.
//!
//! The surface keeps one size while it is open ([`crate::layout::surface_height`]): the toolkit
//! shows a resized surface scaled for a frame or two. The panel is drawn at its top, as tall as
//! its content, and the compositor needs its height for two things: where the surface takes
//! clicks, and where the blur of a frosted theme ends.

#[derive(Debug, Default)]
pub struct PanelArea {
    told: u32,
    configured: bool,
}

impl PanelArea {
    /// A new surface, created with a panel `height` tall.
    pub fn created(&mut self, height: u32) {
        *self = PanelArea {
            told: height,
            configured: false,
        };
    }

    /// The compositor configured the surface. Until then the toolkit may have no rounded
    /// corners object yet, and drops what is said about it.
    pub fn configured(&mut self) {
        self.configured = true;
    }

    /// The height to tell the compositor now that the panel is `height` tall, if any.
    pub fn change(&mut self, height: u32) -> Option<u32> {
        if !self.configured || height == self.told {
            return None;
        }
        self.told = height;
        Some(height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_told_before_the_configure_and_then_the_latest_height_once() {
        let mut area = PanelArea::default();
        area.created(100);
        assert_eq!(area.change(499), None);
        assert_eq!(area.change(531), None);
        area.configured();
        assert_eq!(area.change(531), Some(531));
        assert_eq!(area.change(531), None);
        assert_eq!(area.change(100), Some(100));
    }

    #[test]
    fn a_new_surface_waits_for_its_own_configure() {
        let mut area = PanelArea::default();
        area.created(100);
        area.configured();
        area.created(499);
        assert_eq!(area.change(531), None);
    }
}
