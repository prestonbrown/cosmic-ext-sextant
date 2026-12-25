//! The height asked of the compositor for the launcher's surface.
//!
//! Until the compositor has configured a new layer surface, a size change makes the toolkit
//! draw on it, which the protocol forbids: the connection ends, and the service with it. So a
//! change waits, and the height wanted at the configure is asked for once.

#[derive(Debug, Default)]
pub struct SurfaceSize {
    asked: u32,
    configured: bool,
}

impl SurfaceSize {
    /// A new surface, made `height` tall.
    pub fn created(&mut self, height: u32) {
        *self = SurfaceSize {
            asked: height,
            configured: false,
        };
    }

    pub fn configured(&mut self) {
        self.configured = true;
    }

    /// The height to ask for now that `wanted` is what the content needs, if any.
    pub fn resize(&mut self, wanted: u32) -> Option<u32> {
        if !self.configured || wanted == self.asked {
            return None;
        }
        self.asked = wanted;
        Some(wanted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_asked_before_the_configure_and_then_the_latest_height_once() {
        let mut size = SurfaceSize::default();
        size.created(180);
        assert_eq!(size.resize(579), None);
        assert_eq!(size.resize(611), None);
        size.configured();
        assert_eq!(size.resize(611), Some(611));
        assert_eq!(size.resize(611), None);
        assert_eq!(size.resize(180), Some(180));
    }

    #[test]
    fn a_new_surface_waits_for_its_own_configure() {
        let mut size = SurfaceSize::default();
        size.created(180);
        size.configured();
        size.created(579);
        assert_eq!(size.resize(611), None);
    }
}
