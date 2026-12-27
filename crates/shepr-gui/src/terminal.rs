//! One canvas per surface. Keep coordinates in physical pixels until paint.
//! A glyph's advance never positions another cell, even with fallback fonts.
mod palette;
mod strokes;

use gpui::{
    Bounds, ContentMask, FontStyle, FontWeight, Hsla, LineLayout, Pixels, Size, TextRun, Window,
    fill, font, point, px, rgb, size,
};
pub(super) use palette::color;
pub(super) use palette::{BACKGROUND, FOREGROUND, theme};
use shepr_core::geometry::{BoundedGridSize, HostCell, HostGeometry};
use shepr_protocol::{
    CellData, ChromeRole, CursorShapeParam as Shape, FrameData, GridCellWidth, WireColor,
    WireStyleFlags as Flags,
};
use std::{collections::HashMap, sync::Arc};

pub(super) const FAMILY: &str = "JetBrains Mono";

use crate::settings::Face;

pub(super) struct Grid {
    family: gpui::SharedString,
    font_size: f32,
    scale: f32,
    width: f32,
    height: f32,
}

fn emoji_cluster(text: &str, span: u16) -> bool {
    !text.contains('\u{fe0e}')
        && (text.contains('\u{fe0f}')
            || (span > 1
                && matches!(
                    text.chars().next(),
                    Some('\u{2300}'..='\u{2bff}' | '\u{1f000}'..='\u{1faff}')
                )))
}

fn blinking(shape: Shape) -> bool {
    matches!(
        shape,
        Shape::BlinkingBar | Shape::BlinkingBlock | Shape::BlinkingUnderline
    )
}

pub(super) fn blinks(frame: &FrameData) -> bool {
    frame
        .cursor()
        .is_some_and(|c| c.visible && blinking(c.shape))
        || frame.cells().iter().any(|cell| {
            let flags = cell.style.flags;
            flags.contains(Flags::SLOW_BLINK) || flags.contains(Flags::RAPID_BLINK)
        })
}

impl Grid {
    pub(super) fn new(window: &Window, face: &Face) -> Self {
        let font_size = f32::from(face.size);
        let ts = window.text_system();
        let advance = ts
            .advance(
                ts.resolve_font(&font(face.family.clone())),
                px(font_size),
                'M',
            )
            .map_or(font_size * 0.6, |s| f32::from(s.width));
        Self::snapped(
            window.scale_factor(),
            advance,
            face.family.clone(),
            font_size,
        )
    }

    fn snapped(scale: f32, advance: f32, family: gpui::SharedString, font_size: f32) -> Self {
        Self {
            family,
            font_size,
            scale,
            width: (scale * advance).round().max(1.),
            height: (scale * font_size * 1.4).round().max(1.),
        }
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "whole cells and physical pixels saturate to the wire dimensions"
    )]
    pub(super) fn geometry(&self, size: Size<Pixels>) -> HostGeometry {
        let count =
            |extent: Pixels, cell: f32| ((f32::from(extent) * self.scale).round() / cell) as u16;
        let grid = BoundedGridSize::clamped(
            count(size.width, self.width),
            count(size.height, self.height),
        );
        HostGeometry::new(
            grid.grid(),
            HostCell::from_host(self.width as u32, self.height as u32, true),
        )
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "one-based physical pixel coordinates saturate at the window edge"
    )]
    pub(super) fn pixels(&self, position: gpui::Point<Pixels>) -> (u32, u32) {
        let axis = |p: Pixels| (f32::from(p) * self.scale).floor() as u32;
        (
            axis(position.x).saturating_add(1),
            axis(position.y).saturating_add(1),
        )
    }

    pub(super) fn line_height(&self) -> f32 {
        self.height / self.scale
    }

    pub(super) fn caret(&self, frame: &FrameData) -> Bounds<Pixels> {
        let (x, y) = frame.cursor().map_or((0, 0), |c| (c.x, c.y));
        let w = px(self.width / self.scale);
        let h = px(self.line_height());
        Bounds::new(point(w * f32::from(x), h * f32::from(y)), size(w, h))
    }

    pub(super) fn paint(
        &self,
        frame: &FrameData,
        bounds: Bounds<Pixels>,
        accent: WireColor,
        phase: u8,
        window: &mut Window,
    ) {
        let origin = bounds.origin.map(|v| (f32::from(v) * self.scale).round());
        let mut layouts = Layouts::default();
        let cursor = frame
            .cursor()
            .filter(|c| c.visible && (!blinking(c.shape) || phase < 2));
        let mut draw = |window: &mut Window| {
            for y in 0..frame.height() {
                let mut x = 0;
                while x < frame.width() {
                    let Some(cell) = frame.cell(x, y) else { break };
                    let mut span = columns(cell, frame.width() - x);
                    let joined = if !cell.symbol.is_ascii() {
                        joined_emoji(
                            frame,
                            cell,
                            x,
                            y,
                            &mut span,
                            cursor.filter(|c| c.y == y).map(|c| c.x),
                        )
                    } else {
                        None
                    };
                    let shape = cursor
                        .filter(|c| c.y == y && (x..x + span).contains(&c.x))
                        .map(|c| c.shape);
                    let area = Tile {
                        family: &self.family,
                        font_size: self.font_size,
                        x: origin.x + f32::from(x) * self.width,
                        y: origin.y + f32::from(y) * self.height,
                        span,
                        w: self.width * f32::from(span),
                        h: self.height,
                        scale: self.scale,
                    };
                    if let Some(cluster) = joined {
                        area.paint(
                            &cluster,
                            accent,
                            shape,
                            phase,
                            &mut Layouts::default(),
                            window,
                        );
                    } else {
                        area.paint(cell, accent, shape, phase, &mut layouts, window);
                    }
                    x += span;
                }
            }
        };
        // GPUI batches a layer by primitive kind, quads before sprites.
        // That is the right order for backgrounds and clipped glyphs.
        // Keep paint order for foreground strokes and combining marks.
        let foreground_cursor = cursor.is_some_and(|c| {
            matches!(
                c.shape,
                Shape::SteadyBar
                    | Shape::BlinkingBar
                    | Shape::SteadyUnderline
                    | Shape::BlinkingUnderline
            )
        });
        if !foreground_cursor
            && frame.cells().iter().all(|c| {
                c.style.underline == shepr_term::UnderlineStyle::None
                    && !c.style.flags.contains(Flags::CROSSED_OUT)
                    && (c.symbol.len() <= 1 || c.symbol.chars().nth(1).is_none())
            })
        {
            window.paint_layer(draw);
        } else {
            draw(window);
        }
    }
}

// The emulator attaches zero-width joiners to the previous lead and
// advances separately for each following pictograph. Merge only the paint
// tile. Copy, selections, cursor and the next glyph keep server coordinates.
fn joined_emoji(
    frame: &FrameData,
    first: &CellData,
    x: u16,
    y: u16,
    span: &mut u16,
    cursor: Option<u16>,
) -> Option<CellData> {
    let regional = |text: &str| matches!(text.chars().next(), Some('\u{1f1e6}'..='\u{1f1ff}'));
    if !matches!(
        first.grid_width,
        GridCellWidth::One | GridCellWidth::WideLead
    ) || !(emoji_cluster(&first.symbol, *span) || regional(&first.symbol))
    {
        return None;
    }
    let mut joined: Option<CellData> = None;
    while let Some(next) = frame.cell(x + *span, y) {
        let text = joined.as_ref().unwrap_or(first).symbol.as_str();
        let part = next.symbol.as_str();
        let end = x + *span + columns(next, frame.width() - x - *span);
        if !matches!(
            next.grid_width,
            GridCellWidth::One | GridCellWidth::WideLead
        ) || next.style != first.style
            || next.fg != first.fg
            || next.bg != first.bg
            || next.hyperlink != first.hyperlink
            || cursor.is_some_and(|pos| (x..end).contains(&pos))
            || part.contains('\u{fe0e}')
            || !(text.ends_with('\u{200d}') && emoji_cluster(part, 2)
                || matches!(part.chars().next(), Some('\u{1f3fb}'..='\u{1f3ff}'))
                || joined.is_none() && regional(text) && regional(part))
        {
            break;
        }
        let cluster = joined.get_or_insert_with(|| first.clone());
        cluster.symbol.push_str(part);
        *span = end - x;
    }
    joined
}

// Cache only this frame's distinct clusters. GPUI retains layouts between frames
// and owns the raster atlas. Foreground colours never enter the shaping key.
struct Layouts<'a> {
    ascii: [Option<Arc<LineLayout>>; 128],
    other: HashMap<(&'a str, bool, bool, u16), Arc<LineLayout>>,
}

impl Default for Layouts<'_> {
    fn default() -> Self {
        Self {
            ascii: std::array::from_fn(|_| None),
            other: HashMap::new(),
        }
    }
}

fn columns(cell: &CellData, remaining: u16) -> u16 {
    let count = shepr_surface::glyph_repair::columns(&cell.symbol, cell.grid_width);
    u16::try_from(count).unwrap_or(remaining).min(remaining)
}

struct Tile<'a> {
    family: &'a gpui::SharedString,
    font_size: f32,
    span: u16,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    scale: f32,
}

impl Tile<'_> {
    fn bounds(&self, x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(
            point(px((self.x + x) / self.scale), px((self.y + y) / self.scale)),
            size(px(w / self.scale), px(h / self.scale)),
        )
    }

    fn rect(&self, window: &mut Window, ink: Hsla, x: f32, y: f32, w: f32, h: f32) {
        window.paint_quad(fill(self.bounds(x, y, w, h), ink));
    }

    fn paint<'a>(
        &self,
        cell: &'a CellData,
        accent: WireColor,
        shape: Option<Shape>,
        phase: u8,
        layouts: &mut Layouts<'a>,
        window: &mut Window,
    ) {
        let flags = cell.style.flags;
        let focused = cell.fg == WireColor::Chrome(ChromeRole::BorderFocused);
        let mut fg = color(if focused { accent } else { cell.fg }, FOREGROUND);
        let mut bg = color(cell.bg, BACKGROUND);
        if flags.contains(Flags::REVERSED) {
            std::mem::swap(&mut fg, &mut bg);
        }
        if matches!(
            shape,
            Some(Shape::SteadyBlock | Shape::BlinkingBlock | Shape::Default)
        ) {
            fg = bg;
            bg = FOREGROUND;
            if fg == bg {
                fg = BACKGROUND;
            }
        }
        if bg != BACKGROUND {
            self.rect(window, rgb(bg).into(), 0., 0., self.w, self.h);
        }
        let mut ink: Hsla = rgb(fg).into();
        if flags.contains(Flags::DIM) {
            ink.a = 0.6;
        }
        if !flags.contains(Flags::HIDDEN)
            && !(flags.contains(Flags::SLOW_BLINK) && phase >= 2)
            && !(flags.contains(Flags::RAPID_BLINK) && phase % 2 == 1)
        {
            let text = cell.symbol.as_str();
            if !text.is_empty()
                && text != " "
                && cell.grid_width != GridCellWidth::WideTail
                && !self.stroke(text, ink, focused, window)
            {
                let bold = flags.contains(Flags::BOLD);
                let italic = flags.contains(Flags::ITALIC);
                let shape = || self.layout(text, bold, italic, window);
                let line = if let [byte] = text.as_bytes()
                    && !bold
                    && !italic
                    && self.span == 1
                {
                    layouts.ascii[usize::from(*byte)].get_or_insert_with(shape)
                } else {
                    layouts
                        .other
                        .entry((text, bold, italic, self.span))
                        .or_insert_with(shape)
                };
                // Titles share the border role but need text contrast.
                if cell.fg == WireColor::Chrome(ChromeRole::Border) {
                    ink = rgb(0x9cabbc).into();
                }
                self.glyphs(line, ink, window);
            }
            self.decorate(cell.style, ink, window);
        }
        let cursor = rgb(FOREGROUND).into();
        let thickness = (self.scale * 2.).round().max(1.);
        match shape {
            Some(Shape::SteadyBar | Shape::BlinkingBar) => {
                self.rect(window, cursor, 0., 0., thickness, self.h);
            }
            Some(Shape::SteadyUnderline | Shape::BlinkingUnderline) => {
                self.rect(window, cursor, 0., self.h - thickness, self.w, thickness);
            }
            _ => {}
        }
    }

    fn layout(&self, text: &str, bold: bool, italic: bool, window: &Window) -> Arc<LineLayout> {
        // GPUI can otherwise select a monochrome system fallback even
        // for emoji presentation. Keep text selectors and CJK on the
        // normal shaping path.
        let emoji = emoji_cluster(text, self.span);
        let mut face = font(if emoji {
            "shepr Emoji Set".into()
        } else {
            self.family.clone()
        });
        if !emoji && !text.is_ascii() {
            face.fallbacks = Some(crate::fonts::symbols());
        }
        if bold {
            face.weight = FontWeight::BOLD;
        }
        if italic {
            face.style = FontStyle::Italic;
        }
        let shape = |s: &str, size| {
            let run = TextRun {
                len: s.len(),
                font: face.clone(),
                color: rgb(FOREGROUND).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window.text_system().layout_line(s, px(size), &[run], None)
        };
        let font_size = if emoji {
            self.font_size + 2.
        } else {
            self.font_size
        };
        let mut line = shape(text, font_size);
        let mut rendered = text;
        // The platform shaper tries installed fallbacks first.
        if line.runs.is_empty()
            || line
                .runs
                .iter()
                .any(|r| r.glyphs.iter().any(|g| g.id.0 == 0))
        {
            rendered = crate::fonts::substitute(text);
            line = shape(rendered, self.font_size);
        }
        let width = f32::from(line.width) * self.scale;
        if width > self.w + 0.5 {
            line = shape(rendered, font_size * self.w / width);
        }
        line
    }

    fn glyphs(&self, line: &LineLayout, ink: Hsla, window: &mut Window) {
        let x = ((self.w - f32::from(line.width) * self.scale) * 0.5).round();
        let y = ((self.h + f32::from(line.ascent - line.descent) * self.scale) * 0.5).round();
        let base = point(px((self.x + x) / self.scale), px((self.y + y) / self.scale));
        window.with_content_mask(
            Some(ContentMask {
                bounds: self.bounds(0., 0., self.w, self.h),
            }),
            |window| {
                for run in &line.runs {
                    for glyph in &run.glyphs {
                        let at = base + glyph.position;
                        let _result = if glyph.is_emoji {
                            window.paint_emoji(at, run.font_id, glyph.id, line.font_size)
                        } else {
                            window.paint_glyph(at, run.font_id, glyph.id, line.font_size, ink)
                        };
                    }
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn joined_tiles_preserve_following_columns_and_selection_edges() {
        let mut frame = FrameData::blank(10, 4).expect("valid frame");
        for (x, symbol) in [(0, "\u{1f469}\u{200d}"), (2, "\u{1f4bb}"), (4, "\u{1f600}")] {
            let cell = &mut frame.cells_mut()[x];
            cell.symbol = symbol.into();
            cell.grid_width = GridCellWidth::WideLead;
            frame.cells_mut()[x + 1].grid_width = GridCellWidth::WideTail;
        }
        let join = |frame: &FrameData, cursor| {
            let mut span = 2;
            let tile = joined_emoji(frame, &frame.cells()[0], 0, 0, &mut span, cursor);
            (tile, span)
        };
        let (tile, span) = join(&frame, None);
        assert_eq!(span, 4);
        assert_eq!(tile.expect("one tile").symbol, "\u{1f469}\u{200d}\u{1f4bb}");
        assert_eq!(join(&frame, Some(2)).1, 2);
        frame.cells_mut()[2].bg = WireColor::Blue;
        assert_eq!(join(&frame, None).1, 2);
    }

    #[test]
    fn emoji_presentation_respects_text_selectors_and_grid_width() {
        assert!(emoji_cluster("\u{1f600}", 2));
        assert!(emoji_cluster("\u{2764}\u{fe0f}", 1));
        assert!(!emoji_cluster("\u{2764}\u{fe0e}", 2));
        assert!(!emoji_cluster("\u{754c}", 2));
        assert!(!emoji_cluster("\u{2500}", 1));
    }

    #[test]
    fn pane_width_wins_over_the_font_and_chrome_uses_graphemes() {
        let mut cell = CellData::blank();
        cell.symbol = "\u{754c}".into();
        assert_eq!(columns(&cell, 10), 2);
        cell.grid_width = GridCellWidth::One;
        assert_eq!(columns(&cell, 10), 1);
        cell.symbol = "a".into();
        cell.grid_width = GridCellWidth::WideLead;
        assert_eq!(columns(&cell, 10), 2);
        assert_eq!(columns(&cell, 1), 1);
    }

    #[test]
    fn resizing_changes_grid_and_input_bounds_together() {
        let grid = Grid::snapped(1., 12., FAMILY.into(), 20.);
        let geo = grid.geometry(size(px(960.), px(560.)));
        assert_eq!((geo.cols(), geo.rows()), (80, 20));
        let frame = FrameData::blank(80, 20).expect("frame");
        assert_eq!(grid.caret(&frame).size, size(px(12.), px(28.)));
        assert_eq!(grid.pixels(point(px(12.), px(28.))), (13, 29));
    }

    #[test]
    fn fractional_scale_uses_one_device_grid_for_pty_and_paint() {
        let grid = Grid::snapped(1.25, 9.03, FAMILY.into(), 15.);
        let geo = grid.geometry(size(px(960.), px(624.)));
        assert_eq!((geo.cols(), geo.rows()), (109, 30));
        assert_eq!(geo.cell(), HostCell::from_host(11, 26, true));
    }
}
