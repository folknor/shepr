//! The `Handler` the vte parser drives instead of `Term` itself.
//!
//! [`CoreHandler`] forwards every parser action to alacritty's `Term`
//! unchanged, except where the adapter has to step in:
//!
//! * `push_keyboard_mode`: the pinned alacritty checks the keyboard-mode stack
//!   against its 4096-entry cap and then evicts from the *title* stack
//!   (`self.title_stack.remove(0)` in `Term::push_keyboard_mode`). With no
//!   title pushed that panics ("removal index 0 < len 0"); with titles pushed
//!   the keyboard stack grows without bound. A child writing about 20 KB of
//!   `CSI > 1 u` would otherwise kill the pane's reader thread while it holds
//!   the core locks. Also, set changes only TermMode while queries and
//!   screen swaps reload the stale stack top. Own both screens' flags here.
//! * Private modes 9 (X10 mouse), 1016 (SGR-pixel mouse), 2031 (colour-scheme
//!   reports) and 2048 (in-band resize), which alacritty ignores: set, reset
//!   and DECRQM-reported here, plus the mouse modes that cancel 9 and 1016.
//!   Setting or resetting any of 1000/1002/1003 ends X10 mode: xterm keeps
//!   one mouse-mode variable for all four.
//! * DECRQM for mode 2026, which alacritty always reports as reset. vte hands
//!   the handler BSU/ESU as `set/unset_private_mode(SyncUpdate)` and replays
//!   a buffered frame in byte order, so a query inside a frame learns that
//!   the update is still active.
//! * `reset_state` (RIS) also resets those adapter modes and modifyOtherKeys,
//!   the DECSCUSR override flag and the child's OSC 4/10/11/12 colour
//!   overrides (which alacritty keeps), and reports the title reset alacritty
//!   makes without an event.
//! * `ED 3`, RIS and the 1049 screen swap settle the absolute row accounting
//!   (`rows.rs`) around themselves: they purge rows or change the grid the
//!   tracker follows.
//! * `set_title`/`push_title`/`pop_title` reach `Term`, whose `Title` and
//!   `ResetTitle` events are the adapter's only title source; `set_title`
//!   first limits the title to `MAX_TITLE_BYTES`, because alacritty keeps it
//!   uncapped and clones it onto a 4096-deep title stack; the pane never
//!   parses OSC 0/2 itself.
//! * `set_color` for the default foreground/background notes that the child
//!   took over a default colour (the pane tracks who owns the override).
//! * `dynamic_color_sequence` snapshots the effective colour when the parser
//!   dispatches the query, before later bytes in the same input can change it.
//! * `set_cursor_style`/`set_cursor_shape` note whether the child chose a
//!   cursor shape (DECSCUSR 1-6 or OSC 50) or asked for the default
//!   (DECSCUSR 0, RIS).
//! * modifyOtherKeys (`CSI > 4 ; Pv m`, `CSI ? 4 m`), which alacritty does not
//!   model.
//! * `input` of U+FF9E/U+FF9F, printed in a cell of their own (see
//!   [`CoreHandler::input_halfwidth_voiced_mark`]).
//! * `CSI 14 t`, answered only with known pixel geometry and computed without
//!   alacritty's u16 multiplication (which overflows for large cell sizes).
//!
//! Handling these here rather than in the byte scanner (`scan.rs`) matters
//! because vte buffers everything inside a synchronized update (mode 2026) and
//! replays it at ESU: only effects dispatched through the handler happen in
//! byte order relative to alacritty's own, inside or outside such an update.
//! Replies and the alacritty events that produce replies share one ordered
//! adapter queue, so they interleave with DA/DSR/DECRQM answers in request
//! order.
//!
//! Every `Handler` method is listed explicitly: the trait gives each one a
//! no-op default, so a method left out here would be silently dropped rather
//! than reach `Term`. When bumping `alacritty_terminal`, diff vte's `Handler`
//! trait against this impl.

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::{Term, color};
use vte::ansi::cursor_icon::CursorIcon;
use vte::ansi::{
    Attr, CharsetIndex, ClearMode, CursorShape, CursorStyle, Handler, Hyperlink, KeyboardModes,
    KeyboardModesApplyBehavior, LineClearMode, Mode, ModifyOtherKeys, NamedColor, NamedPrivateMode,
    PrivateMode, Rgb, ScpCharPath, ScpUpdateMode, StandardCharset, TabulationClearMode,
};

use crate::limits::{
    KEYBOARD_MODE_STACK_MAX_DEPTH, MAX_LINK_ID_BYTES, MAX_LINK_URI_BYTES, MAX_TITLE_BYTES,
    MAX_ZERO_WIDTH_PER_CELL,
};

use super::color::HostDefaults;
use super::effects::{Effects, TerminalEvent};
use super::emulator::ExtraModes;
use super::history::HistoryCapacity;
use super::modes::{self, ExtraMode};
use super::rows::RowOrigin;
use shepr_core::geometry::PaneGeometry;

/// The in-band resize report (`CSI 48 ; rows ; cols ; height ; width t`),
/// `None` while no pixel geometry is known.
pub(super) fn in_band_size_report(geometry: PaneGeometry) -> Option<String> {
    let extent = geometry.pixel_extent()?;
    let (width, height) = (extent.width(), extent.height());
    Some(format!(
        "\x1b[48;{};{};{height};{width}t",
        geometry.rows(),
        geometry.cols()
    ))
}

/// The `CSI 14 t` reply (`CSI 4 ; height ; width t`), `None` while no pixel
/// geometry is known. Its pixels use the same u16 limit as PTY winsize.
pub(super) fn text_area_pixels_report(geometry: PaneGeometry) -> Option<String> {
    let extent = geometry.pixel_extent()?;
    Some(format!("\x1b[4;{};{}t", extent.height(), extent.width()))
}

pub(super) fn geometry_for_terminal(
    cols: usize,
    rows: usize,
    cell: Option<shepr_core::geometry::CellPx>,
) -> PaneGeometry {
    PaneGeometry::with_cell(
        u16::try_from(cols).unwrap_or(u16::MAX),
        u16::try_from(rows).unwrap_or(u16::MAX),
        cell,
    )
}

/// False for the ranges that most output is made of and that hold no
/// zero-width character: ASCII, Latin, arrows, box drawing, blocks, braille
/// spinners and CJK ideographs. `Term::input` looks the width up again, so
/// this spares every such character a second lookup.
pub(super) fn may_be_zero_width(c: char) -> bool {
    !matches!(
        c,
        '\0'..='\u{ac}'
            | '\u{ae}'..='\u{2ff}'
            | '\u{2190}'..='\u{2bff}'
            | '\u{3400}'..='\u{9fff}'
    )
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct KeyboardStack {
    pub(super) current: KeyboardModes,
    pub(super) saved: Vec<KeyboardModes>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct KeyboardStacks {
    pub(super) primary: KeyboardStack,
    pub(super) alternate: KeyboardStack,
}

impl KeyboardStacks {
    pub(super) fn active(&self, primary: bool) -> KeyboardModes {
        if primary {
            self.primary.current
        } else {
            self.alternate.current
        }
    }
}

/// The parts of the terminal the parser drives: the emulator state it
/// mutates, and borrows of the other parts it consults or feeds, each the
/// same value the terminal itself uses.
pub(super) struct CoreHandler<'a, T: EventListener> {
    pub(super) term: &'a mut Term<T>,
    pub(super) keyboards: &'a mut KeyboardStacks,
    pub(super) modes: &'a mut ExtraModes,
    /// Cell pitch and the host's colour defaults.
    pub(super) host: &'a HostDefaults,
    /// Ordered adapter events, including replies from both alacritty and this
    /// handler, and the flag that the child set a default colour (OSC 10/11).
    pub(super) effects: &'a mut Effects,
    /// Absolute row accounting. The terminal opens a batch before handing
    /// the handler to the parser and closes it afterwards; the handler
    /// settles it around the actions that purge rows or swap screens.
    pub(super) rows: &'a mut RowOrigin,
    /// The primary screen's history line limit.
    pub(super) history: &'a mut HistoryCapacity,
}

impl<T: EventListener> CoreHandler<'_, T> {
    /// Closes the row-accounting batch in progress, so the action about to
    /// run is accounted for on its own.
    fn settle_rows(&mut self) {
        self.rows.finish(self.term, self.history.lines());
    }

    /// Opens a new row-accounting batch after such an action.
    fn resume_rows(&mut self) {
        self.rows.begin(self.term);
    }

    /// Count actual transitions at replay time. Repeated 1049 sets or resets
    /// are harmless, and one parser batch can switch twice.
    fn swap_screen(&mut self, mode: PrivateMode, enable: bool) {
        self.settle_rows();
        let primary = super::primary_screen_active(self.term);
        if enable {
            Handler::set_private_mode(self.term, mode);
        } else {
            Handler::unset_private_mode(self.term, mode);
            self.history.resume_primary(self.term, self.effects);
        }
        if primary != super::primary_screen_active(self.term) {
            self.rows.replace_screen();
        }
        self.resume_rows();
    }

    /// Reports an upper bound on the lines the call just run pushed into the
    /// primary screen's history (see `RowOrigin::note_pushed`).
    fn pushed_rows(&mut self, lines: usize) {
        // Grid::scroll_up in 0.26 advances a detached viewport even for
        // in-place swaps. Keep render and hyperlink reads inside storage.
        // Only Grid knows whether a scroll at capacity rotated history or
        // swapped rows, so we cannot undo drift within retained history.
        // Accepted: it moves only a view someone scrolled back, and one
        // scroll corrects it. Carrying a patched dependency costs more.
        if self.term.grid().display_offset() > self.term.history_size() {
            self.term.scroll_display(Scroll::Top);
        }
        self.rows
            .note_pushed(self.term, lines, self.history.lines());
    }

    fn restore_scrollback_budget_after_history_purge(&mut self) {
        self.history.restore_after_purge(self.term, self.effects);
    }

    fn active_keyboard(&mut self) -> &mut KeyboardStack {
        if super::primary_screen_active(self.term) {
            &mut self.keyboards.primary
        } else {
            &mut self.keyboards.alternate
        }
    }

    fn reply(&self, text: String) {
        self.reply_bytes(text.into_bytes());
    }

    fn reply_bytes(&self, bytes: Vec<u8>) {
        self.effects.queue_pty_write(bytes);
    }

    /// The adapter-modelled state of a private mode alacritty does not know
    /// or misreports (2026), `None` for every other mode.
    fn adapter_private_mode(&self, mode: PrivateMode) -> Option<bool> {
        match mode {
            PrivateMode::Unknown(number) => {
                modes::extra_mode(number).map(|extra| extra.get(self.modes))
            }
            PrivateMode::Named(NamedPrivateMode::SyncUpdate) => {
                Some(self.modes.sync_update_in_replay)
            }
            _ => None,
        }
    }

    /// Prints U+FF9E/U+FF9F in a cell of its own. unicode-width counts these
    /// Grapheme_Extend marks as zero-width, so alacritty would fold them into
    /// the previous cell, while wcwidth, xterm and the program writing them
    /// advance the cursor one column; left alone, every later cell on the
    /// line would sit one column left of where the program believes it is.
    fn input_halfwidth_voiced_mark(&mut self, mark: char) {
        // A plain width-1 print handles wrapping, insert mode and the SGR
        // template; the cell it wrote then gets the mark as its character.
        Handler::input(self.term, ' ');
        let grid = self.term.grid_mut();
        let point = grid.cursor.point;
        let column = if grid.cursor.input_needs_wrap {
            point.column
        } else {
            Column(point.column.0.saturating_sub(1))
        };
        grid[point.line][column].c = mark;
    }
}

#[warn(clippy::missing_trait_methods)]
impl<T: EventListener> Handler for CoreHandler<'_, T> {
    fn set_title(&mut self, title: Option<String>) {
        if title
            .as_ref()
            .is_some_and(|title| title.len() > MAX_TITLE_BYTES)
        {
            return;
        }
        Handler::set_title(self.term, title);
    }

    /// `None` is DECSCUSR 0: back to the terminal's default cursor.
    fn set_cursor_style(&mut self, style: Option<CursorStyle>) {
        self.modes.cursor_shape_set = style.is_some();
        Handler::set_cursor_style(self.term, style);
    }

    /// OSC 50 `CursorShape=`: an explicit shape, like DECSCUSR 1-6.
    fn set_cursor_shape(&mut self, shape: CursorShape) {
        self.modes.cursor_shape_set = true;
        Handler::set_cursor_shape(self.term, shape);
    }

    fn input(&mut self, c: char) {
        if may_be_zero_width(c) && shepr_term::width::unicode_codepoint_width(c) == 0 {
            // Match Term::input's append target, including a pending wrap.
            // A cursor move can revisit an already full cell in another batch.
            // Accepted: marks past the limit are dropped. No script stacks
            // nearly as many, and a cell keeps and redraws every one.
            let grid = self.term.grid();
            let mut point = grid.cursor.point;
            if !grid.cursor.input_needs_wrap {
                point.column.0 = point.column.0.saturating_sub(1);
            }
            if grid[point].flags.contains(crate::Flags::WIDE_CHAR_SPACER) {
                point.column.0 = point.column.0.saturating_sub(1);
            }
            if grid[point]
                .zerowidth()
                .is_some_and(|marks| marks.len() >= MAX_ZERO_WIDTH_PER_CELL)
            {
                return;
            }
        }
        if shepr_term::width::is_halfwidth_voiced_mark(c) {
            self.input_halfwidth_voiced_mark(c);
        } else {
            Handler::input(self.term, c);
        }
        // A pending wrap, then a wide character that does not fit.
        self.pushed_rows(2);
    }

    fn goto(&mut self, line: i32, col: usize) {
        Handler::goto(self.term, line, col);
    }

    fn goto_line(&mut self, line: i32) {
        Handler::goto_line(self.term, line);
    }

    fn goto_col(&mut self, col: usize) {
        // In 0.26 this and the vertical moves feed physical rows to
        // origin-relative goto. The margins are private, so correcting
        // the origin and clamping motion there belongs in Term. Accepted
        // until upstream fixes it: agents rarely combine origin mode with
        // relative motion, and a patched copy would need carrying forward at
        // every bump.
        Handler::goto_col(self.term, col);
    }

    fn insert_blank(&mut self, count: usize) {
        Handler::insert_blank(self.term, count);
    }

    fn move_up(&mut self, rows: usize) {
        Handler::move_up(self.term, rows);
    }

    fn move_down(&mut self, rows: usize) {
        Handler::move_down(self.term, rows);
    }

    fn identify_terminal(&mut self, intermediate: Option<char>) {
        Handler::identify_terminal(self.term, intermediate);
    }

    fn device_status(&mut self, arg: usize) {
        Handler::device_status(self.term, arg);
    }

    fn move_forward(&mut self, col: usize) {
        Handler::move_forward(self.term, col);
    }

    fn move_backward(&mut self, col: usize) {
        Handler::move_backward(self.term, col);
    }

    fn move_down_and_cr(&mut self, row: usize) {
        Handler::move_down_and_cr(self.term, row);
    }

    fn move_up_and_cr(&mut self, row: usize) {
        Handler::move_up_and_cr(self.term, row);
    }

    fn put_tab(&mut self, count: u16) {
        Handler::put_tab(self.term, count);
        // A tab past the last column wraps.
        self.pushed_rows(1);
    }

    fn backspace(&mut self) {
        Handler::backspace(self.term);
    }

    fn carriage_return(&mut self) {
        Handler::carriage_return(self.term);
    }

    fn linefeed(&mut self) {
        Handler::linefeed(self.term);
        self.pushed_rows(1);
    }

    fn bell(&mut self) {
        Handler::bell(self.term);
    }

    fn substitute(&mut self) {
        Handler::substitute(self.term);
    }

    fn newline(&mut self) {
        Handler::newline(self.term);
        self.pushed_rows(1);
    }

    fn set_horizontal_tabstop(&mut self) {
        Handler::set_horizontal_tabstop(self.term);
    }

    fn scroll_up(&mut self, rows: usize) {
        Handler::scroll_up(self.term, rows);
        // alacritty clamps the scroll to the scroll region.
        let screen_lines = self.term.screen_lines();
        self.pushed_rows(rows.min(screen_lines));
    }

    fn scroll_down(&mut self, rows: usize) {
        Handler::scroll_down(self.term, rows);
    }

    fn insert_blank_lines(&mut self, count: usize) {
        Handler::insert_blank_lines(self.term, count);
    }

    fn delete_lines(&mut self, count: usize) {
        Handler::delete_lines(self.term, count);
        // At the top of the scroll region this scrolls into history, clamped
        // to the screen.
        let screen_lines = self.term.screen_lines();
        self.pushed_rows(count.min(screen_lines));
    }

    fn erase_chars(&mut self, count: usize) {
        Handler::erase_chars(self.term, count);
    }

    fn delete_chars(&mut self, count: usize) {
        // Term clears the last count cells even when the suffix is shorter.
        let remaining = self.term.columns() - self.term.grid().cursor.point.column.0;
        Handler::delete_chars(self.term, count.min(remaining));
    }

    fn move_backward_tabs(&mut self, count: u16) {
        Handler::move_backward_tabs(self.term, count);
    }

    fn move_forward_tabs(&mut self, count: u16) {
        Handler::move_forward_tabs(self.term, count);
    }

    fn save_cursor_position(&mut self) {
        Handler::save_cursor_position(self.term);
    }

    fn restore_cursor_position(&mut self) {
        Handler::restore_cursor_position(self.term);
    }

    fn clear_line(&mut self, mode: LineClearMode) {
        Handler::clear_line(self.term, mode);
    }

    /// `ED 3` purges the primary screen's history: the purged lines are
    /// counted as evicted (their rows are freed, so the row tracker could not
    /// follow them).
    fn clear_screen(&mut self, mode: ClearMode) {
        // Term skips the preceding range on the second row. Let it
        // handle the cursor row, selection and damage as usual.
        if matches!(mode, ClearMode::Above) && self.term.grid().cursor.point.line == Line(1) {
            self.term.grid_mut().reset_region(..Line(1));
        }
        if matches!(mode, ClearMode::Saved) && super::primary_screen_active(self.term) {
            self.settle_rows();
            let purged = self.term.history_size();
            Handler::clear_screen(self.term, mode);
            self.rows.evict(purged);
            self.restore_scrollback_budget_after_history_purge();
            self.resume_rows();
        } else {
            let clears_all = matches!(mode, ClearMode::All);
            Handler::clear_screen(self.term, mode);
            if clears_all {
                // `ED 2` pushes the visible lines into history.
                let screen_lines = self.term.screen_lines();
                self.pushed_rows(screen_lines);
            }
        }
    }

    fn clear_tabs(&mut self, mode: TabulationClearMode) {
        Handler::clear_tabs(self.term, mode);
    }

    fn set_tabs(&mut self, interval: u16) {
        Handler::set_tabs(self.term, interval);
    }

    fn reset_state(&mut self) {
        // RIS empties the primary screen's history and resets every visible
        // line (from the alternate screen too): no earlier row id names a
        // line any more.
        self.settle_rows();
        self.rows.invalidate_primary(self.term);
        Handler::reset_state(self.term);
        self.restore_scrollback_budget_after_history_purge();
        self.resume_rows();
        // alacritty keeps OSC 4/10/11/12 colour overrides across RIS; xterm
        // drops them with the rest of the terminal state. Only the child's
        // overrides live in these slots (host colours sit underneath them in
        // the adapter), so clearing them brings back exactly the host theme.
        for index in 0..color::COUNT {
            if self.term.colors()[index].is_some() {
                Handler::reset_color(self.term, index);
            }
        }
        *self.keyboards = KeyboardStacks::default();
        // A synchronized update belongs to vte's parser, which RIS does not
        // end, so the DECRQM ?2026 state survives it.
        *self.modes = ExtraModes {
            sync_update_in_replay: self.modes.sync_update_in_replay,
            ..ExtraModes::default()
        };
        // alacritty clears its title (and title stack) here without sending
        // an event; report the reset so the pane's title follows.
        self.effects.queue(TerminalEvent::ResetTitle);
    }

    fn reverse_index(&mut self) {
        Handler::reverse_index(self.term);
    }

    fn terminal_attribute(&mut self, attr: Attr) {
        Handler::terminal_attribute(self.term, attr);
    }

    fn set_mode(&mut self, mode: Mode) {
        Handler::set_mode(self.term, mode);
    }

    fn unset_mode(&mut self, mode: Mode) {
        Handler::unset_mode(self.term, mode);
    }

    fn report_mode(&mut self, mode: Mode) {
        Handler::report_mode(self.term, mode);
    }

    fn set_private_mode(&mut self, mode: PrivateMode) {
        if let PrivateMode::Unknown(number) = mode
            && let Some(extra) = modes::extra_mode(number)
        {
            extra.set(self.modes, true);
            match extra {
                ExtraMode::X10Mouse => {
                    // X10 mouse replaces the other tracking modes, as in xterm.
                    for other in [
                        NamedPrivateMode::ReportMouseClicks,
                        NamedPrivateMode::ReportCellMouseMotion,
                        NamedPrivateMode::ReportAllMouseMotion,
                    ] {
                        Handler::unset_private_mode(self.term, other.into());
                    }
                }
                ExtraMode::InBandResize => {
                    if let Some(report) = in_band_size_report(self.host.geometry(self.term)) {
                        self.reply(report);
                    }
                }
                ExtraMode::SgrPixelsMouse => {
                    // 1016 and 1005 select mutually exclusive mouse encodings.
                    Handler::unset_private_mode(self.term, NamedPrivateMode::Utf8Mouse.into());
                }
                ExtraMode::ColorSchemeReport => {}
            }
            return;
        }
        match mode {
            PrivateMode::Named(
                NamedPrivateMode::ReportMouseClicks
                | NamedPrivateMode::ReportCellMouseMotion
                | NamedPrivateMode::ReportAllMouseMotion,
            ) => self.modes.x10_mouse = false,
            PrivateMode::Named(NamedPrivateMode::Utf8Mouse) => {
                self.modes.sgr_pixels_mouse = false;
            }
            PrivateMode::Named(NamedPrivateMode::SyncUpdate) => {
                self.modes.sync_update_in_replay = true;
            }
            PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor) => {
                self.swap_screen(mode, true);
                return;
            }
            // Including 1006, the base SGR mode for 1016's pixel coordinates:
            // applications may resend it without disabling 1016.
            _ => {}
        }
        Handler::set_private_mode(self.term, mode);
    }

    fn unset_private_mode(&mut self, mode: PrivateMode) {
        if let PrivateMode::Unknown(number) = mode
            && let Some(extra) = modes::extra_mode(number)
        {
            extra.set(self.modes, false);
            return;
        }
        match mode {
            // xterm keeps one variable for 9/1000/1002/1003, so
            // resetting any of them turns X10 reporting off too.
            PrivateMode::Named(
                NamedPrivateMode::ReportMouseClicks
                | NamedPrivateMode::ReportCellMouseMotion
                | NamedPrivateMode::ReportAllMouseMotion,
            ) => self.modes.x10_mouse = false,
            PrivateMode::Named(NamedPrivateMode::SyncUpdate) => {
                self.modes.sync_update_in_replay = false;
            }
            PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor) => {
                self.swap_screen(mode, false);
                return;
            }
            _ => {}
        }
        Handler::unset_private_mode(self.term, mode);
    }

    /// alacritty answers "not recognised" for the adapter-modelled modes and
    /// "reset" for 2026 even inside a synchronized update.
    fn report_private_mode(&mut self, mode: PrivateMode) {
        match self.adapter_private_mode(mode) {
            Some(enabled) => {
                let state = if enabled { 1 } else { 2 };
                self.reply(format!("\x1b[?{};{state}$y", mode.raw()));
            }
            None => Handler::report_private_mode(self.term, mode),
        }
    }

    fn set_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        Handler::set_scrolling_region(self.term, top, bottom);
    }

    fn set_keypad_application_mode(&mut self) {
        Handler::set_keypad_application_mode(self.term);
    }

    fn unset_keypad_application_mode(&mut self) {
        Handler::unset_keypad_application_mode(self.term);
    }

    fn set_active_charset(&mut self, index: CharsetIndex) {
        Handler::set_active_charset(self.term, index);
    }

    fn configure_charset(&mut self, index: CharsetIndex, charset: StandardCharset) {
        Handler::configure_charset(self.term, index, charset);
    }

    fn set_color(&mut self, index: usize, color: Rgb) {
        if index == NamedColor::Foreground as usize || index == NamedColor::Background as usize {
            self.effects.note_default_color_set();
        }
        Handler::set_color(self.term, index, color);
    }

    fn dynamic_color_sequence(&mut self, _prefix: String, index: usize, terminator: &str) {
        let Some(target) = crate::color::color_query_target(index) else {
            return;
        };
        let reply_form = if terminator == "\x07" {
            crate::seq::ReplyForm::Bel
        } else {
            crate::seq::ReplyForm::St
        };
        let query = self
            .host
            .color_query(self.term.colors(), target, reply_form);
        self.effects.queue(TerminalEvent::ColorQuery(query));
    }

    fn reset_color(&mut self, index: usize) {
        Handler::reset_color(self.term, index);
    }

    fn clipboard_store(&mut self, clipboard: u8, base64: &[u8]) {
        Handler::clipboard_store(self.term, clipboard, base64);
    }

    fn clipboard_load(&mut self, clipboard: u8, terminator: &str) {
        Handler::clipboard_load(self.term, clipboard, terminator);
    }

    fn decaln(&mut self) {
        Handler::decaln(self.term);
    }

    fn push_title(&mut self) {
        Handler::push_title(self.term);
    }

    fn pop_title(&mut self) {
        Handler::pop_title(self.term);
    }

    /// Not forwarded: alacritty's reply closure multiplies u16 cell sizes.
    fn text_area_size_pixels(&mut self) {
        if let Some(report) = text_area_pixels_report(self.host.geometry(self.term)) {
            self.reply(report);
        }
    }

    /// `CSI 18 t` reports characters, so it is answered with or without pixel
    /// geometry.
    fn text_area_size_chars(&mut self) {
        Handler::text_area_size_chars(self.term);
    }

    fn set_hyperlink(&mut self, hyperlink: Option<Hyperlink>) {
        // Accepted: only one link is bounded, not all of them together. A
        // link lives as long as a cell of the screen or history refers to it,
        // so a pane never holds more link text than the program wrote for the
        // rows that are kept. Cells share a private Arc without a last-drop
        // callback, so a quota that charged each open would run out for good
        // on a pane that keeps rewriting the same cells, and counting the live
        // ones would mean walking the whole history.
        let accepted = hyperlink.filter(|link| {
            link.uri.len() <= MAX_LINK_URI_BYTES
                && link
                    .id
                    .as_ref()
                    .is_none_or(|id| id.len() <= MAX_LINK_ID_BYTES)
        });
        Handler::set_hyperlink(self.term, accepted);
    }

    fn set_mouse_cursor_icon(&mut self, icon: CursorIcon) {
        Handler::set_mouse_cursor_icon(self.term, icon);
    }

    fn report_keyboard_mode(&mut self) {
        let flags = self.active_keyboard().current.bits();
        self.reply(format!("\x1b[?{flags}u"));
    }

    fn push_keyboard_mode(&mut self, mode: KeyboardModes) {
        let stack = self.active_keyboard();
        // The kitty protocol evicts the oldest entry of a full stack, so a
        // program that pushes and later pops still hands its parent the
        // parent's own mode. The bottom one is the screen's mode from before
        // any push, not an entry: keeping it lets the last pop return there.
        if stack.saved.len() >= KEYBOARD_MODE_STACK_MAX_DEPTH {
            stack.saved.remove(1);
        }
        stack.saved.push(stack.current);
        stack.current = mode;
    }

    fn pop_keyboard_modes(&mut self, to_pop: u16) {
        let stack = self.active_keyboard();
        let Some(depth) = stack.saved.len().checked_sub(usize::from(to_pop)) else {
            // Popping past the last push empties the stack, which the kitty
            // protocol defines as resetting every flag, even one set without a push.
            *stack = KeyboardStack::default();
            return;
        };
        if let Some(&previous) = stack.saved.get(depth) {
            stack.current = previous;
            stack.saved.truncate(depth);
        }
    }

    fn set_keyboard_mode(&mut self, mode: KeyboardModes, behavior: KeyboardModesApplyBehavior) {
        let current = &mut self.active_keyboard().current;
        match behavior {
            KeyboardModesApplyBehavior::Replace => *current = mode,
            KeyboardModesApplyBehavior::Union => current.insert(mode),
            KeyboardModesApplyBehavior::Difference => current.remove(mode),
        }
    }

    /// vte dispatches `CSI > 4 ; Pv m` for Pv 0..=2 (missing means 0). The
    /// spellings it drops (`CSI > m`, `CSI > 4 n`, Pv above 2) are still
    /// picked up by the byte scanner.
    fn set_modify_other_keys(&mut self, mode: ModifyOtherKeys) {
        self.modes.modify_other_keys = match mode {
            ModifyOtherKeys::Reset => super::ModifyOtherKeysLevel::Off,
            ModifyOtherKeys::EnableExceptWellDefined => {
                super::ModifyOtherKeysLevel::ExceptWellDefined
            }
            ModifyOtherKeys::EnableAll => super::ModifyOtherKeysLevel::All,
        };
        Handler::set_modify_other_keys(self.term, mode);
    }

    /// Answered here; the pinned alacritty leaves it a no-op.
    fn report_modify_other_keys(&mut self) {
        self.reply_bytes(self.modes.modify_other_keys.set_sequence().to_vec());
    }

    fn set_scp(&mut self, char_path: ScpCharPath, update_mode: ScpUpdateMode) {
        Handler::set_scp(self.term, char_path, update_mode);
    }
}
