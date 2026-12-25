//! Drawing the launcher window: the floating panel, the mode chips, section
//! headers, rows and the preview pane beside them. Sizes come from [`crate::layout`], so
//! the panel's height is known before it is drawn.

use std::cell::Cell;
use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, PI};

use cosmic::iced::advanced::text::{Ellipsize, EllipsizeHeightLimit, Wrapping};
use cosmic::iced::advanced::widget::Tree;
use cosmic::iced::advanced::{self, Renderer as _, Widget};
use cosmic::iced::{Alignment, Background, Color, Gradient, Length, Padding, border, gradient};
use cosmic::widget::{self, container};
use cosmic::{Element, Theme};

use crate::app::Message;
use crate::engine::Mode;
use crate::layout::{self, Entry, RowKey};
use crate::providers::{Item, Kind, Preview};
use crate::thumb_image::Thumb;

/// Alpha of the accent behind the selected row.
const ACCENT_SOFT_ALPHA: f32 = 0.16;
/// Alpha of the text color for secondary and tertiary text.
const MUTED_ALPHA: f32 = 0.68;
const FAINT_ALPHA: f32 = 0.5;
/// Alpha of the shadow right at the panel's edge.
const SHADOW_PEAK_ALPHA: f32 = 0.45;
/// Gradient stops per shadow strip; more follow the falloff curve closer.
const SHADOW_STRIP_STOPS: usize = 6;
/// Tiles per side in a shadow corner.
const SHADOW_CORNER_TILES: usize = 8;
const BORDER_WIDTH: f32 = layout::PANEL_BORDER as f32;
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
    muted: Color,
    faint: Color,
    line: Color,
    background: Color,
    chip: Color,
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
            muted: with_alpha(text, MUTED_ALPHA),
            faint: with_alpha(text, FAINT_ALPHA),
            line: c.bg_divider().into(),
            background: c.bg_color().into(),
            chip: c.primary(false).base.into(),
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
    // inset by its width (the renderer's own border draws square corners),
    // and the shadow continues under the rounded corners. All of it is drawn
    // in small pieces (see `layout::panel_pieces`).
    let body = widget::container(content)
        .padding(BORDER_WIDTH)
        .width(Length::Fixed(layout::PANEL_WIDTH as f32))
        .height(Length::Fixed(height as f32));
    let underlay = PanelBackground {
        pieces: layout::panel_pieces(layout::PANEL_WIDTH, height),
        pal,
    };
    let body = cosmic::iced::widget::stack![Element::from(underlay), body];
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

/// The panel's background: shadow under the corners, hairline and fill,
/// drawn from [`layout::panel_pieces`] in one layer.
struct PanelBackground {
    pieces: Vec<layout::Piece>,
    pal: Palette,
}

impl PanelBackground {
    fn color(&self, paint: layout::Paint) -> Color {
        match paint {
            layout::Paint::Shadow => with_alpha(Color::BLACK, SHADOW_PEAK_ALPHA),
            layout::Paint::Line => self.pal.line,
            layout::Paint::Fill => self.pal.background,
            layout::Paint::Interior => over(self.pal.background, self.pal.line),
        }
    }

    fn size(&self) -> cosmic::iced::Size {
        self.pieces
            .iter()
            .fold(cosmic::iced::Size::ZERO, |size, p| {
                cosmic::iced::Size::new(
                    size.width.max((p.x + p.width) as f32),
                    size.height.max((p.y + p.height) as f32),
                )
            })
    }
}

impl Widget<Message, Theme, cosmic::Renderer> for PanelBackground {
    fn size(&self) -> cosmic::iced::Size<Length> {
        let size = PanelBackground::size(self);
        cosmic::iced::Size::new(Length::Fixed(size.width), Length::Fixed(size.height))
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &cosmic::Renderer,
        limits: &advanced::layout::Limits,
    ) -> advanced::layout::Node {
        let size = PanelBackground::size(self);
        advanced::layout::atomic(limits, size.width, size.height)
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &Theme,
        _style: &advanced::renderer::Style,
        layout: advanced::Layout<'_>,
        _cursor: advanced::mouse::Cursor,
        _viewport: &cosmic::iced::Rectangle,
    ) {
        let origin = layout.position();
        for p in &self.pieces {
            let bounds = cosmic::iced::Rectangle::new(
                origin + cosmic::iced::Vector::new(p.x as f32, p.y as f32),
                cosmic::iced::Size::new(p.width as f32, p.height as f32),
            );
            renderer.fill_quad(
                advanced::renderer::Quad {
                    bounds,
                    border: border::rounded(rounded(p.radius)),
                    ..advanced::renderer::Quad::default()
                },
                Background::Color(self.color(p.paint)),
            );
        }
    }
}

impl<'a> From<PanelBackground> for Element<'a, Message> {
    fn from(background: PanelBackground) -> Self {
        Element::new(background)
    }
}

/// Around the search field: takes the preview key before the field sees it, when there is one,
/// and turns text input on again after the compositor's "enter".
///
/// The toolkit sends "enable" only when a field starts asking for input. So for one frame the
/// field is not asked (`reenter` is set until then), and the next frame asks again.
pub fn search_field<'a>(
    field: impl Into<Element<'a, Message>>,
    key: Option<crate::previewer::PreviewKey>,
    reenter: &'a Cell<bool>,
) -> Element<'a, Message> {
    Element::new(SearchField {
        content: field.into(),
        key,
        reenter,
    })
}

struct SearchField<'a> {
    content: Element<'a, Message>,
    key: Option<crate::previewer::PreviewKey>,
    reenter: &'a Cell<bool>,
}

impl Widget<Message, Theme, cosmic::Renderer> for SearchField<'_> {
    fn tag(&self) -> advanced::widget::tree::Tag {
        self.content.as_widget().tag()
    }

    fn state(&self) -> advanced::widget::tree::State {
        self.content.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.content.as_widget().children()
    }

    fn diff(&mut self, tree: &mut Tree) {
        self.content.as_widget_mut().diff(tree);
    }

    fn size(&self) -> cosmic::iced::Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> cosmic::iced::Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &cosmic::Renderer,
        limits: &advanced::layout::Limits,
    ) -> advanced::layout::Node {
        self.content.as_widget_mut().layout(tree, renderer, limits)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &Theme,
        style: &advanced::renderer::Style,
        layout: advanced::Layout<'_>,
        cursor: advanced::mouse::Cursor,
        viewport: &cosmic::iced::Rectangle,
    ) {
        self.content
            .as_widget()
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: advanced::Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn advanced::widget::Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &cosmic::iced::Event,
        layout: advanced::Layout<'_>,
        cursor: advanced::mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn advanced::Clipboard,
        shell: &mut advanced::Shell<'_, Message>,
        viewport: &cosmic::iced::Rectangle,
    ) {
        use cosmic::iced::Event;
        use cosmic::iced::window;
        // The frame that asks for nothing.
        if matches!(event, Event::Window(window::Event::RedrawRequested(_)))
            && self.reenter.replace(false)
        {
            shell.request_redraw();
            return;
        }
        match self.key.as_ref().and_then(|key| key.press(event)) {
            Some(crate::previewer::Press::Fresh) => {
                shell.publish(Message::Preview);
                shell.capture_event();
            }
            Some(crate::previewer::Press::Repeat) => shell.capture_event(),
            None => self.content.as_widget_mut().update(
                tree, event, layout, cursor, renderer, clipboard, shell, viewport,
            ),
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: advanced::Layout<'_>,
        cursor: advanced::mouse::Cursor,
        viewport: &cosmic::iced::Rectangle,
        renderer: &cosmic::Renderer,
    ) -> advanced::mouse::Interaction {
        self.content
            .as_widget()
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: advanced::Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &cosmic::iced::Rectangle,
        translation: cosmic::iced::Vector,
    ) -> Option<advanced::overlay::Element<'b, Message, Theme, cosmic::Renderer>> {
        self.content
            .as_widget_mut()
            .overlay(tree, layout, renderer, viewport, translation)
    }

    fn drag_destinations(
        &self,
        tree: &Tree,
        layout: advanced::Layout<'_>,
        renderer: &cosmic::Renderer,
        rectangles: &mut advanced::clipboard::DndDestinationRectangles,
    ) {
        self.content
            .as_widget()
            .drag_destinations(tree, layout, renderer, rectangles);
    }

    fn id(&self) -> Option<widget::Id> {
        self.content.as_widget().id()
    }

    fn set_id(&mut self, id: widget::Id) {
        self.content.as_widget_mut().set_id(id);
    }
}

/// `top` composited over `bottom`, as drawing one on the other gives.
fn over(top: Color, bottom: Color) -> Color {
    let a = top.a + bottom.a * (1.0 - top.a);
    if a == 0.0 {
        return Color::TRANSPARENT;
    }
    let mix = |t: f32, b: f32| (t * top.a + b * bottom.a * (1.0 - top.a)) / a;
    Color::from_rgba(
        mix(top.r, bottom.r),
        mix(top.g, bottom.g),
        mix(top.b, bottom.b),
        a,
    )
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
            content = content
                .push(widget::text::caption(format!("Ctrl+{n}")).class(text_color(pal.faint)));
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

/// The line in the chips' place after something was done that can be taken back: what it
/// was, and Undo. Nothing else in the panel moves for it.
pub fn notice_line<'a>(pal: Palette, text: String, undo: bool) -> Element<'a, Message> {
    let mut line = widget::Row::new()
        .spacing(layout::CHIP_GAP)
        .push(one_line(
            widget::text::caption(text).class(text_color(pal.muted)),
        ))
        .push(widget::Space::new().width(Length::Fill));
    if undo {
        line = line
            .push(widget::text::caption("Ctrl+Z").class(text_color(pal.faint)))
            .push(text_button(
                pal.accent,
                pal.accent,
                widget::text::caption("Undo").into(),
                Length::Shrink,
                Message::Undo,
            ));
    }
    widget::container(line)
        .padding([layout::CHIP_PAD_Y, layout::CHIPS_PAD_X])
        .width(Length::Fill)
        .height(Length::Fixed(layout::CHIPS_HEIGHT as f32))
        .align_y(Alignment::Start)
        .into()
}

/// The line in the chips' place while choosing an app: "Open budget.ods with",
/// or that no app matches.
pub fn open_with_line<'a>(pal: Palette, file: &str, found: bool) -> Element<'a, Message> {
    let text = if found {
        format!("Open {file} with")
    } else {
        format!("No matching app opens {file}")
    };
    let line = widget::Row::new()
        .spacing(layout::CHIP_GAP)
        .push(one_line(
            widget::text::caption(text).class(text_color(pal.muted)),
        ))
        .push(widget::Space::new().width(Length::Fill))
        .push(text_button(
            pal.faint,
            pal.accent,
            widget::text::caption("Esc goes back").into(),
            Length::Shrink,
            Message::Escape,
        ));
    widget::container(line)
        .padding([layout::CHIP_PAD_Y, layout::CHIPS_PAD_X])
        .width(Length::Fill)
        .height(Length::Fixed(layout::CHIPS_HEIGHT as f32))
        .align_y(Alignment::Start)
        .into()
}

/// Thumbnails found so far by path; `None` for a file that has none.
pub type Thumbs = HashMap<String, Option<Thumb>>;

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
    thumbs: &'a Thumbs,
) -> Element<'a, Message> {
    let mut column = widget::Column::new();
    let mut used = 0;
    for entry in &entries[top.min(entries.len())..] {
        // Only whole lines: a line that would be cut at the bottom is left out.
        let line = layout::entry_height(*entry);
        if used + line > height {
            break;
        }
        used += line;
        column = column.push(match *entry {
            Entry::Header(section) => header(pal, section.label()),
            Entry::Row(i) => {
                let item = &results[i];
                let thumb = thumbs.get(&item.key).and_then(Option::as_ref);
                widget::mouse_area(row(pal, item, query, i == selected, thumb))
                    .on_press(Message::Select(i))
                    .on_double_press(Message::Activate)
                    .into()
            }
        });
    }
    let rows = widget::container(column)
        .width(Length::Fill)
        .height(Length::Fixed(height as f32))
        .clip(true);
    widget::container(rows)
        .padding(Padding {
            top: layout::LIST_PAD_TOP as f32,
            bottom: layout::LIST_PAD_BOTTOM as f32,
            left: layout::LIST_PAD_X as f32,
            right: layout::LIST_PAD_X as f32,
        })
        .width(Length::Fixed(
            layout::list_width(layout::inner_width()) as f32
        ))
        .into()
}

/// The area under the separator: the list, a divider, and the pane.
pub fn split<'a>(
    pal: Palette,
    list: Element<'a, Message>,
    pane: Element<'a, Message>,
) -> Element<'a, Message> {
    let divider = widget::container(widget::Space::new())
        .width(Length::Fixed(layout::DIVIDER_WIDTH as f32))
        .height(Length::Fill)
        .class(fill(pal.line, [0.0; 4]));
    widget::Row::new()
        .height(Length::Fill)
        .push(list)
        .push(divider)
        .push(pane)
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

fn row<'a>(
    pal: Palette,
    item: &'a Item,
    query: &str,
    selected: bool,
    thumb: Option<&Thumb>,
) -> Element<'a, Message> {
    let small = matches!(item.kind, Kind::Web | Kind::Ask);
    let size = if small { SMALL_ICON_SIZE } else { ICON_SIZE };
    let icon: Element<'a, Message> = match (thumb, &item.icon) {
        (Some(t), _) => widget::image(t.row.clone())
            .width(Length::Fixed(size as f32))
            .height(Length::Fixed(size as f32))
            .content_fit(cosmic::iced::ContentFit::Contain)
            .into(),
        (None, Some(h)) => widget::icon(h.clone()).size(size).into(),
        (None, None) => widget::Space::new().width(size).height(size).into(),
    };
    let (title, subtitle) = match layout::short_web(&item.title).filter(|_| small) {
        Some((name, quoted)) => (name, Some(layout::web_subtitle(item.kind, quoted))),
        None if item.kind == Kind::Answer => (item.title.as_str(), Some(answer_note(item, query))),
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

/// What an answer is: its own detail line, or the kind of question.
fn answer_note(item: &Item, query: &str) -> String {
    item.subtitle
        .clone()
        .unwrap_or_else(|| layout::answer_label(query).to_string())
}

/// The preview pane for the row it was last filled for; blank before the
/// first fill.
pub fn pane<'a>(
    pal: Palette,
    item: Option<&'a Item>,
    preview: Option<&'a Preview>,
    preview_key: Option<&'a str>,
) -> Element<'a, Message> {
    let content: Element<'a, Message> = match (item, preview) {
        (Some(item), Some(preview)) if item.kind == Kind::Answer => {
            // The answer's key carries the query it answers.
            let query = item.key.strip_prefix("answer:").unwrap_or_default();
            answer_pane(pal, item, preview, query)
        }
        (Some(item), Some(preview)) => item_pane(pal, item, preview, preview_key),
        _ => widget::Space::new().into(),
    };
    widget::container(content)
        .padding([
            layout::PANE_PAD_TOP,
            layout::PANE_PAD_X,
            layout::PANE_PAD_BOTTOM,
            layout::PANE_PAD_X,
        ])
        .width(Length::Fixed(
            layout::pane_width(layout::inner_width()) as f32
        ))
        .height(Length::Fill)
        .clip(true)
        .into()
}

/// Text that does something when clicked, in the accent color under the pointer.
/// Text with no color of its own takes the button's.
fn text_button<'a>(
    color: Color,
    hovered: Color,
    content: Element<'a, Message>,
    width: Length,
    message: Message,
) -> Element<'a, Message> {
    let style = |color: Color| {
        let mut s = widget::button::Style::new();
        s.text_color = Some(color);
        s
    };
    widget::button::custom(content)
        .width(width)
        .padding(0)
        .class(cosmic::theme::Button::Custom {
            active: Box::new(move |_, _| style(color)),
            disabled: Box::new(move |_| style(color)),
            hovered: Box::new(move |_, _| style(hovered)),
            pressed: Box::new(move |_, _| style(hovered)),
        })
        .on_press(message)
        .into()
}

fn pane_text<'a>(text: impl Into<String>, color: Color) -> widget::Text<'a, Theme> {
    one_line(
        widget::text(text.into())
            .size(layout::PANE_TEXT_SIZE)
            .class(text_color(color)),
    )
}

/// A pane's heading. The space at its end is for the last letter: an "f" reaches past the width
/// the toolkit measures, and what is outside that is left on screen when the heading changes.
fn heading<'a>(text: &str, size: impl Into<cosmic::iced::Pixels>) -> widget::Text<'a, Theme> {
    one_line(
        widget::text(format!("{text} "))
            .size(size)
            .font(cosmic::font::semibold()),
    )
}

/// An app, file, window or any other row: icon, title, a line about it,
/// then any body text, the keys and facts. A clipboard entry leaves out the
/// icon, which says nothing its text doesn't, to make room for the text.
fn item_pane<'a>(
    pal: Palette,
    item: &'a Item,
    preview: &'a Preview,
    preview_key: Option<&'a str>,
) -> Element<'a, Message> {
    let (title, description) = match layout::short_web(&item.title) {
        Some((name, quoted)) if matches!(item.kind, Kind::Web | Kind::Ask) => {
            (name, Some(quoted.to_string()))
        }
        _ => (
            preview.title.as_deref().unwrap_or(&item.title),
            preview.description.clone(),
        ),
    };
    let mut column = widget::Column::new();
    let has_picture = preview.picture_source.is_some() || preview.thumbnail.is_some();
    if has_picture {
        column = column
            .push(picture_box(item, preview))
            .push(widget::Space::new().height(layout::PANE_ICON_GAP));
    } else if item.kind != Kind::Clip {
        let size = layout::PANE_ICON_SIZE;
        let icon: Element<'a, Message> = match preview.icon.as_ref().or(item.icon.as_ref()) {
            Some(h) => widget::icon(h.clone()).size(size).into(),
            None => widget::Space::new().width(size).height(size).into(),
        };
        // Thumbnails exist only with the previewer, which is when the preview key is set.
        // Then a file without one has its icon in a larger square.
        let boxed = preview_key.is_some() && crate::providers::paths::is_file_row(item);
        let side = if boxed { layout::PANE_ICON_BOX } else { size };
        column = column
            .push(
                widget::container(icon)
                    .width(Length::Fixed(side as f32))
                    .height(Length::Fixed(side as f32))
                    .align_x(Alignment::Center)
                    .align_y(cosmic::iced::alignment::Vertical::Center),
            )
            .push(widget::Space::new().height(layout::PANE_ICON_GAP));
    }
    column = column.push(heading(title, layout::PANE_TITLE_SIZE));
    if let Some(d) = description {
        column = column.push(pane_text(d, pal.muted));
    }
    if item.kind == Kind::Ask {
        column = column.push(pane_text(
            "Nothing is sent until you press Enter.",
            pal.muted,
        ));
    }
    column
        .push(pane_rest(pal, item, preview, preview_key))
        .into()
}

/// The place of a file's thumbnail or a copied image. It has one size with and without its
/// picture, so the picture arriving moves nothing. A file's icon stands in for it meanwhile.
fn picture_box<'a>(item: &'a Item, preview: &'a Preview) -> Element<'a, Message> {
    let size = layout::PANE_ICON_SIZE;
    let icon = preview.icon.as_ref().or(item.icon.as_ref());
    let content: Element<'a, Message> = match (&preview.thumbnail, icon) {
        (Some(p), _) => widget::image(p.handle.clone())
            .width(Length::Fixed(p.size.0 as f32))
            .height(Length::Fixed(p.size.1 as f32))
            .content_fit(cosmic::iced::ContentFit::Fill)
            .into(),
        (None, Some(h)) if item.kind != Kind::Clip => widget::icon(h.clone()).size(size).into(),
        (None, _) => widget::Space::new().into(),
    };
    let (box_w, box_h) = layout::pane_picture_size();
    widget::container(content)
        .width(Length::Fixed(box_w as f32))
        .height(Length::Fixed(box_h as f32))
        .align_y(cosmic::iced::alignment::Vertical::Center)
        .into()
}

/// An answer: the question's left side, the value large, related values, Copy.
fn answer_pane<'a>(
    pal: Palette,
    item: &'a Item,
    preview: &'a Preview,
    query: &'a str,
) -> Element<'a, Message> {
    widget::Column::new()
        .spacing(layout::ANSWER_LINE_GAP)
        .push(pane_text(layout::question_lead(query), pal.muted))
        .push(heading(
            &item.title,
            layout::answer_size(item.title.chars().count()),
        ))
        .push(pane_text(answer_note(item, query), pal.muted))
        .push(pane_rest(pal, item, preview, None))
        .into()
}

/// Below a pane's heading: body lines, the keys, then facts.
fn pane_rest<'a>(
    pal: Palette,
    item: &'a Item,
    preview: &'a Preview,
    preview_key: Option<&str>,
) -> Element<'a, Message> {
    let mut column = widget::Column::new().spacing(layout::PANE_LINE_GAP);
    let block_gap = || widget::Space::new().height(layout::PANE_BLOCK_GAP - layout::PANE_LINE_GAP);
    if !preview.body.is_empty() {
        column = column.push(block_gap());
        for line in &preview.body {
            column = column.push(pane_text(line.as_str(), pal.muted));
        }
    }
    let actions = layout::pane_actions(item, preview.enter, preview_key);
    if !actions.is_empty() {
        column = column.push(block_gap());
    }
    for a in actions {
        let line = widget::Row::new()
            .push(one_line(widget::text(a.label).size(layout::PANE_TEXT_SIZE)).width(Length::Fill))
            .push(pane_text(a.keys, pal.faint));
        column = column.push(text_button(
            pal.text,
            pal.accent,
            line.into(),
            Length::Fill,
            match a.does {
                RowKey::Activate => Message::Activate,
                RowKey::Reveal => Message::Reveal,
                RowKey::OpenWith => Message::OpenWith,
                RowKey::Preview => Message::Preview,
                RowKey::Pin => Message::ClipPin,
                RowKey::Delete => Message::ClipDelete,
                RowKey::Quiet => Message::RunQuiet,
            },
        ));
    }
    // Beside a file's picture there is room for one line of facts.
    let one_row = item.kind != Kind::Clip
        && (preview.picture_source.is_some() || preview.thumbnail.is_some());
    if one_row && !preview.facts.is_empty() {
        let mut line = widget::Row::new().spacing(layout::ROW_GAP);
        for (label, value) in &preview.facts {
            line = line.push(
                widget::Row::new()
                    .spacing(layout::CHIP_INNER_GAP)
                    .push(pane_text(label.as_str(), pal.faint))
                    .push(pane_text(value.as_str(), pal.muted)),
            );
        }
        column = column.push(block_gap()).push(line);
    } else if !preview.facts.is_empty() {
        column = column.push(block_gap());
        for (label, value) in &preview.facts {
            column = column.push(
                widget::Row::new()
                    .spacing(layout::ROW_GAP)
                    .push(
                        pane_text(label.as_str(), pal.faint)
                            .width(Length::Fixed(layout::FACT_LABEL_WIDTH)),
                    )
                    .push(pane_text(value.as_str(), pal.muted)),
            );
        }
    }
    column.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgba(c: Color) -> [f32; 4] {
        [c.r, c.g, c.b, c.a]
    }

    #[test]
    fn an_opaque_fill_over_the_hairline_is_the_fill() {
        let fill = Color::from_rgb(0.1, 0.2, 0.3);
        let line = Color::from_rgba(0.9, 0.9, 0.9, 0.4);
        assert_eq!(rgba(over(fill, line)), rgba(fill));
    }

    #[test]
    fn a_translucent_fill_lets_the_hairline_through() {
        // Half red over opaque blue: half of each, opaque.
        let c = over(
            Color::from_rgba(1.0, 0.0, 0.0, 0.5),
            Color::from_rgb(0.0, 0.0, 1.0),
        );
        assert_eq!(rgba(c), [0.5, 0.0, 0.5, 1.0]);
        // Half white over half black: alpha 0.75, white two thirds of it.
        let c = over(
            Color::from_rgba(1.0, 1.0, 1.0, 0.5),
            Color::from_rgba(0.0, 0.0, 0.0, 0.5),
        );
        assert_eq!(c.a, 0.75);
        assert!((c.r - 2.0 / 3.0).abs() < 1e-6);
        // Nothing over nothing stays nothing.
        assert_eq!(over(Color::TRANSPARENT, Color::TRANSPARENT).a, 0.0);
    }
}
