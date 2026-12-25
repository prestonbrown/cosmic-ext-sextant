//! Keeps cosmic-comp's background blur inside a layer-surface panel.
//!
//! With a frosted theme libcosmic asks the compositor to blur the whole surface. A panel that
//! is smaller than its surface (a shadow margin, or a panel inside a full-output surface) would
//! get a frosted rectangle around it. The compositor blurs the surface minus a padding, with
//! rounded corners from a radius, so the app sends both: [`shape`] does it in the order the
//! compositor needs, and [`panel_padding`] computes the padding from the geometry.

use cosmic::app::Task;
use cosmic::iced::platform_specific::runtime::wayland::CornerRadius;
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::IcedMargin;
use cosmic::iced::platform_specific::shell::commands::corner_radius::corner_radius;
use cosmic::iced::platform_specific::shell::commands::layer_surface;
use cosmic::iced::window;

/// The transparent margin between each edge of a surface and its panel, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Padding {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

impl Padding {
    /// The same margin on every side.
    pub fn uniform(margin: i32) -> Self {
        Self {
            top: margin,
            right: margin,
            bottom: margin,
            left: margin,
        }
    }
}

/// An axis-aligned rectangle, origin at the surface's top left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// The padding that leaves exactly `panel` unpadded inside a surface of `surface` (width,
/// height). Both are in device pixels; `scale` is the output's scale factor, and the padding
/// comes back in logical pixels, which is what the compositor takes. A gap rounds up, so the
/// blur never reaches past the panel edge. A panel that sticks out of the surface gets 0 on
/// that side.
pub fn panel_padding(surface: (f64, f64), panel: Rect, scale: f64) -> Padding {
    let gap = |device: f64| (device / scale).ceil().max(0.0) as i32;
    Padding {
        top: gap(panel.y),
        right: gap(surface.0 - panel.x - panel.w),
        bottom: gap(surface.1 - panel.y - panel.h),
        left: gap(panel.x),
    }
}

/// Sends the corner radius, then the padding, for the layer surface `id`. Call it after the
/// surface is created. The padding attaches to the radius object libcosmic makes for the
/// radius request, so one sent first is dropped.
pub fn shape<M: Send + 'static>(id: window::Id, radius: u32, padding: Padding) -> Task<M> {
    let corners = CornerRadius {
        top_left: radius,
        top_right: radius,
        bottom_left: radius,
        bottom_right: radius,
    };
    corner_radius(id, Some(corners))
        .discard()
        .chain(set_padding(id, padding))
}

/// Sends a new padding for a layer surface that already went through [`shape`], for a panel
/// that changes size inside its surface. It takes effect with the surface's next frame.
pub fn set_padding<M: Send + 'static>(id: window::Id, padding: Padding) -> Task<M> {
    layer_surface::set_padding(
        id,
        IcedMargin {
            top: padding.top,
            right: padding.right,
            bottom: padding.bottom,
            left: padding.left,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn centered_panel_has_equal_gaps_on_opposite_sides() {
        // 1000 x 800 surface, 400 x 300 panel at (300, 250): gaps 250 / 300 / 250 / 300.
        let p = panel_padding((1000.0, 800.0), rect(300.0, 250.0, 400.0, 300.0), 1.0);
        assert_eq!(
            p,
            Padding {
                top: 250,
                right: 300,
                bottom: 250,
                left: 300
            }
        );
    }

    #[test]
    fn panel_filling_the_surface_has_no_padding() {
        let p = panel_padding((500.0, 400.0), rect(0.0, 0.0, 500.0, 400.0), 1.0);
        assert_eq!(p, Padding::uniform(0));
    }

    #[test]
    fn panel_against_the_corner_has_zero_on_those_sides() {
        let p = panel_padding((500.0, 400.0), rect(0.0, 0.0, 100.0, 100.0), 1.0);
        assert_eq!(
            p,
            Padding {
                top: 0,
                right: 400,
                bottom: 300,
                left: 0
            }
        );
    }

    #[test]
    fn asymmetric_margins_land_on_the_right_sides() {
        // Margins 10 top, 20 right, 30 bottom, 40 left around a 100 x 50 panel.
        let p = panel_padding((160.0, 90.0), rect(40.0, 10.0, 100.0, 50.0), 1.0);
        assert_eq!(
            p,
            Padding {
                top: 10,
                right: 20,
                bottom: 30,
                left: 40
            }
        );
    }

    #[test]
    fn a_panel_past_the_edge_never_gives_a_negative_gap() {
        let p = panel_padding((100.0, 100.0), rect(-5.0, -5.0, 200.0, 200.0), 1.0);
        assert_eq!(p, Padding::uniform(0));
    }

    #[test]
    fn device_pixels_become_logical_at_scale_two() {
        // 2000 x 1600 device pixels = 1000 x 800 logical; the panel at device (600, 500).
        let p = panel_padding((2000.0, 1600.0), rect(600.0, 500.0, 800.0, 600.0), 2.0);
        assert_eq!(
            p,
            Padding {
                top: 250,
                right: 300,
                bottom: 250,
                left: 300
            }
        );
    }

    #[test]
    fn fractional_scale_rounds_gaps_up() {
        // Left gap 100 / 1.5 = 66.67 -> 67; right gap 50 / 1.5 = 33.33 -> 34.
        let p = panel_padding((350.0, 100.0), rect(100.0, 0.0, 200.0, 100.0), 1.5);
        assert_eq!(p.left, 67);
        assert_eq!(p.right, 34);
        assert_eq!((p.top, p.bottom), (0, 0));
    }

    #[test]
    fn uniform_sets_every_side() {
        assert_eq!(
            Padding::uniform(40),
            Padding {
                top: 40,
                right: 40,
                bottom: 40,
                left: 40
            }
        );
    }
}
