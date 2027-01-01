//! Frame blitting - renders FrameData to the terminal using diff-based updates.
//!
//! The blitting strategy:
//! 1. On the first frame, write the entire buffer (full redraw).
//! 2. On subsequent frames, diff against the last frame and only write
//!    the cells that changed.
//! 3. Wrap each frame in synchronized output so terminals that support it do
//!    not expose intermediate cursor positions while the frame is painted.
//! 4. Before writing any cells, hide the cursor to avoid stray cursor
//!    artifacts on terminals that render the hardware cursor at intermediate
//!    `CUP` positions during the frame stream.
//! 5. After writing all changed cells, restore the final cursor visibility
//!    and position from `frame.cursor`.
//! 6. Repeat the final cursor anchor after ending synchronized output so
//!    external IMEs, which may not observe cursor moves made inside a
//!    synchronized block, can place candidate windows at the real input
//!    position.
//!
//! Escape sequences used:
//! - `CSI H` (CUP) - move cursor to (row, col)
//! - `CSI m` (SGR) - set graphic rendition (colors, bold, etc.)
//! - `CSI ? 2026 h/l` - begin/end synchronized output
//! - `CSI ? 25 h/l` - show/hide cursor
//! - `CSI Ps SP q` - DECSCUSR cursor shape
//! - `CSI 2 J` - clear screen before the first full redraw
//! - `OSC 8 ; ; <uri> ST` - hyperlinks
//!
//! Clipboard (OSC 52) output is not written here; it travels as its own
//! `ServerMessage::Clipboard`.
//!
//! The goal is minimal output: skip unchanged cells, batch adjacent changes,
//! and minimize cursor movement.

use std::cmp;
use std::io::{self, Write};

use shepr_term::width::text_width;

use shepr_protocol::{
    CellData, CursorShapeParam, CursorState, FrameData, GridCellWidth, PaneSurfacePatchRow,
    WireColor, WireStyle, WireStyleFlags,
};

/// Keep the table used for emission beside the exact frame used for future
/// comparisons. Even an unlinked patch can restore a linked neighbour.
struct PaintedFrame {
    frame: FrameData,
    links: Vec<Option<String>>,
}

impl PaintedFrame {
    fn new(frame: FrameData) -> Self {
        let links = frame
            .hyperlinks()
            .iter()
            .map(|uri| sanitized_hyperlink_uri(uri))
            .collect();
        Self { frame, links }
    }

    fn link(&self, cell: &CellData) -> Option<&str> {
        self.links.get(cell.hyperlink? as usize)?.as_deref()
    }
}

/// A presentation holds exclusive access from diff selection to host flush.
/// Only the exact frame or spans just written can advance the baseline.
#[derive(Default)]
pub struct BlitEncoder {
    last_frame: Option<PaintedFrame>,
    cursor: CursorMemory,
}

struct CursorMemory {
    visible: Option<(u16, u16)>,
    // None means a partial write may have changed both shape and screen.
    shape: Option<CursorShapeParam>,
}

impl Default for CursorMemory {
    fn default() -> Self {
        // setup_terminal writes and flushes DECSCUSR 0 before the first frame.
        Self {
            visible: None,
            shape: Some(CursorShapeParam::Default),
        }
    }
}

impl BlitEncoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn present_frame(
        &mut self,
        writer: &mut dyn Write,
        frame: FrameData,
        repaint: bool,
    ) -> io::Result<()> {
        let current = PaintedFrame::new(frame);
        let previous = self.last_frame.as_ref().filter(|last| {
            !repaint
                && self.cursor.shape.is_some()
                && frame_size(&last.frame) == frame_size(&current.frame)
        });
        let source = CellPaintSource {
            current: &current,
            previous,
            patch_rows: None,
        };
        self.cursor.present(
            writer,
            &source,
            current.frame.cursor(),
            self.last_frame.is_none(),
        )?;
        self.last_frame = Some(current);
        Ok(())
    }

    /// False requests a full composition without touching the host.
    pub fn present_patch(
        &mut self,
        writer: &mut dyn Write,
        rows: &[PaneSurfacePatchRow],
        cursor: Option<CursorState>,
    ) -> io::Result<bool> {
        let Some(last) = self.last_frame.as_mut() else {
            return Ok(false);
        };
        if self.cursor.shape.is_none() || !patch_rows_fit(&last.frame, rows) {
            return Ok(false);
        }
        // Metadata revisions need no output. A visible cursor always reasserts
        // its position and visibility.
        if rows.is_empty()
            && cursor.as_ref() == last.frame.cursor()
            && cursor.as_ref().is_none_or(|cursor| !cursor.visible)
        {
            return Ok(true);
        }
        let painted = &*last;
        let source = CellPaintSource {
            current: painted,
            previous: Some(painted),
            patch_rows: Some(rows),
        };
        self.cursor
            .present(writer, &source, cursor.as_ref(), false)?;

        // patch_rows_fit checked these spans against this fixed-size grid.
        let width = usize::from(last.frame.width());
        for row in rows {
            let start = usize::from(row.y) * width + usize::from(row.x);
            last.frame.cells_mut()[start..start + row.cells.len()].clone_from_slice(&row.cells);
        }
        last.frame.set_cursor(cursor);
        Ok(true)
    }
}

// ---------------------------------------------------------------------------
// Color → escape sequence
// ---------------------------------------------------------------------------

/// Returns a foreground SGR fragment for a typed wire color.
fn sgr_color(color: WireColor) -> shepr_term::seq::SgrColor {
    use shepr_term::seq::SgrColor;
    match color {
        // Composition resolves every chrome role; one that slipped through
        // draws in the terminal's default rather than a guessed colour.
        WireColor::Reset | WireColor::Chrome(_) => SgrColor::Default,
        WireColor::Indexed(index) => SgrColor::Indexed(index),
        WireColor::Rgb(r, g, b) => SgrColor::Rgb(shepr_term::RgbColor { r, g, b }),
        named => SgrColor::Named(match named {
            WireColor::Black => 0,
            WireColor::Red => 1,
            WireColor::Green => 2,
            WireColor::Yellow => 3,
            WireColor::Blue => 4,
            WireColor::Magenta => 5,
            WireColor::Cyan => 6,
            WireColor::Gray => 7,
            WireColor::DarkGray => 8,
            WireColor::LightRed => 9,
            WireColor::LightGreen => 10,
            WireColor::LightYellow => 11,
            WireColor::LightBlue => 12,
            WireColor::LightMagenta => 13,
            WireColor::LightCyan => 14,
            WireColor::White => 15,
            _ => return SgrColor::Default,
        }),
    }
}

fn style_parts(style: WireStyle, mut emit: impl FnMut(&'static str)) {
    for (flag, param) in [
        (WireStyleFlags::BOLD, "1"),
        (WireStyleFlags::DIM, "2"),
        (WireStyleFlags::ITALIC, "3"),
    ] {
        if style.flags.contains(flag) {
            emit(param);
        }
    }
    if let Some(param) = style.underline.sgr_param() {
        emit(param);
    }
    for (flag, param) in [
        (WireStyleFlags::SLOW_BLINK, "5"),
        (WireStyleFlags::RAPID_BLINK, "6"),
        (WireStyleFlags::REVERSED, "7"),
        (WireStyleFlags::HIDDEN, "8"),
        (WireStyleFlags::CROSSED_OUT, "9"),
    ] {
        if style.flags.contains(flag) {
            emit(param);
        }
    }
}

fn write_sgr(out: &mut Vec<u8>, fg: WireColor, bg: WireColor, style: WireStyle) -> io::Result<()> {
    use shepr_term::seq::{ColorParam, ColorSlot};
    out.extend_from_slice(b"\x1b[0");
    style_parts(style, |param| {
        out.push(b';');
        out.extend_from_slice(param.as_bytes());
    });
    write!(
        out,
        ";{};{}m",
        ColorParam(ColorSlot::Foreground, sgr_color(fg)),
        ColorParam(ColorSlot::Background, sgr_color(bg))
    )
}

// ---------------------------------------------------------------------------
// Cell comparison
// ---------------------------------------------------------------------------

fn frame_cell_index(frame: &FrameData, x: u16, y: u16) -> Option<usize> {
    (x < frame.width() && y < frame.height())
        .then(|| usize::from(y) * usize::from(frame.width()) + usize::from(x))
}

/// Whether `rows` may be drawn over `frame`: they obey the shared span rule and
/// neither the new cells nor the cells they replace carry a hyperlink.
fn patch_rows_fit(frame: &FrameData, rows: &[PaneSurfacePatchRow]) -> bool {
    shepr_protocol::validate_patch_rows(frame.width(), frame.height(), rows).is_ok()
        && rows
            .iter()
            .all(|row| patch_row_has_no_hyperlinks(frame, row))
}

fn patch_row_has_no_hyperlinks(frame: &FrameData, row: &PaneSurfacePatchRow) -> bool {
    if row.cells.iter().any(|cell| cell.hyperlink.is_some()) {
        return false;
    }
    let start = usize::from(row.y) * usize::from(frame.width()) + usize::from(row.x);
    let end = start + row.cells.len();
    frame
        .cells()
        .get(start..end)
        .is_some_and(|cells| cells.iter().all(|cell| cell.hyperlink.is_none()))
}

impl CursorMemory {
    fn present(
        &mut self,
        writer: &mut dyn Write,
        source: &CellPaintSource<'_>,
        cursor: Option<&CursorState>,
        clear: bool,
    ) -> io::Result<()> {
        let mut bytes = Vec::new();
        let mut visible = self.visible;
        let host =
            resolve_host_cursor_state(frame_size(&source.current.frame), cursor, &mut visible);
        // Hide before the first CUP and clear any OSC 8 link left by an
        // interrupted write or an outer terminal.
        write!(
            bytes,
            "{}{}\x1b]8;;\x1b\\",
            shepr_term::seq::DecSet(shepr_term::DecMode::SynchronizedOutput, true),
            shepr_term::seq::DecSet(shepr_term::DecMode::ShowCursor, false)
        )?;
        if clear {
            bytes.write_all(b"\x1b[2J")?;
        }
        write_frame_cells(&mut bytes, source)?;

        // Park even a hidden cursor deliberately. IMEs can miss moves inside
        // synchronized output, so repeat only position and visibility outside.
        write_cursor_position(&mut bytes, host.position)?;
        if self.shape != Some(host.shape) {
            write!(bytes, "\x1b[{} q", host.shape as u8)?;
        }
        let visibility = shepr_term::seq::DecSet(shepr_term::DecMode::ShowCursor, host.visible);
        write!(
            bytes,
            "{}{}",
            visibility,
            shepr_term::seq::DecSet(shepr_term::DecMode::SynchronizedOutput, false)
        )?;
        write_cursor_position(&mut bytes, host.position)?;
        write!(bytes, "{visibility}")?;

        // Any prefix, including DECSCUSR, may reach the host on failure.
        self.shape = None;
        writer.write_all(&bytes)?;
        writer.flush()?;
        self.visible = visible;
        self.shape = Some(host.shape);
        Ok(())
    }
}

/// Grapheme width of a cell's symbol. Client composition uses [`text_width`]
/// directly for chrome and the explicit grid width for pane cells.
pub fn cell_width(cell: &CellData) -> usize {
    text_width(&cell.symbol)
}

fn cell_grid_width(cell: &CellData) -> usize {
    match cell.grid_width {
        GridCellWidth::Grapheme => text_width(&cell.symbol),
        GridCellWidth::One | GridCellWidth::WideTail => 1,
        GridCellWidth::WideLead => 2,
    }
}

/// A frame's column and row counts.
fn frame_size(frame: &FrameData) -> (u16, u16) {
    (frame.width(), frame.height())
}

#[derive(Clone, Copy)]
struct HostCursorState {
    position: (u16, u16),
    visible: bool,
    shape: CursorShapeParam,
}

fn resolve_host_cursor_state(
    size: (u16, u16),
    cursor: Option<&CursorState>,
    last_visible_cursor: &mut Option<(u16, u16)>,
) -> HostCursorState {
    if let Some(cursor) = cursor {
        if cursor.visible {
            let position = clamp_cursor_position(size, cursor.x, cursor.y);
            *last_visible_cursor = Some(position);
            return HostCursorState {
                position,
                visible: true,
                shape: cursor.shape,
            };
        }

        let position = clamp_cursor_position(size, cursor.x, cursor.y);
        return HostCursorState {
            position,
            visible: false,
            shape: cursor.shape,
        };
    }

    let position = (*last_visible_cursor).map_or_else(
        || default_hidden_cursor_position(size),
        |(x, y)| clamp_cursor_position(size, x, y),
    );
    HostCursorState {
        position,
        visible: false,
        shape: CursorShapeParam::Default,
    }
}

fn default_hidden_cursor_position((width, height): (u16, u16)) -> (u16, u16) {
    (width.saturating_sub(1), height.saturating_sub(1))
}

fn clamp_cursor_position((width, height): (u16, u16), x: u16, y: u16) -> (u16, u16) {
    (
        x.min(width.saturating_sub(1)),
        y.min(height.saturating_sub(1)),
    )
}

fn write_cursor_position(writer: &mut Vec<u8>, (x, y): (u16, u16)) -> io::Result<()> {
    // CUP: move cursor to (row+1, col+1) - 1-based.
    write!(writer, "\x1b[{};{}H", y + 1, x + 1)
}

fn sanitized_hyperlink_uri(uri: &str) -> Option<String> {
    let sanitized: String = uri.chars().filter(|ch| !ch.is_control()).collect();
    (!sanitized.is_empty()).then_some(sanitized)
}

fn write_hyperlink_if_changed<'a>(
    writer: &mut Vec<u8>,
    active: &mut Option<&'a str>,
    requested: Option<&'a str>,
) -> io::Result<()> {
    if *active == requested {
        return Ok(());
    }

    if active.is_some() {
        writer.write_all(b"\x1b]8;;\x1b\\")?;
    }
    *active = requested;
    if let Some(uri) = requested {
        write!(writer, "\x1b]8;;{uri}\x1b\\")?;
    }
    Ok(())
}

fn write_cell<'a>(
    writer: &mut Vec<u8>,
    cursor_position: Option<(u16, u16)>,
    cell: &CellData,
    state: &mut CellWriterState<'a>,
    current: &'a PaintedFrame,
) -> io::Result<()> {
    if let Some(position) = cursor_position {
        write_cursor_position(writer, position)?;
    }

    let style = (cell.fg, cell.bg, cell.style);
    if state.last_style != Some(style) {
        write_sgr(writer, cell.fg, cell.bg, cell.style)?;
        state.last_style = Some(style);
    }

    write_hyperlink_if_changed(writer, &mut state.active_hyperlink, current.link(cell))?;
    writer.write_all(cell.symbol.as_bytes())
}

/// Compare emitted URIs because indices are local to a frame.
fn cells_visually_equal(
    cell: &CellData,
    link: Option<&str>,
    old: &CellData,
    old_link: Option<&str>,
) -> bool {
    cell.symbol == old.symbol
        && cell.grid_width == old.grid_width
        && cell.fg == old.fg
        && cell.bg == old.bg
        && cell.style == old.style
        && link == old_link
}

#[derive(Default)]
struct CellWriterState<'a> {
    last_style: Option<(WireColor, WireColor, WireStyle)>,
    active_hyperlink: Option<&'a str>,
    invalidated: usize,
    to_skip: usize,
}

struct CellPaintSource<'a> {
    current: &'a PaintedFrame,
    previous: Option<&'a PaintedFrame>,
    patch_rows: Option<&'a [PaneSurfacePatchRow]>,
}

fn write_frame_cells(writer: &mut Vec<u8>, source: &CellPaintSource<'_>) -> io::Result<()> {
    let frame = &source.current.frame;
    let mut state = CellWriterState::default();
    if let Some(rows) = source.patch_rows {
        for (index, row) in rows.iter().enumerate() {
            // Validated spans are sorted and disjoint. Only the next span
            // can supply the column immediately after this one.
            let touching = rows.get(index + 1).is_some_and(|next| {
                next.y == row.y && usize::from(next.x) == usize::from(row.x) + row.cells.len()
            });
            paint_row_cells(
                writer, source, row.y, row.x, &row.cells, touching, &mut state,
            )?;
        }
    } else {
        for row in 0..frame.height() {
            let start = usize::from(row) * usize::from(frame.width());
            let end = start + usize::from(frame.width());
            paint_row_cells(
                writer,
                source,
                row,
                0,
                &frame.cells()[start..end],
                false,
                &mut state,
            )?;
        }
    }
    write_hyperlink_if_changed(writer, &mut state.active_hyperlink, None)?;
    // Full paints establish a known style even for an empty frame.
    if source.previous.is_none() || state.last_style.is_some() {
        writer.write_all(b"\x1b[0m")?;
    }
    Ok(())
}

/// Carry spill and wide-tail coverage across touching spans of the same row.
fn paint_row_cells<'a>(
    writer: &mut Vec<u8>,
    source: &CellPaintSource<'a>,
    row: u16,
    start_col: u16,
    cells: &[CellData],
    touching: bool,
    state: &mut CellWriterState<'a>,
) -> io::Result<()> {
    let mut next_inline_col = None;
    let full_paint = source.previous.is_none();
    let frame = &source.current.frame;

    for (offset, cell) in cells.iter().enumerate() {
        // The frame or patch validator guarantees that this position fits.
        let col = start_col + u16::try_from(offset).unwrap_or(u16::MAX);
        if full_paint && state.to_skip > 0 {
            state.to_skip -= 1;
            continue;
        }
        let previous_cell = source.previous.and_then(|previous| {
            frame_cell_index(&previous.frame, col, row)
                .and_then(|index| previous.frame.cells().get(index))
        });
        let same = source
            .previous
            .zip(previous_cell)
            .is_some_and(|(previous, old)| {
                cells_visually_equal(cell, source.current.link(cell), old, previous.link(old))
            });
        let grid_width = cell_grid_width(cell);
        let previous_width = previous_cell.map_or(0, cell_width);
        let affected_width = cmp::max(cell_width(cell), previous_width);

        if (!same || state.invalidated > 0) && state.to_skip == 0 {
            let cursor_position = (next_inline_col != Some(col)
                || (!full_paint && state.invalidated > 0))
                .then_some((col, row));
            write_cell(writer, cursor_position, cell, state, source.current)?;

            if source.patch_rows.is_some()
                && affected_width > grid_width
                && offset + 1 == cells.len()
                && !touching
                && let Some(next_index) = frame_cell_index(frame, col + 1, row)
            {
                // Restore an omitted successor from the committed frame.
                write_cell(
                    writer,
                    Some((col + 1, row)),
                    &frame.cells()[next_index],
                    state,
                    source.current,
                )?;
            }

            next_inline_col =
                (cell.symbol.is_ascii() && grid_width == 1).then_some(col.saturating_add(1));
        }

        state.to_skip = grid_width.saturating_sub(1);
        state.invalidated = cmp::max(affected_width, state.invalidated).saturating_sub(1);
    }
    if !touching {
        state.to_skip = 0;
        state.invalidated = 0;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_protocol::{CellData, CursorState};

    impl BlitEncoder {
        fn is_current(&self, frame: &FrameData) -> bool {
            self.last_frame
                .as_ref()
                .is_some_and(|last| &last.frame == frame)
        }
    }

    fn color_to_sgr_fg(color: WireColor) -> String {
        shepr_term::seq::ColorParam(shepr_term::seq::ColorSlot::Foreground, sgr_color(color))
            .to_string()
    }

    fn color_to_sgr_bg(color: WireColor) -> String {
        shepr_term::seq::ColorParam(shepr_term::seq::ColorSlot::Background, sgr_color(color))
            .to_string()
    }

    fn style_to_sgr_parts(style: WireStyle) -> Vec<&'static str> {
        let mut parts = Vec::new();
        style_parts(style, |param| parts.push(param));
        parts
    }

    fn build_sgr(fg: WireColor, bg: WireColor, style: WireStyle) -> String {
        let mut out = Vec::new();
        write_sgr(&mut out, fg, bg, style).expect("SGR");
        String::from_utf8(out).expect("ASCII SGR")
    }

    /// Output-frame placement width comes from the pane's grid or, for chrome,
    /// from Ratatui's grapheme convention.
    fn frame_cell_width(frame: &FrameData, col: u16, row: u16) -> usize {
        frame_cell_index(frame, col, row)
            .and_then(|index| frame.cells().get(index))
            .map_or(0, cell_grid_width)
    }

    /// Blits a frame to a writer, diffing against the previous frame.
    fn blit_frame_to(mut writer: impl Write, frame: &FrameData, prev: Option<&FrameData>) {
        let mut encoder = BlitEncoder::new();
        if let Some(prev) = prev {
            encoder
                .present_frame(&mut io::sink(), prev.clone(), false)
                .expect("baseline");
        }
        encoder
            .present_frame(&mut writer, frame.clone(), false)
            .expect("frame");
    }

    use shepr_term::UnderlineStyle;

    const WIDE_GRAPHEME: &str = "\u{1F4A1}";
    const HALFWIDTH_VOICED_KANA: &str = "ｶ\u{ff9e}";

    fn make_cell(symbol: &str, fg: WireColor, bg: WireColor, style: WireStyle) -> CellData {
        CellData {
            symbol: symbol.into(),
            grid_width: GridCellWidth::Grapheme,
            fg,
            bg,
            style,
            hyperlink: None,
        }
    }

    fn default_cell(symbol: &str) -> CellData {
        make_cell(
            symbol,
            WireColor::Reset,
            WireColor::Reset,
            WireStyle::default(),
        )
    }

    fn pane_cell(symbol: &str, grid_width: GridCellWidth) -> CellData {
        let mut cell = default_cell(symbol);
        cell.grid_width = grid_width;
        cell
    }

    fn make_frame(width: u16, height: u16, cells: Vec<CellData>) -> FrameData {
        make_frame_with_cursor(width, height, cells, None)
    }

    fn make_frame_with_cursor(
        width: u16,
        height: u16,
        cells: Vec<CellData>,
        cursor: Option<CursorState>,
    ) -> FrameData {
        FrameData::new(cells, width, height, cursor, Vec::new()).expect("test frame")
    }

    /// A frame whose link table holds `uris`; cells may link them.
    fn make_linked_frame(
        width: u16,
        height: u16,
        cells: Vec<CellData>,
        uris: &[&str],
    ) -> FrameData {
        FrameData::new(
            cells,
            width,
            height,
            None,
            uris.iter().map(|uri| (*uri).to_owned()).collect(),
        )
        .expect("test frame")
    }

    #[test]
    fn full_diff_and_patch_keep_a_space_after_a_narrow_vs16_pane_cell() {
        let frame = make_frame(
            2,
            1,
            vec![
                pane_cell("\u{26a0}\u{fe0f}", GridCellWidth::One),
                pane_cell(" ", GridCellWidth::One),
            ],
        );
        let mut full = Vec::new();
        blit_frame_to(&mut full, &frame, None);
        let full = String::from_utf8(full).expect("test precondition");
        assert!(full.contains("\u{26a0}\u{fe0f}\x1b[1;2H "));

        let previous = make_frame(
            2,
            1,
            vec![
                pane_cell("A", GridCellWidth::One),
                pane_cell(" ", GridCellWidth::One),
            ],
        );
        let mut encoder = BlitEncoder::new();
        encoder
            .present_frame(&mut io::sink(), previous.clone(), false)
            .expect("baseline");
        let mut diff = Vec::new();
        blit_frame_to(&mut diff, &frame, Some(&previous));
        let diff_text = std::str::from_utf8(&diff).expect("test precondition");
        assert!(diff_text.contains("\u{26a0}\u{fe0f}\x1b[1;2H "));

        let rows = [PaneSurfacePatchRow {
            x: 0,
            y: 0,
            cells: vec![pane_cell("\u{26a0}\u{fe0f}", GridCellWidth::One)],
        }];
        let mut patch = Vec::new();
        assert!(
            encoder
                .present_patch(&mut patch, &rows, None)
                .expect("patch")
        );
        assert_eq!(patch, diff);

        let mut encoder = BlitEncoder::new();
        encoder
            .present_frame(&mut io::sink(), previous, false)
            .expect("baseline");
        let adjacent = [
            rows[0].clone(),
            PaneSurfacePatchRow {
                x: 1,
                y: 0,
                cells: vec![pane_cell(" ", GridCellWidth::One)],
            },
        ];
        patch.clear();
        assert!(
            encoder
                .present_patch(&mut patch, &adjacent, None)
                .expect("patch")
        );
        assert_eq!(patch, diff);
    }

    #[test]
    fn narrow_vs16_pane_cell_keeps_one_column_width_at_the_row_edge() {
        let frame = make_frame(
            1,
            1,
            vec![pane_cell("\u{26a0}\u{fe0f}", GridCellWidth::One)],
        );
        assert_eq!(text_width("\u{26a0}\u{fe0f}"), 2);
        assert_eq!(frame_cell_width(&frame, 0, 0), 1);

        let mut full = Vec::new();
        blit_frame_to(&mut full, &frame, None);
        assert!(
            String::from_utf8(full)
                .expect("test precondition")
                .contains("\u{26a0}\u{fe0f}")
        );
    }

    #[test]
    fn pane_wide_cells_use_their_empty_spacer_for_placement() {
        let frame = make_frame(
            3,
            1,
            vec![
                default_cell(WIDE_GRAPHEME),
                default_cell(""),
                default_cell("Z"),
            ],
        );
        let mut output = Vec::new();
        blit_frame_to(&mut output, &frame, None);
        let output = String::from_utf8(output).expect("test precondition");

        assert!(output.contains("\x1b[1;1H"));
        assert!(!output.contains("\x1b[1;2H"));
        assert!(output.contains("\x1b[1;3H"));
    }

    fn linked_cell(symbol: &str, index: u32) -> CellData {
        let mut cell = default_cell(symbol);
        cell.hyperlink = Some(index);
        cell
    }

    #[test]
    fn color_to_sgr_fg_named_colors() {
        assert_eq!(color_to_sgr_fg(WireColor::Reset), "39");
        assert_eq!(color_to_sgr_fg(WireColor::Black), "30");
        assert_eq!(color_to_sgr_fg(WireColor::Red), "31");
        assert_eq!(color_to_sgr_fg(WireColor::White), "97");
    }

    #[test]
    fn color_to_sgr_fg_indexed() {
        assert_eq!(color_to_sgr_fg(WireColor::Indexed(171)), "38;5;171");
    }

    #[test]
    fn color_to_sgr_fg_rgb() {
        assert_eq!(
            color_to_sgr_fg(WireColor::Rgb(255, 128, 64)),
            "38;2;255;128;64"
        );
    }

    #[test]
    fn color_to_sgr_bg_named_colors() {
        assert_eq!(color_to_sgr_bg(WireColor::Reset), "49");
        assert_eq!(color_to_sgr_bg(WireColor::Black), "40");
        assert_eq!(color_to_sgr_bg(WireColor::White), "107");
    }

    #[test]
    fn color_to_sgr_bg_rgb() {
        assert_eq!(
            color_to_sgr_bg(WireColor::Rgb(255, 128, 64)),
            "48;2;255;128;64"
        );
    }

    #[test]
    fn style_to_sgr_parts_bold() {
        let parts = style_to_sgr_parts(WireStyle {
            flags: WireStyleFlags::BOLD,
            ..WireStyle::default()
        });
        assert!(parts.contains(&"1"));
    }

    #[test]
    fn style_to_sgr_parts_italic() {
        let parts = style_to_sgr_parts(WireStyle {
            flags: WireStyleFlags::ITALIC,
            ..WireStyle::default()
        });
        assert!(parts.contains(&"3"));
    }

    #[test]
    fn style_to_sgr_parts_empty() {
        let parts = style_to_sgr_parts(WireStyle::default());
        assert!(parts.is_empty());
    }

    #[test]
    fn build_sgr_produces_valid_sequence() {
        let sgr = build_sgr(
            WireColor::Red,
            WireColor::Black,
            WireStyle {
                flags: WireStyleFlags::BOLD,
                ..WireStyle::default()
            },
        );
        assert!(sgr.starts_with("\x1b["));
        assert!(sgr.ends_with("m"));
        assert!(sgr.contains("0")); // reset existing style first
        assert!(sgr.contains("1")); // bold
        assert!(sgr.contains("31")); // fg red
        assert!(sgr.contains("40")); // bg black
    }

    #[test]
    fn build_sgr_resets_previous_modifiers_when_cell_is_plain() {
        assert_eq!(
            build_sgr(WireColor::Reset, WireColor::Reset, WireStyle::default()),
            "\x1b[0;39;49m"
        );
    }

    #[test]
    fn repeated_and_equivalent_styles_keep_text_and_link_changes() {
        let mut cells = vec![
            default_cell("a"),
            default_cell("b"),
            default_cell("c"),
            make_cell("d", WireColor::Red, WireColor::Reset, WireStyle::default()),
            default_cell("e"),
        ];
        cells[1].hyperlink = Some(0);
        let frame = make_linked_frame(5, 1, cells, &["https://example.com"]);
        let mut output = Vec::new();
        let source = CellPaintSource {
            current: &PaintedFrame::new(frame),
            previous: None,
            patch_rows: None,
        };
        write_frame_cells(&mut output, &source).expect("writing into a Vec cannot fail");
        assert_eq!(
            String::from_utf8(output).expect("test precondition"),
            "\x1b[1;1H\x1b[0;39;49ma\x1b]8;;https://example.com\x1b\\b\x1b]8;;\x1b\\c\x1b[0;31;49md\x1b[0;39;49me\x1b[0m"
        );
    }

    #[test]
    fn build_sgr_preserves_curly_underline_style() {
        assert_eq!(
            build_sgr(
                WireColor::Reset,
                WireColor::Reset,
                WireStyle {
                    underline: UnderlineStyle::Curly,
                    ..WireStyle::default()
                }
            ),
            "\x1b[0;4:3;39;49m"
        );
    }

    #[test]
    fn visually_equal_cells_match() {
        let a = make_cell("A", WireColor::Red, WireColor::Black, WireStyle::default());
        let b = make_cell("A", WireColor::Red, WireColor::Black, WireStyle::default());
        assert!(cells_visually_equal(&a, None, &b, None));
    }

    #[test]
    fn visually_different_symbols_do_not_match() {
        let a = make_cell("A", WireColor::Red, WireColor::Black, WireStyle::default());
        let b = make_cell("B", WireColor::Red, WireColor::Black, WireStyle::default());
        assert!(!cells_visually_equal(&a, None, &b, None));
    }

    #[test]
    fn visually_different_colors_do_not_match() {
        let a = make_cell("A", WireColor::Red, WireColor::Black, WireStyle::default());
        let b = make_cell(
            "A",
            WireColor::Green,
            WireColor::Black,
            WireStyle::default(),
        );
        assert!(!cells_visually_equal(&a, None, &b, None));
    }

    #[test]
    fn blit_frame_hides_cursor_before_full_redraw_writes() {
        let frame = make_frame(
            2,
            2,
            vec![
                default_cell("H"),
                default_cell("i"),
                default_cell("!"),
                default_cell(" "),
            ],
        );

        let mut output = Vec::new();
        blit_frame_to(&mut output, &frame, None);

        let output_str = String::from_utf8(output).expect("test precondition");
        assert!(
            output_str.starts_with("\x1b[?2026h\x1b[?25l"),
            "should hide cursor inside synchronized frame painting during full redraw"
        );
    }

    #[test]
    fn blit_frame_hides_cursor_before_diff_writes() {
        let prev = make_frame(
            2,
            2,
            vec![
                default_cell("H"),
                default_cell("i"),
                default_cell("!"),
                default_cell(" "),
            ],
        );

        let curr = make_frame(
            2,
            2,
            vec![
                default_cell("X"), // Changed
                default_cell("i"), // Same
                default_cell("!"), // Same
                default_cell(" "), // Same
            ],
        );

        let mut output = Vec::new();
        blit_frame_to(&mut output, &curr, Some(&prev));

        let output_str = String::from_utf8(output).expect("test precondition");
        assert!(
            output_str.starts_with("\x1b[?2026h\x1b[?25l"),
            "should hide cursor inside synchronized frame painting during diff"
        );
    }

    #[test]
    fn blit_frame_wraps_frame_in_synchronized_output() {
        let frame = make_frame(1, 1, vec![default_cell("A")]);

        let mut output = Vec::new();
        blit_frame_to(&mut output, &frame, None);

        let output_str = String::from_utf8(output).expect("test precondition");
        assert!(
            output_str.starts_with("\x1b[?2026h\x1b[?25l"),
            "should begin synchronized output before frame writes"
        );
        let sync_end = output_str
            .find("\x1b[?2026l")
            .expect("should end synchronized output after frame writes");
        assert!(
            sync_end > 0,
            "should end synchronized output after frame writes"
        );
    }

    #[test]
    fn blit_frame_begins_sync_before_hiding_cursor_after_visible_cursor_repeat() {
        let visible = make_frame_with_cursor(
            3,
            3,
            vec![default_cell("A"); 9],
            Some(CursorState {
                x: 2,
                y: 1,
                visible: true,
                shape: shepr_protocol::CursorShapeParam::Default,
            }),
        );
        let mut changed = visible.clone();
        changed.cells_mut()[0] = default_cell("B");

        let mut encoder = BlitEncoder::new();
        let mut first_output = Vec::new();
        encoder
            .present_frame(&mut first_output, visible, false)
            .expect("visible frame");

        let mut second_output = Vec::new();
        encoder
            .present_frame(&mut second_output, changed, false)
            .expect("changed frame");

        let second_output_str = std::str::from_utf8(&second_output).expect("test precondition");
        assert!(
            second_output_str.starts_with("\x1b[?2026h\x1b[?25l"),
            "next frame should enter synchronized output before hiding the cursor"
        );

        let hide = second_output_str
            .find("\x1b[?25l")
            .expect("second frame should hide cursor before painting");
        let first_paint = second_output_str
            .find("\x1b[1;1H")
            .expect("second frame should paint changed cell");
        assert!(
            hide < first_paint,
            "cursor should still hide before painting"
        );

        first_output.extend_from_slice(&second_output);
        let combined = String::from_utf8(first_output).expect("test precondition");
        assert!(
            combined.contains("\x1b[?2026l\x1b[2;3H\x1b[?25h\x1b[?2026h\x1b[?25l"),
            "post-sync cursor repeat should be followed by a synchronized cursor hide"
        );
    }

    #[test]
    fn blit_frame_can_repeat_final_cursor_state_after_synchronized_output() {
        let frame = make_frame_with_cursor(
            3,
            3,
            vec![default_cell("A"); 9],
            Some(CursorState {
                x: 2,
                y: 1,
                visible: true,
                shape: shepr_protocol::CursorShapeParam::Default,
            }),
        );

        let mut encoder = BlitEncoder::new();
        let mut output = Vec::new();
        encoder
            .present_frame(&mut output, frame, false)
            .expect("frame");

        let output_str = String::from_utf8(output).expect("test precondition");
        let sync_end = output_str
            .find("\x1b[?2026l")
            .expect("should end synchronized output");
        let trailing_cursor = &output_str[sync_end + "\x1b[?2026l".len()..];
        assert_eq!(
            trailing_cursor, "\x1b[2;3H\x1b[?25h",
            "should expose only the final cursor state after synchronized output"
        );
    }

    #[test]
    fn blit_frame_emits_cursor_shape_before_visibility_without_touching_ime_anchor() {
        let frame = make_frame_with_cursor(
            1,
            1,
            vec![default_cell("A")],
            Some(CursorState {
                x: 0,
                y: 0,
                visible: true,
                shape: shepr_protocol::CursorShapeParam::SteadyBar,
            }),
        );

        let mut encoder = BlitEncoder::new();
        let mut output = Vec::new();
        encoder
            .present_frame(&mut output, frame, false)
            .expect("frame");

        let output_str = String::from_utf8(output).expect("test precondition");
        let final_cursor = output_str
            .find("\x1b[1;1H\x1b[6 q\x1b[?25h")
            .expect("should set cursor shape before showing cursor");
        let sync_end = output_str
            .find("\x1b[?2026l")
            .expect("should end synchronized output");
        assert!(
            final_cursor < sync_end,
            "shape should be part of the synchronized final cursor state"
        );
        let trailing_cursor = &output_str[sync_end + "\x1b[?2026l".len()..];
        assert_eq!(
            trailing_cursor, "\x1b[1;1H\x1b[?25h",
            "IME anchor update should preserve the existing position/visibility-only contract"
        );
    }

    #[test]
    fn blit_frame_repeats_explicit_hidden_cursor_anchor_after_synchronized_output() {
        let visible = make_frame_with_cursor(
            3,
            3,
            vec![default_cell("A"); 9],
            Some(CursorState {
                x: 0,
                y: 0,
                visible: true,
                shape: shepr_protocol::CursorShapeParam::Default,
            }),
        );
        let hidden = make_frame_with_cursor(
            3,
            3,
            vec![default_cell("B"); 9],
            Some(CursorState {
                x: 2,
                y: 1,
                visible: false,
                shape: shepr_protocol::CursorShapeParam::Default,
            }),
        );
        let mut encoder = BlitEncoder::new();
        let mut output = Vec::new();

        encoder
            .present_frame(&mut output, visible, false)
            .expect("frame");
        output.clear();
        encoder
            .present_frame(&mut output, hidden, false)
            .expect("frame");

        let output_str = String::from_utf8(output).expect("test precondition");
        let sync_end = output_str
            .find("\x1b[?2026l")
            .expect("should end synchronized output");
        let trailing_cursor = &output_str[sync_end + "\x1b[?2026l".len()..];
        assert_eq!(
            trailing_cursor, "\x1b[2;3H\x1b[?25l",
            "should repeat the explicit hidden cursor position while preserving visibility"
        );
    }

    #[test]
    fn blit_frame_emits_osc8_for_linked_cells() {
        let frame = make_linked_frame(
            3,
            1,
            vec![linked_cell("L", 0), linked_cell("i", 0), default_cell("!")],
            &["https://example.com"],
        );

        let mut output = Vec::new();
        blit_frame_to(&mut output, &frame, None);

        let output_str = String::from_utf8(output).expect("test precondition");
        assert!(output_str.contains("\x1b]8;;https://example.com\x1b\\L"));
        assert!(output_str.contains('i'));
        assert!(output_str.contains("\x1b]8;;\x1b\\"));
    }

    #[test]
    fn blit_frame_sanitizes_hyperlink_uris() {
        let frame = make_linked_frame(
            1,
            1,
            vec![linked_cell("L", 0)],
            &["https://exa\x1b\x07mple.com"],
        );

        let mut output = Vec::new();
        blit_frame_to(&mut output, &frame, None);

        let output_str = String::from_utf8(output).expect("test precondition");
        assert!(output_str.contains("\x1b]8;;https://example.com\x1b\\L"));
    }

    #[test]
    fn filtered_links_share_one_run_and_compare_by_emitted_uri() {
        let frame = make_linked_frame(
            2,
            1,
            vec![linked_cell("A", 0), linked_cell("B", 1)],
            &["a\x07b", "a\x1bb"],
        );
        let mut encoder = BlitEncoder::new();
        let mut bytes = Vec::new();
        encoder
            .present_frame(&mut bytes, frame, false)
            .expect("frame");
        let text = std::str::from_utf8(&bytes).expect("output");
        assert!(text.contains("\x1b]8;;ab\x1b\\AB\x1b]8;;\x1b\\\x1b[0m"));

        let next = make_linked_frame(
            2,
            1,
            vec![linked_cell("A", 0), linked_cell("B", 0)],
            &["ab"],
        );
        bytes.clear();
        encoder
            .present_frame(&mut bytes, next, false)
            .expect("diff");
        assert!(!bytes.contains(&b'A'));
        assert!(!bytes.contains(&b'B'));
    }

    #[test]
    fn spill_restores_a_filtered_link_before_the_hidden_cursor_and_ime_anchor() {
        let previous = make_linked_frame(
            2,
            1,
            vec![pane_cell("A", GridCellWidth::One), linked_cell("Z", 0)],
            &["a\x07b"],
        );
        let mut next = previous.clone();
        next.cells_mut()[0] = pane_cell("\u{26a0}\u{fe0f}", GridCellWidth::One);
        let rows = [PaneSurfacePatchRow {
            x: 0,
            y: 0,
            cells: vec![next.cells()[0].clone()],
        }];
        let mut full = Vec::new();
        blit_frame_to(&mut full, &next, None);
        let mut diff = Vec::new();
        blit_frame_to(&mut diff, &next, Some(&previous));
        let mut encoder = BlitEncoder::new();
        encoder
            .present_frame(&mut io::sink(), previous, false)
            .expect("baseline");
        let mut patch = Vec::new();
        assert!(
            encoder
                .present_patch(&mut patch, &rows, None)
                .expect("patch")
        );
        assert_eq!(patch, diff);
        for bytes in [full, diff] {
            let text = std::str::from_utf8(&bytes).expect("output");
            assert!(text.starts_with("\x1b[?2026h\x1b[?25l\x1b]8;;\x1b\\"));
            assert!(text.ends_with(concat!(
                "\x1b]8;;ab\x1b\\Z\x1b]8;;\x1b\\\x1b[0m",
                "\x1b[1;2H\x1b[?25l\x1b[?2026l\x1b[1;2H\x1b[?25l"
            )));
        }

        // Directly replacing a link still requires composition.
        let replace = [PaneSurfacePatchRow {
            x: 1,
            y: 0,
            cells: vec![default_cell("X")],
        }];
        patch.clear();
        assert!(
            !encoder
                .present_patch(&mut patch, &replace, None)
                .expect("fallback")
        );
        assert!(patch.is_empty());
        assert!(encoder.is_current(&next));
    }

    #[test]
    fn blit_frame_first_frame_produces_output() {
        let frame = make_frame(
            2,
            2,
            vec![
                default_cell("H"),
                default_cell("i"),
                default_cell("!"),
                default_cell(" "),
            ],
        );

        let mut output = Vec::new();
        blit_frame_to(&mut output, &frame, None);

        let output_str = String::from_utf8(output).expect("test precondition");
        // Full redraw should start with clear screen.
        assert!(
            output_str.contains("\x1b[2J"),
            "full redraw should clear screen"
        );
        assert!(
            output_str.contains('H') || output_str.contains('i'),
            "should contain cell content"
        );
    }

    #[test]
    fn blit_frame_diff_only_writes_changed_cells() {
        let prev = make_frame(
            2,
            2,
            vec![
                default_cell("H"),
                default_cell("i"),
                default_cell("!"),
                default_cell(" "),
            ],
        );

        // Only the first cell changed.
        let curr = make_frame(
            2,
            2,
            vec![
                default_cell("X"), // Changed
                default_cell("i"), // Same
                default_cell("!"), // Same
                default_cell(" "), // Same
            ],
        );

        let mut output = Vec::new();
        blit_frame_to(&mut output, &curr, Some(&prev));

        let output_str = String::from_utf8(output).expect("test precondition");
        // A diff against the previous frame leaves the screen uncleared.
        assert!(
            !output_str.contains("\x1b[2J"),
            "diff should not clear screen"
        );
        // Should contain the changed cell content.
        assert!(output_str.contains('X'), "should contain changed cell 'X'");
    }

    #[test]
    fn scroll_sized_ascii_shift_batches_changed_cells_by_row() {
        const WIDTH: u16 = 140;
        const HEIGHT: u16 = 50;
        let prev = make_frame(
            WIDTH,
            HEIGHT,
            vec![default_cell("A"); usize::from(WIDTH) * usize::from(HEIGHT)],
        );
        let curr = make_frame(
            WIDTH,
            HEIGHT,
            vec![default_cell("B"); usize::from(WIDTH) * usize::from(HEIGHT)],
        );

        let mut output = Vec::new();
        blit_frame_to(&mut output, &curr, Some(&prev));

        let cup_count = output.iter().filter(|&&byte| byte == b'H').count();
        assert!(
            cup_count <= usize::from(HEIGHT) + 2,
            "one dense scroll frame should need at most one CUP per row plus cursor anchors, got {cup_count}"
        );
        assert!(
            output.len() <= 16_290,
            "one dense scroll frame should stay below 25% of the 65,161-byte live baseline, got {} bytes",
            output.len()
        );
    }

    #[test]
    fn batched_ascii_diff_replays_to_current_frame() {
        let prev = make_frame(4, 3, vec![default_cell("A"); 12]);
        let curr = make_frame(4, 3, vec![default_cell("B"); 12]);
        let mut terminal = shepr_vt::Terminal::new(
            shepr_core::geometry::PaneGeometry::cells_only(4, 3),
            shepr_core::scrollback::ScrollbackBudget::new(0),
        );

        let mut initial = Vec::new();
        blit_frame_to(&mut initial, &prev, None);
        terminal.write(&initial);

        let mut diff = Vec::new();
        blit_frame_to(&mut diff, &curr, Some(&prev));
        terminal.write(&diff);

        let mut scratch = String::new();
        for row in 0_usize..3 {
            let mut cells = Vec::new();
            terminal
                .visit_screen_row_text(shepr_vt::ScreenRow(row), &mut scratch, |_, _, text| {
                    cells.push(text.to_owned());
                })
                .expect("test precondition");
            assert_eq!(cells, vec!["B"; 4]);
        }
    }

    #[test]
    fn encoder_size_change_repaints_without_clearing() {
        let prev = make_frame(2, 2, vec![default_cell("A"); 4]);
        let curr = make_frame(3, 2, vec![default_cell("B"); 6]);
        let mut encoder = BlitEncoder::new();
        encoder
            .present_frame(&mut io::sink(), prev, false)
            .expect("baseline");

        let mut bytes = Vec::new();
        encoder
            .present_frame(&mut bytes, curr, false)
            .expect("frame");
        let output = String::from_utf8(bytes).expect("test precondition");

        assert!(!output.contains("\x1b[2J"));
        assert!(output.bytes().filter(|byte| *byte == b'B').count() >= 6);
    }

    #[test]
    fn encoder_forced_repaint_writes_all_cells_without_clearing() {
        let frame = make_frame(3, 2, vec![default_cell("A"); 6]);
        let mut encoder = BlitEncoder::new();
        encoder
            .present_frame(&mut io::sink(), frame.clone(), false)
            .expect("baseline");

        let mut bytes = Vec::new();
        encoder
            .present_frame(&mut bytes, frame, true)
            .expect("frame");
        let output = String::from_utf8(bytes).expect("test precondition");

        assert!(!output.contains("\x1b[2J"));
        assert!(output.bytes().filter(|byte| *byte == b'A').count() >= 6);
    }

    #[test]
    fn failed_flush_retains_baseline_and_blocks_patches_until_repaint() {
        struct RefuseFlush;

        impl Write for RefuseFlush {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                Ok(bytes.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }

        let frame = make_frame(2, 1, vec![default_cell("A"); 2]);
        let rows = [PaneSurfacePatchRow {
            x: 0,
            y: 0,
            cells: vec![default_cell("B")],
        }];
        let mut next = frame.clone();
        next.cells_mut()[0] = default_cell("B");
        let mut encoder = BlitEncoder::new();
        encoder
            .present_frame(&mut io::sink(), frame.clone(), false)
            .expect("baseline");
        assert!(
            encoder
                .present_patch(&mut RefuseFlush, &rows, None)
                .is_err()
        );
        assert!(encoder.is_current(&frame));
        let mut bytes = Vec::new();
        assert!(
            !encoder
                .present_patch(&mut bytes, &rows, None)
                .expect("fallback")
        );
        assert!(bytes.is_empty());
        assert!(
            encoder
                .present_frame(&mut RefuseFlush, next.clone(), false)
                .is_err()
        );
        assert!(encoder.is_current(&frame));
        encoder
            .present_frame(&mut bytes, next.clone(), false)
            .expect("retry");
        let text = std::str::from_utf8(&bytes).expect("output");
        assert!(text.contains("BA"));
        assert!(text.contains("\x1b[0 q"));
        assert!(encoder.is_current(&next));
        assert!(
            encoder
                .present_patch(&mut io::sink(), &rows, None)
                .expect("patch")
        );
    }

    #[test]
    fn encoder_without_a_committed_frame_has_no_patch() {
        let mut encoder = BlitEncoder::new();
        assert!(
            !encoder
                .present_patch(&mut io::sink(), &[], None)
                .expect("patch")
        );
    }

    #[test]
    fn retained_patch_matches_full_diff_and_updates_the_encoder_baseline() {
        let previous = make_frame(
            4,
            2,
            vec![
                default_cell("a"),
                default_cell("b"),
                default_cell("c"),
                default_cell("d"),
                default_cell("e"),
                default_cell("f"),
                default_cell("g"),
                default_cell("h"),
            ],
        );
        let mut encoder = BlitEncoder::new();
        encoder
            .present_frame(&mut io::sink(), previous.clone(), false)
            .expect("baseline");

        let rows = vec![PaneSurfacePatchRow {
            x: 0,
            y: 1,
            cells: vec![
                default_cell("E"),
                default_cell("f"),
                default_cell("G"),
                default_cell("h"),
            ],
        }];
        let cursor = Some(CursorState {
            x: 3,
            y: 1,
            visible: true,
            shape: shepr_protocol::CursorShapeParam::SteadyBlock,
        });
        let mut expected = previous.clone();
        expected.cells_mut()[4..8].clone_from_slice(&rows[0].cells);
        expected.set_cursor(cursor.clone());

        let mut full_diff = Vec::new();
        blit_frame_to(&mut full_diff, &expected, Some(&previous));
        let mut patch = Vec::new();
        assert!(
            encoder
                .present_patch(&mut patch, &rows, cursor)
                .expect("patch")
        );
        assert_eq!(patch, full_diff);
        assert!(encoder.is_current(&expected));
    }

    #[test]
    fn logical_width_changes_match_a_full_diff_without_padding() {
        for (old, new, width) in [
            ("\u{754c}", "x", 3),
            ("x", "\u{754c}", 3),
            ("\u{754c}", "x", 1),
            ("x", "\u{754c}", 1),
        ] {
            let mut cells = vec![default_cell(old), linked_cell("z", 0), default_cell("q")];
            cells.truncate(usize::from(width));
            let previous = make_linked_frame(width, 1, cells, &["https://example.test"]);
            let mut encoder = BlitEncoder::new();
            encoder
                .present_frame(&mut io::sink(), previous.clone(), false)
                .expect("baseline");
            let rows = [PaneSurfacePatchRow {
                x: 0,
                y: 0,
                cells: vec![default_cell(new)],
            }];
            let mut expected = previous.clone();
            expected.cells_mut()[0] = default_cell(new);
            let mut full_diff = Vec::new();
            blit_frame_to(&mut full_diff, &expected, Some(&previous));
            let mut patch = Vec::new();
            assert!(
                encoder
                    .present_patch(&mut patch, &rows, None)
                    .expect("patch")
            );
            assert_eq!(patch, full_diff);
            assert!(encoder.is_current(&expected));
        }
    }

    #[test]
    fn retained_patch_rejects_overlapping_unsorted_and_empty_rows() {
        let frame = make_frame(
            3,
            1,
            vec![default_cell("a"), default_cell("b"), default_cell("c")],
        );
        let mut encoder = BlitEncoder::new();
        encoder
            .present_frame(&mut io::sink(), frame, false)
            .expect("baseline");
        let rows = vec![
            PaneSurfacePatchRow {
                x: 0,
                y: 0,
                cells: vec![default_cell("A"), default_cell("B")],
            },
            PaneSurfacePatchRow {
                x: 1,
                y: 0,
                cells: vec![default_cell("C")],
            },
        ];

        assert!(
            !encoder
                .present_patch(&mut io::sink(), &rows, None)
                .expect("patch")
        );
        let mut reversed = rows.clone();
        reversed.reverse();
        assert!(
            !encoder
                .present_patch(&mut io::sink(), &reversed, None)
                .expect("patch")
        );

        // Disjoint runs are still rejected out of row-major order.
        let tail = PaneSurfacePatchRow {
            x: 2,
            y: 0,
            cells: vec![default_cell("Z")],
        };
        let unsorted = vec![tail.clone(), rows[0].clone()];
        assert!(
            !encoder
                .present_patch(&mut io::sink(), &unsorted, None)
                .expect("patch")
        );
        let empty = vec![PaneSurfacePatchRow {
            x: 0,
            y: 0,
            cells: Vec::new(),
        }];
        assert!(
            !encoder
                .present_patch(&mut io::sink(), &empty, None)
                .expect("patch")
        );

        // Touching runs in row-major order are disjoint.
        let sorted = vec![rows[0].clone(), tail];
        assert!(
            encoder
                .present_patch(&mut io::sink(), &sorted, None)
                .expect("patch")
        );
    }

    #[test]
    fn metadata_only_patches_do_not_write_but_cursor_changes_do() {
        let mut frame = make_frame(3, 1, vec![default_cell("a"); 3]);
        let mut encoder = BlitEncoder::new();
        for cursor in [
            None,
            Some(CursorState {
                x: 0,
                y: 0,
                visible: false,
                shape: shepr_protocol::CursorShapeParam::SteadyBlock,
            }),
        ] {
            frame.set_cursor(cursor.clone());
            encoder
                .present_frame(&mut io::sink(), frame.clone(), false)
                .expect("baseline");
            let mut bytes = Vec::new();
            assert!(
                encoder
                    .present_patch(&mut bytes, &[], cursor)
                    .expect("patch")
            );
            assert!(bytes.is_empty());
            assert!(encoder.is_current(&frame));
        }
        for cursor in [
            CursorState {
                x: 2,
                y: 0,
                visible: false,
                shape: shepr_protocol::CursorShapeParam::SteadyBlock,
            },
            CursorState {
                x: 2,
                y: 0,
                visible: true,
                shape: shepr_protocol::CursorShapeParam::SteadyBlock,
            },
        ] {
            let mut bytes = Vec::new();
            assert!(
                encoder
                    .present_patch(&mut bytes, &[], Some(cursor))
                    .expect("patch")
            );
            assert!(String::from_utf8_lossy(&bytes).contains("\x1b[1;3H"));
        }
    }

    #[test]
    fn blit_frame_positions_cursor() {
        let frame = make_frame_with_cursor(
            1,
            1,
            vec![default_cell("A")],
            Some(CursorState {
                x: 0,
                y: 0,
                visible: true,
                shape: shepr_protocol::CursorShapeParam::Default,
            }),
        );

        let mut output = Vec::new();
        blit_frame_to(&mut output, &frame, None);

        let output_str = String::from_utf8(output).expect("test precondition");
        assert!(
            output_str.contains("\x1b[1;1H"),
            "should position cursor at (1,1)"
        );
    }

    #[test]
    fn blit_frame_hides_cursor_when_invisible() {
        let frame = make_frame_with_cursor(
            1,
            1,
            vec![default_cell("A")],
            Some(CursorState {
                x: 0,
                y: 0,
                visible: false,
                shape: shepr_protocol::CursorShapeParam::Default,
            }),
        );

        let mut output = Vec::new();
        blit_frame_to(&mut output, &frame, None);

        let output_str = String::from_utf8(output).expect("test precondition");
        assert!(
            output_str.contains("\x1b[?25l"),
            "should hide cursor when invisible"
        );
    }

    #[test]
    fn blit_frame_no_cursor_hides_cursor() {
        let frame = make_frame(1, 1, vec![default_cell("A")]);

        let mut output = Vec::new();
        blit_frame_to(&mut output, &frame, None);

        let output_str = String::from_utf8(output).expect("test precondition");
        assert!(
            output_str.contains("\x1b[?25l"),
            "should hide cursor when no cursor state"
        );
    }

    #[test]
    fn blit_frame_restores_cursor_visibility() {
        // First frame: cursor hidden.
        let prev = make_frame_with_cursor(
            1,
            1,
            vec![default_cell("A")],
            Some(CursorState {
                x: 0,
                y: 0,
                visible: false,
                shape: shepr_protocol::CursorShapeParam::Default,
            }),
        );

        let mut output = Vec::new();
        blit_frame_to(&mut output, &prev, None);
        assert!(
            String::from_utf8(output)
                .expect("test precondition")
                .contains("\x1b[?25l"),
            "first frame should hide cursor"
        );

        // Second frame: cursor visible - should restore visibility.
        let curr = make_frame_with_cursor(
            1,
            1,
            vec![default_cell("B")],
            Some(CursorState {
                x: 0,
                y: 0,
                visible: true,
                shape: shepr_protocol::CursorShapeParam::Default,
            }),
        );

        let mut output = Vec::new();
        blit_frame_to(&mut output, &curr, Some(&prev));
        let output_str = String::from_utf8(output).expect("test precondition");
        assert!(
            output_str.contains("\x1b[?25h"),
            "second frame should restore cursor visibility with ?25h"
        );
        assert!(
            output_str.contains("\x1b[1;1H"),
            "should position cursor before showing it"
        );
    }

    #[test]
    fn blit_frame_positions_cursor_before_showing_it() {
        let prev = make_frame_with_cursor(
            3,
            3,
            vec![default_cell("A"); 9],
            Some(CursorState {
                x: 0,
                y: 0,
                visible: true,
                shape: shepr_protocol::CursorShapeParam::Default,
            }),
        );
        let mut curr = prev.clone();
        curr.cells_mut()[0] = default_cell("B");
        curr.set_cursor(Some(CursorState {
            x: 2,
            y: 2,
            visible: true,
            shape: shepr_protocol::CursorShapeParam::Default,
        }));

        let mut output = Vec::new();
        blit_frame_to(&mut output, &curr, Some(&prev));
        let output_str = String::from_utf8(output).expect("test precondition");
        let final_move = output_str
            .rfind("\x1b[3;3H")
            .expect("should move cursor to final position");
        let show = output_str
            .rfind("\x1b[?25h")
            .expect("should show cursor after positioning it");

        assert!(
            final_move < show,
            "should move cursor to final position before showing it"
        );
    }

    #[test]
    fn blit_frame_parks_hidden_cursor_at_last_visible_position() {
        let visible = make_frame_with_cursor(
            3,
            3,
            vec![default_cell("A"); 9],
            Some(CursorState {
                x: 1,
                y: 1,
                visible: true,
                shape: shepr_protocol::CursorShapeParam::Default,
            }),
        );
        let hidden = make_frame(3, 3, vec![default_cell("B"); 9]);
        let mut encoder = BlitEncoder::new();
        let mut output = Vec::new();

        encoder
            .present_frame(&mut output, visible, false)
            .expect("frame");
        output.clear();
        encoder
            .present_frame(&mut output, hidden, false)
            .expect("frame");

        let output_str = String::from_utf8(output).expect("test precondition");
        let park = output_str
            .rfind("\x1b[2;2H")
            .expect("should park hidden cursor at last visible position");
        let hide = output_str
            .rfind("\x1b[?25l")
            .expect("should keep hidden cursor hidden");
        assert!(park < hide, "should park cursor before hiding it");
    }

    #[test]
    fn blit_frame_parks_hidden_cursor_at_bottom_right_without_history() {
        let frame = make_frame(3, 2, vec![default_cell("A"); 6]);
        let mut encoder = BlitEncoder::new();
        let mut output = Vec::new();

        encoder
            .present_frame(&mut output, frame, false)
            .expect("frame");

        let output_str = String::from_utf8(output).expect("test precondition");
        assert!(
            output_str.contains("\x1b[2;3H\x1b[?25l"),
            "should park hidden cursor at bottom-right before ending the frame"
        );
    }

    #[test]
    fn blit_frame_hides_previous_visible_cursor_when_next_frame_has_none() {
        let prev = make_frame_with_cursor(
            1,
            1,
            vec![default_cell("A")],
            Some(CursorState {
                x: 0,
                y: 0,
                visible: true,
                shape: shepr_protocol::CursorShapeParam::Default,
            }),
        );
        let curr = make_frame(1, 1, vec![default_cell("B")]);

        let mut output = Vec::new();
        blit_frame_to(&mut output, &curr, Some(&prev));

        assert!(
            String::from_utf8(output)
                .expect("test precondition")
                .contains("\x1b[?25l"),
            "diff redraw should hide a previously visible cursor when the next frame has none"
        );
    }

    #[test]
    fn full_redraw_skips_trailing_cells_covered_by_wide_graphemes() {
        let frame = make_frame(
            3,
            1,
            vec![
                default_cell(WIDE_GRAPHEME),
                default_cell(" "),
                default_cell("Z"),
            ],
        );

        let mut output = Vec::new();
        blit_frame_to(&mut output, &frame, None);
        let output_str = String::from_utf8(output).expect("test precondition");

        assert!(output_str.contains("\x1b[1;1H"));
        assert!(!output_str.contains("\x1b[1;2H"));
        assert!(output_str.contains("\x1b[1;3H"));
    }

    #[test]
    fn full_redraw_skips_trailing_cells_covered_by_halfwidth_voiced_kana() {
        let frame = make_frame(
            3,
            1,
            vec![
                default_cell(HALFWIDTH_VOICED_KANA),
                default_cell(" "),
                default_cell("Z"),
            ],
        );

        let mut output = Vec::new();
        blit_frame_to(&mut output, &frame, None);
        let output_str = String::from_utf8(output).expect("test precondition");

        assert!(output_str.contains("\x1b[1;1H"));
        assert!(!output_str.contains("\x1b[1;2H"));
        assert!(output_str.contains("\x1b[1;3H"));
    }

    #[test]
    fn diff_redraw_reveals_cells_hidden_by_previous_wide_graphemes() {
        let prev = make_frame(
            3,
            1,
            vec![
                default_cell(WIDE_GRAPHEME),
                default_cell(" "),
                default_cell("Z"),
            ],
        );
        let curr = make_frame(
            3,
            1,
            vec![default_cell("A"), default_cell(" "), default_cell("Z")],
        );

        let mut output = Vec::new();
        blit_frame_to(&mut output, &curr, Some(&prev));
        let output_str = String::from_utf8(output).expect("test precondition");

        assert!(output_str.contains("\x1b[1;1H"));
        assert!(
            output_str.contains("\x1b[1;2H"),
            "cells hidden by a previous wide grapheme must be redrawn when they become visible"
        );
    }

    #[test]
    fn diff_redraw_skips_new_trailing_cells_covered_by_wide_graphemes() {
        let prev = make_frame(
            3,
            1,
            vec![default_cell("A"), default_cell("B"), default_cell("Z")],
        );
        let curr = make_frame(
            3,
            1,
            vec![
                default_cell(WIDE_GRAPHEME),
                default_cell(" "),
                default_cell("Z"),
            ],
        );

        let mut output = Vec::new();
        blit_frame_to(&mut output, &curr, Some(&prev));
        let output_str = String::from_utf8(output).expect("test precondition");

        assert!(output_str.contains("\x1b[1;1H"));
        assert!(!output_str.contains("\x1b[1;2H"));
    }

    #[test]
    fn diff_redraw_reveals_cells_hidden_by_previous_halfwidth_voiced_kana() {
        let prev = make_frame(
            3,
            1,
            vec![
                default_cell(HALFWIDTH_VOICED_KANA),
                default_cell(" "),
                default_cell("Z"),
            ],
        );
        let curr = make_frame(
            3,
            1,
            vec![default_cell("A"), default_cell(" "), default_cell("Z")],
        );

        let mut output = Vec::new();
        blit_frame_to(&mut output, &curr, Some(&prev));
        let output_str = String::from_utf8(output).expect("test precondition");

        assert!(output_str.contains("\x1b[1;1H"));
        assert!(
            output_str.contains("\x1b[1;2H"),
            "cells hidden by a previous halfwidth voiced kana must be redrawn when visible"
        );
    }
}
