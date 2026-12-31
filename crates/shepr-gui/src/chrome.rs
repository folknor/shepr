//! The parts every sidebar is made of, so the left one and the panels at the
//! right read as one design. A sidebar keeps [`INSET`] free at its edges, and
//! what stands in it starts [`PAD`] further in: text, dots and values share
//! those two lines whether or not their row has a fill.
use crate::{limits::LIST_FADE as FADE, settings::Settings};
use gpui::{Div, FontFeatureTag, FontFeatures, FontWeight, Stateful, div, prelude::*, px, rgb};
use shepr_layout::Style;

pub(crate) use crate::limits::{SIDEBAR_INSET as INSET, SIDEBAR_PAD as PAD};

/// The one rule a sidebar draws: its own edge, and above its buttons.
// limits-exempt: a colour in packed RGB format.
pub(crate) const EDGE: u32 = 0x2b3744;
/// The ground of a row that belongs to no machine.
// limits-exempt: a colour in packed RGB format.
pub(crate) const NEUTRAL: u32 = 0x232e3b;

#[derive(Clone, Copy)]
pub(crate) enum Icon {
    Back,
    Builds,
    Close,
    Commands,
    Down,
    Forward,
    Minus,
    Plus,
    Reset,
    Settings,
}

impl Icon {
    /// Outlines on a 24 unit grid. Only their coverage is used, so the stroke
    /// colour here is never seen.
    fn data(self) -> &'static [u8] {
        macro_rules! outline {
            ($shape:literal) => {
                concat!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" "#,
                    r#"stroke="black" stroke-width="2" stroke-linecap="round" "#,
                    r#"stroke-linejoin="round">"#,
                    $shape,
                    "</svg>"
                )
                .as_bytes()
            };
        }
        match self {
            Self::Back => outline!(r#"<path d="M15 5l-7 7 7 7"/>"#),
            Self::Builds => outline!(r#"<path d="M10 6l3-3 8 8-3 3zM13.5 10.5L4 20"/>"#),
            Self::Close => outline!(r#"<path d="M6 6l12 12M18 6L6 18"/>"#),
            Self::Commands => outline!(r#"<path d="M5 6l6 6-6 6M13 18h7"/>"#),
            Self::Down => outline!(r#"<path d="M6 9l6 6 6-6"/>"#),
            Self::Forward => outline!(r#"<path d="M9 6l6 6-6 6"/>"#),
            Self::Minus => outline!(r#"<path d="M5 12h14"/>"#),
            Self::Plus => outline!(r#"<path d="M12 5v14M5 12h14"/>"#),
            Self::Reset => outline!(r#"<path d="M4 4v6h6M4.6 10a8 8 0 1 1-.4 4.5"/>"#),
            Self::Settings => outline!(
                r#"<path d="M4 7h7M17 7h3M4 17h3M13 17h7"/><circle cx="14" cy="7" r="3"/><circle cx="10" cy="17" r="3"/>"#
            ),
        }
    }

    pub(crate) fn draw(self, size: gpui::Pixels, color: u32) -> gpui::Svg {
        gpui::svg()
            .data(self.data())
            .flex_none()
            .size(size)
            .text_color(rgb(color))
    }
}

/// A square button that is only an icon. Its name goes in the tooltip, with
/// the shortcut, and in the accessible name.
pub(crate) fn icon_button(
    settings: &Settings,
    style: Style,
    icon: Icon,
    name: &'static str,
    keys: &str,
    lit: bool,
) -> Stateful<Div> {
    let hint = format!("{name}  {keys}").trim_end().to_owned();
    div()
        .id(name)
        .role(gpui::Role::Button)
        .aria_label(name)
        .aria_selected(lit)
        .flex_none()
        .size(settings.ui(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .cursor_pointer()
        .when(lit, |d| d.bg(rgb(style.selected)))
        .hover(|d| d.bg(rgb(style.hover)))
        .tooltip(move |_, cx| cx.new(|_| crate::sidebar::Hint(hint.clone())).into())
        .child(icon.draw(settings.ui(16.), if lit { style.text } else { style.muted }))
}

/// Digits of one width, so figures line up in columns and do not jitter.
pub(crate) fn figures(d: Div) -> Div {
    const TABULAR: FontFeatureTag = FontFeatureTag::expect_valid(*b"tnum");
    d.font_features(FontFeatures::new([(TABULAR, 1)]))
}

/// The label above a group of rows, with an optional value at the right.
pub(crate) fn section(style: Style, label: &str, value: Option<String>) -> Div {
    crate::sidebar::muted(style)
        .flex_none()
        .flex()
        .items_center()
        .justify_between()
        .px(px(PAD))
        .pt(px(12.))
        .pb(px(4.))
        .font_weight(FontWeight::MEDIUM)
        .child(label.to_owned())
        .when_some(value, |d, value| d.child(figures(div()).child(value)))
}

/// The top line of a panel at the right. `back` and `close` are its buttons.
pub(crate) fn header(
    settings: &Settings,
    title: String,
    back: Option<Stateful<Div>>,
    close: Stateful<Div>,
) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_1()
        .h(settings.ui(44.))
        .pl(px(if back.is_some() { INSET } else { INSET + PAD }))
        .pr(px(INSET))
        .children(back)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(settings.title())
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(settings.heading(16.))
                .line_height(settings.heading(22.))
                .child(title),
        )
        .child(close)
}

/// Fades out a list where it goes on above or below. It belongs over the list,
/// in a relative parent of the same size, and lets clicks through.
pub(crate) fn more(scroll: gpui::ScrollHandle, style: Style) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            // The list was laid out before this paints, so its extent is current.
            let above = -scroll.offset().y;
            let below = scroll.max_offset().y - above;
            let ground = rgb(style.chrome);
            // Past the edge, or a rounded pixel of a row shows beyond it.
            let size = gpui::size(bounds.size.width, px(FADE + 1.));
            for (left, top, angle) in [
                (above, bounds.top() - px(1.), 0.),
                (below, bounds.bottom() - px(FADE), 180.),
            ] {
                if left > px(1.) {
                    window.paint_quad(gpui::fill(
                        gpui::Bounds::new(gpui::point(bounds.left(), top), size),
                        gpui::linear_gradient(
                            angle,
                            gpui::linear_color_stop(ground.opacity(0.), 0.),
                            gpui::linear_color_stop(ground, 1.),
                        ),
                    ));
                }
            }
        },
    )
    .absolute()
    .inset_0()
}

/// Brings a row into view together with its neighbour on the side it comes
/// from, so that the fade falls on the neighbour.
pub(crate) fn reveal(scroll: &gpui::ScrollHandle, index: usize) {
    let above = scroll
        .bounds_for_item(index)
        .is_some_and(|row| row.top() + scroll.offset().y < scroll.bounds().top());
    scroll.scroll_to_item(if above {
        index.saturating_sub(1)
    } else if scroll.bounds_for_item(index + 1).is_some() {
        index + 1
    } else {
        index
    });
}

/// The one look of a value that is on or off.
pub(crate) fn toggle(settings: &Settings, on: bool) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .rounded_full()
        .w(settings.ui(32.))
        .h(settings.ui(18.))
        .px(px(2.))
        .when(on, Div::justify_end)
        .bg(rgb(if on { 0x378b79 } else { 0x4a5b70 }))
        .child(
            div()
                .size(settings.ui(14.))
                .rounded_full()
                .bg(rgb(0xe2ebf6)),
        )
}
