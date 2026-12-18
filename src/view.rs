//! Drawing the launcher window: the floating panel, the mode chips, section
//! headers, rows and the answer card. Sizes come from [`crate::layout`], so
//! the surface can be sized to the content before it is drawn.

use std::f32::consts::{FRAC_PI_2, PI};

use cosmic::iced::advanced::text::{Ellipsize, EllipsizeHeightLimit, Wrapping};
use cosmic::iced::{Alignment, Background, Color, Gradient, Length, Padding, border, gradient};
use cosmic::widget::{self, container};
use cosmic::{Element, Theme};

use crate::app::Message;
use crate::engine::Mode;
use crate::layout::{self, Entry};
use crate::providers::{Item, Kind};

/// Alpha of the accent behind the selected row and the answer card.
const ACCENT_SOFT_ALPHA: f32 = 0.16;
const ACCENT_BORDER_ALPHA: f32 = 0.35;
/// Alpha of the text color for secondary and tertiary text.
const MUTED_ALPHA: f32 = 0.68;
const FAINT_ALPHA: f32 = 0.5;
/// Alpha of the shadow right at the panel's edge.
const SHADOW_PEAK_ALPHA: f32 = 0.45;
/// Gradient stops per shadow strip; more follow the falloff curve closer.
const SHADOW_STRIP_STOPS: usize = 6;
/// Tiles per side in a shadow corner.
const SHADOW_CORNER_TILES: usize = 8;
const BORDER_WIDTH: f32 = 1.0;
const SELECTION_BAR_WIDTH: f32 = 3.0;
/// Space above and below the selection bar.
const SELECTION_BAR_INSET: f32 = 8.0;
const ICON_SIZE: u16 = 32;
const SMALL_ICON_SIZE: u16 = 24;
const FIELD_TEXT_SIZE: f32 = 20.0;
const HEADER_TEXT_SIZE: f32 = 11.0;
const CHIP_ACTIVE_ALPHA: f32 = 0.18;

/// The theme's colors and Sextant's own corner radii, read once per frame.
#[derive(Clone, Copy)]
pub struct Palette {
    accent: Color,
    text: Color,
    accent_soft: Color,
    chip_active: Color,
    accent_border: Color,
    muted: Color,
    faint: Color,
    line: Color,
    background: Color,
    chip: Color,
    radius_panel: [f32; 4],
    radius_card: [f32; 4],
    radius_row: [f32; 4],
}

fn with_alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

impl Palette {
    pub fn current() -> Palette {
        let theme = cosmic::theme::active();
        let c = theme.cosmic();
        let accent: Color = c.accent_color().into();
        let text: Color = c.on_bg_color().into();
        Palette {
            accent,
            text,
            accent_soft: with_alpha(accent, ACCENT_SOFT_ALPHA),
            chip_active: with_alpha(accent, CHIP_ACTIVE_ALPHA),
            accent_border: with_alpha(accent, ACCENT_BORDER_ALPHA),
            muted: with_alpha(text, MUTED_ALPHA),
            faint: with_alpha(text, FAINT_ALPHA),
            line: c.bg_divider().into(),
            background: c.bg_color().into(),
            chip: c.primary(false).base.into(),
            radius_panel: [layout::PANEL_RADIUS; 4],
            radius_card: [layout::CARD_RADIUS; 4],
            radius_row: [layout::ROW_RADIUS; 4],
        }
    }
}

fn rounded(r: [f32; 4]) -> border::Radius {
    r.into()
}

fn text_color(c: Color) -> cosmic::theme::Text {
    cosmic::theme::Text::Color(c)
}

fn fill(color: Color, radius: [f32; 4]) -> cosmic::style::Container<'static> {
    cosmic::style::Container::custom(move |_: &Theme| container::Style {
        background: Some(color.into()),
        border: border::rounded(rounded(radius)),
        ..container::Style::default()
    })
}

/// The floating panel inside the transparent surface: rounded, hairline
/// border, soft shadow. `height` is the panel's own height.
///
/// The software renderer draws no shadows, so the shadow is built from pieces
/// that paint only the shadow's own pixels: a gradient strip along each edge
/// and a small grid of flat tiles in each corner, all fading with distance
/// from the panel.
pub fn panel<'a>(
    pal: Palette,
    height: u32,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    // The hairline is a line-colored rounded fill with the panel's fill
    // inset by its width; the renderer's own border draws square corners.
    let inner = widget::container(content)
        .width(Length::Fill)
        .height(Length::Fill)
        .class(fill(
            pal.background,
            pal.radius_panel.map(|r| r - BORDER_WIDTH),
        ));
    let body = widget::container(inner)
        .padding(BORDER_WIDTH)
        .width(Length::Fixed(layout::PANEL_WIDTH as f32))
        .height(Length::Fixed(height as f32))
        .class(fill(pal.line, pal.radius_panel));
    // Under the rounded corners the shadow continues: four small squares
    // beneath the panel. A fill of the panel's whole area would repaint all of
    // it every frame.
    let corner_size = layout::PANEL_RADIUS;
    let square = || {
        widget::container(widget::Space::new())
            .width(Length::Fixed(corner_size))
            .height(Length::Fixed(corner_size))
            .class(fill(with_alpha(Color::BLACK, SHADOW_PEAK_ALPHA), [0.0; 4]))
    };
    let underlay = widget::Column::new()
        .width(Length::Fixed(layout::PANEL_WIDTH as f32))
        .height(Length::Fixed(height as f32))
        .push(
            widget::Row::new()
                .push(square())
                .push(widget::Space::new().width(Length::Fill))
                .push(square()),
        )
        .push(widget::Space::new().height(Length::Fill))
        .push(
            widget::Row::new()
                .push(square())
                .push(widget::Space::new().width(Length::Fill))
                .push(square()),
        );
    let body = cosmic::iced::widget::stack![underlay, body];
    let reach = layout::SHADOW_PAD as f32;
    let (w, h) = (layout::PANEL_WIDTH as f32, height as f32);
    // Angles point away from the panel's side that the strip lies along: a
    // strip's gradient runs from the panel edge (start) outward (end).
    let top = shadow_strip(w, reach, 0.0);
    let bottom = shadow_strip(w, reach, PI);
    let left = shadow_strip(reach, h, 3.0 * FRAC_PI_2);
    let right = shadow_strip(reach, h, FRAC_PI_2);
    let tiles = SHADOW_CORNER_TILES;
    let rows = |near_top: bool| -> Vec<usize> {
        if near_top {
            (0..tiles).rev().collect()
        } else {
            (0..tiles).collect()
        }
    };
    let corner = |at_top: bool, at_left: bool| shadow_corner(&rows(at_top), &rows(at_left));
    widget::Column::new()
        .push(
            widget::Row::new()
                .push(corner(true, true))
                .push(top)
                .push(corner(true, false)),
        )
        .push(widget::Row::new().push(left).push(body).push(right))
        .push(
            widget::Row::new()
                .push(corner(false, true))
                .push(bottom)
                .push(corner(false, false)),
        )
        .into()
}

fn shadow_alpha(distance: f32) -> f32 {
    let fade = 1.0 - distance.clamp(0.0, 1.0);
    SHADOW_PEAK_ALPHA * fade * fade
}

/// A strip of shadow fading along `angle` (iced angles: 0 points up).
fn shadow_strip<'a>(width: f32, height: f32, angle: f32) -> Element<'a, Message> {
    let mut gradient = gradient::Linear::new(angle);
    for step in 0..=SHADOW_STRIP_STOPS {
        let at = step as f32 / SHADOW_STRIP_STOPS as f32;
        gradient = gradient.add_stop(at, with_alpha(Color::BLACK, shadow_alpha(at)));
    }
    let background = Background::Gradient(Gradient::Linear(gradient));
    widget::container(widget::Space::new())
        .width(Length::Fixed(width))
        .height(Length::Fixed(height))
        .class(cosmic::style::Container::custom(move |_: &Theme| {
            container::Style {
                background: Some(background),
                ..container::Style::default()
            }
        }))
        .into()
}

/// A shadow corner: a square of flat tiles. `rows` and `columns` give each
/// tile line's distance from the panel in tiles, in drawing order.
fn shadow_corner<'a>(rows: &[usize], columns: &[usize]) -> Element<'a, Message> {
    let tile = layout::SHADOW_PAD as f32 / SHADOW_CORNER_TILES as f32;
    let reach = layout::SHADOW_PAD as f32;
    let mut grid = widget::Column::new();
    for &y in rows {
        let mut line = widget::Row::new();
        for &x in columns {
            let distance = ((x as f32 + 0.5) * tile).hypot((y as f32 + 0.5) * tile) / reach;
            line = line.push(
                widget::container(widget::Space::new())
                    .width(Length::Fixed(tile))
                    .height(Length::Fixed(tile))
                    .class(fill(
                        with_alpha(Color::BLACK, shadow_alpha(distance)),
                        [0.0; 4],
                    )),
            );
        }
        grid = grid.push(line);
    }
    grid.into()
}

/// The search field's row.
pub fn field<'a>(input: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    widget::container(input)
        .padding([0, layout::FIELD_PAD_X])
        .width(Length::Fill)
        .height(Length::Fixed(layout::FIELD_HEIGHT as f32))
        .align_y(Alignment::Center)
        .into()
}

/// The search field: no box, muted glyph, the theme accent for the selection.
pub fn field_style(pal: Palette) -> cosmic::theme::TextInput {
    let look = move |_: &Theme| widget::text_input::Appearance {
        background: Color::TRANSPARENT.into(),
        border_radius: [0.0; 4].into(),
        border_offset: None,
        border_width: 0.0,
        border_color: Color::TRANSPARENT,
        label_color: pal.muted,
        placeholder_color: pal.faint,
        selected_text_color: pal.background,
        icon_color: Some(pal.muted),
        text_color: Some(pal.text),
        selected_fill: pal.accent,
    };
    cosmic::theme::TextInput::Custom {
        active: Box::new(look),
        error: Box::new(look),
        hovered: Box::new(look),
        focused: Box::new(look),
        disabled: Box::new(look),
    }
}

/// The magnifier before the search text, in the muted color.
pub fn search_glyph<'a>(pal: Palette) -> Element<'a, Message> {
    widget::container(
        widget::icon::from_name("system-search-symbolic").size(layout::SEARCH_GLYPH_SIZE),
    )
    .padding(layout::SEARCH_GLYPH_PAD)
    .class(cosmic::style::Container::custom(move |_: &Theme| {
        container::Style {
            icon_color: Some(pal.muted),
            ..container::Style::default()
        }
    }))
    .into()
}

pub fn field_text_size() -> f32 {
    FIELD_TEXT_SIZE
}

/// A one-pixel line across the panel.
pub fn separator<'a>(pal: Palette) -> Element<'a, Message> {
    widget::container(widget::Space::new())
        .width(Length::Fill)
        .height(Length::Fixed(layout::SEPARATOR_HEIGHT as f32))
        .class(fill(pal.line, [0.0; 4]))
        .into()
}

/// The mode chips: All, then one per browse mode with its Ctrl key.
pub fn chips<'a>(pal: Palette, active: Mode) -> Element<'a, Message> {
    let mut row = widget::Row::new()
        .spacing(layout::CHIP_GAP)
        .align_y(Alignment::Center);
    for (n, mode) in std::iter::once(Mode::All).chain(Mode::BROWSE).enumerate() {
        let on = mode == active;
        let label = if on { pal.accent } else { pal.muted };
        let mut content = widget::Row::new()
            .spacing(layout::CHIP_INNER_GAP)
            .align_y(Alignment::Center)
            .push(widget::text::caption(mode.label()).class(text_color(label)));
        if n > 0 {
            content =
                content.push(widget::text::caption(format!("⌃{n}")).class(text_color(pal.faint)));
        }
        let chip = widget::container(content)
            .padding([layout::CHIP_PAD_Y, layout::CHIP_PAD_X])
            .class(fill(
                if on { pal.chip_active } else { pal.chip },
                [layout::PILL_RADIUS; 4],
            ));
        row = row.push(widget::mouse_area(chip).on_press(Message::SetMode(mode)));
    }
    widget::container(row)
        .padding([0, layout::CHIPS_PAD_X])
        .width(Length::Fill)
        .height(Length::Fixed(layout::CHIPS_HEIGHT as f32))
        .align_y(Alignment::Start)
        .into()
}

/// The list area: lines `top..` of `entries`, as many as fit in `height`.
#[allow(clippy::too_many_arguments)]
pub fn list<'a>(
    pal: Palette,
    results: &'a [Item],
    entries: &[Entry],
    top: usize,
    height: u32,
    selected: usize,
    query: &'a str,
) -> Element<'a, Message> {
    let mut column = widget::Column::new();
    let mut used = 0;
    for entry in &entries[top.min(entries.len())..] {
        // Only whole lines: a line that would be cut at the bottom is left out.
        let line = layout::entry_height(results, *entry);
        if used + line > height {
            break;
        }
        used += line;
        column = column.push(match *entry {
            Entry::Header(section) => header(pal, section.label()),
            Entry::Row(i) if results[i].kind == Kind::Answer => {
                card(pal, &results[i], query, i == selected)
            }
            Entry::Row(i) => row(pal, &results[i], i == selected),
        });
    }
    widget::container(
        widget::container(column)
            .width(Length::Fill)
            .height(Length::Fixed(height as f32))
            .clip(true),
    )
    .padding(Padding {
        top: layout::LIST_PAD_TOP as f32,
        bottom: layout::LIST_PAD_BOTTOM as f32,
        left: layout::LIST_PAD_X as f32,
        right: layout::LIST_PAD_X as f32,
    })
    .width(Length::Fill)
    .into()
}

fn header<'a>(pal: Palette, label: &str) -> Element<'a, Message> {
    widget::container(
        widget::text(label.to_uppercase())
            .size(HEADER_TEXT_SIZE)
            .class(text_color(pal.faint)),
    )
    .padding([
        0,
        layout::HEADER_PAD_X,
        layout::HEADER_PAD_BOTTOM,
        layout::HEADER_PAD_X,
    ])
    .width(Length::Fill)
    .height(Length::Fixed(layout::HEADER_HEIGHT as f32))
    .align_y(Alignment::End)
    .into()
}

fn row<'a>(pal: Palette, item: &'a Item, selected: bool) -> Element<'a, Message> {
    let small = matches!(item.kind, Kind::Web | Kind::Ask);
    let size = if small { SMALL_ICON_SIZE } else { ICON_SIZE };
    let icon: Element<'a, Message> = match &item.icon {
        Some(h) => widget::icon(h.clone()).size(size).into(),
        None => widget::Space::new().width(size).height(size).into(),
    };
    let (title, subtitle) = match layout::short_web(&item.title).filter(|_| small) {
        Some((name, quoted)) => (name, Some(layout::web_subtitle(item.kind, quoted))),
        None => (item.title.as_str(), item.subtitle.clone()),
    };
    let mut text = widget::Column::new()
        .width(Length::Fill)
        .push(one_line(widget::text::body(title)));
    if let Some(sub) = subtitle {
        text = text.push(one_line(
            widget::text::caption(sub).class(text_color(pal.muted)),
        ));
    }
    let mut line = widget::Row::new()
        .spacing(layout::ROW_GAP)
        .align_y(Alignment::Center)
        .push(
            widget::container(icon)
                .width(Length::Fixed(ICON_SIZE as f32))
                .align_x(Alignment::Center),
        )
        .push(text);
    if selected && let Some(hint) = layout::enter_hint(item) {
        line = line.push(hint_text(pal, hint));
    }
    selectable(pal, line.into(), selected)
}

/// Text on a single line, cut with an ellipsis at the end of its width.
fn one_line<'a>(text: widget::Text<'a, Theme>) -> widget::Text<'a, Theme> {
    text.wrapping(Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
}

fn hint_text<'a>(pal: Palette, hint: &str) -> Element<'a, Message> {
    widget::text::caption(format!("↵ {hint}"))
        .class(text_color(pal.accent))
        .into()
}

/// A row's frame: the accent wash and left bar when selected.
fn selectable<'a>(
    pal: Palette,
    content: Element<'a, Message>,
    selected: bool,
) -> Element<'a, Message> {
    let bar_height = layout::ROW_HEIGHT as f32 - 2.0 * SELECTION_BAR_INSET;
    let bar = widget::container(widget::Space::new())
        .width(Length::Fixed(SELECTION_BAR_WIDTH))
        .height(Length::Fixed(bar_height))
        .class(fill(
            if selected {
                pal.accent
            } else {
                Color::TRANSPARENT
            },
            [SELECTION_BAR_WIDTH; 4],
        ));
    let inner = widget::Row::new()
        .align_y(Alignment::Center)
        .push(bar)
        .push(
            widget::container(content)
                .padding([0, layout::ROW_PAD_RIGHT, 0, layout::ROW_PAD_LEFT])
                .width(Length::Fill),
        );
    widget::container(inner)
        .width(Length::Fill)
        .height(Length::Fixed(layout::ROW_HEIGHT as f32))
        .align_y(Alignment::Center)
        .clip(true)
        .class(fill(
            if selected {
                pal.accent_soft
            } else {
                Color::TRANSPARENT
            },
            pal.radius_row,
        ))
        .into()
}

/// An answer: the value large, what it answers above it, what Enter does
/// at the right of the bottom line.
fn card<'a>(pal: Palette, item: &'a Item, query: &'a str, selected: bool) -> Element<'a, Message> {
    let mut footer = widget::Row::new().align_y(Alignment::Center);
    let label = item
        .subtitle
        .as_deref()
        .unwrap_or_else(|| layout::answer_label(query));
    footer = footer.push(widget::text::caption(label).class(text_color(pal.muted)));
    footer = footer.push(widget::Space::new().width(Length::Fill));
    if selected && let Some(hint) = layout::enter_hint(item) {
        footer = footer.push(hint_text(pal, hint));
    }
    let content = widget::Column::new()
        .spacing(layout::CARD_LINE_GAP)
        .push(one_line(
            widget::text::caption(layout::question_lead(query)).class(text_color(pal.muted)),
        ))
        .push(one_line(
            widget::text(item.title.as_str())
                .size(layout::answer_size(item.title.chars().count()))
                .font(cosmic::font::semibold()),
        ))
        .push(footer);
    let inner = widget::container(content)
        .padding([layout::CARD_PAD_Y, layout::CARD_PAD_X])
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::custom(move |_: &Theme| {
            container::Style {
                background: Some(pal.accent_soft.into()),
                border: border::rounded(rounded(pal.radius_card))
                    .color(pal.accent_border)
                    .width(BORDER_WIDTH),
                ..container::Style::default()
            }
        }));
    widget::container(inner)
        .padding([layout::CARD_MARGIN_Y, 0])
        .width(Length::Fill)
        .height(Length::Fixed(layout::CARD_HEIGHT as f32))
        .clip(true)
        .into()
}
