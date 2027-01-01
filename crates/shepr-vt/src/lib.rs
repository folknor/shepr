//! Shepr's terminal-core boundary.
//!
//! The emulator underneath is `alacritty_terminal` (pinned in Cargo.toml). The
//! rest of the tree only sees the types in this module; alacritty types stay
//! private here. The adapter is contained in `crates/shepr-vt/src/`.
//!
//! What this adapter adds on top of alacritty:
//! * render snapshots with row dirty flags derived from alacritty's damage
//!   (`RenderState` and borrowed row/cell views);
//! * plain-text formatting for screen reads (`format.rs`);
//! * a `Handler` wrapper the parser drives in place of `Term` (`handler.rs`):
//!   it caps the kitty keyboard-mode stack before alacritty's broken overflow
//!   branch can panic, models modes 9/1016/2031/2048 and modifyOtherKeys,
//!   and bounds the number of zero-width marks stored per cell;
//! * a byte scanner for sequences vte never hands to a `Handler` at all
//!   (OSC 7 / 9;9 / 1337 CurrentDir, OSC 9;4 progress, CSI ? 996 n, CSI 16 t,
//!   XTGETTCAP, CSI ? 3 J, and the modifyOtherKeys spellings vte drops;
//!   `scan.rs`);
//! * query replies in byte order, with OSC colour queries surfaced as
//!   structured [`ColorQuery`] values so the pane can pick the reply form.
//!   Replies from the scanner are the exception inside a synchronized
//!   update: see [`Terminal::write`];
//! * host default colours ([`Terminal::set_default_colors`]) layered under
//!   the child's OSC 10/11 overrides. Host state is never written into the
//!   child's byte stream: that would share the parser, the scanner and
//!   vte's sync buffer with the child and could split its sequences;
//! * the window title, taken from alacritty's own `Title`/`ResetTitle`
//!   events (so OSC 0/2, the CSI 22/23 t title stack and RIS all count);
//! * byte-denominated scrollback limits converted to line counts;
//! * absolute row ids that stay attached to their lines while history is
//!   trimmed ([`Terminal::history_origin`], `rows.rs`);
//! * synchronized-output (mode 2026) timeout flushing.

mod cell;
mod color;
mod damage;
mod effects;
mod emulator;
mod format;
mod handler;
mod history;
mod limits;
mod modes;
mod osc;
mod read;
mod render;
mod rows;
mod scan;
pub use cell::{CellBasicData, CellColor, CellStyle, CellText, CellView, CellWide};
pub use cell::{ColorSource, RenderColors, RowWrap};
use cell::{cell_text, cell_wide};
// The terminal vocabulary the emulator speaks lives in `shepr-term`, so the
// client can share it without linking the emulator; it is re-exported here so
// emulator users name one crate.
pub use shepr_term::mouse::PanePixelMouse;
pub use shepr_term::width::{unicode_codepoint_width, unicode_display_units, unicode_text_width};
pub use shepr_term::{
    AbsRow, ColorQueryTarget, ColorScheme, DecMode, DefaultColor, FocusEvent, KittyKeyboardFlags,
    ModifyOtherKeysLevel, MouseEncoding, MouseProtocol, MouseProtocolMode, Point, RgbColor,
    ScreenRow, ScrollMetrics, ScrollMetricsFields, UnderlineStyle, ViewportPosition, ViewportRow,
    default_palette, default_palette_color, encode_focus,
};
pub use shepr_term::{selection, seq, width};
// limits-exempt: this fixed terminfo name advertises the pane terminal type.
pub const PANE_TERM: &str = "xterm-256color";
pub const PANE_COLORTERM: &str = "truecolor";

pub use color::ColorQuery;
pub use effects::{ClipboardStoreSize, PtyResponse, TerminalEffects, TitleUpdate};
pub use read::TextRow;
pub use render::{CursorVisualStyle, Dirty, RenderState};
pub use scan::{Progress, ProgressState, WorkingDirectoryReport};

use std::fmt;
use std::mem;
use std::time::Instant;

use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Config, Osc52, Term, TermMode};
use vte::ansi::{Color, CursorShape, NamedColor, Processor, Rgb};

use self::color::HostDefaults;
use self::damage::Damage;
use self::effects::{Effects, Listener};
use self::emulator::{Emulator, SyncUpdateTimeout};
use self::handler::CoreHandler;
use self::history::HistoryCapacity;
use self::rows::RowOrigin;
use self::scan::{ScanEvent, Scanner};
use shepr_core::scrollback::ScrollbackBudget;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    RowNotRetained,
    ColumnOutOfRange,
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RowNotRetained => f.write_str("terminal row is not retained"),
            Self::ColumnOutOfRange => f.write_str("terminal column out of range"),
        }
    }
}

impl std::error::Error for ReadError {}

// Unicode private-use codepoint used by the kitty graphics unicode-placeholder
// convention. Shepr does not render kitty graphics, but programs may still
// emit this codepoint as literal text; keep filtering it out of copied,
// history and rendered text so stray placeholder glyphs don't leak into
// user-visible output.
// limits-exempt: the codepoint the kitty graphics protocol defines.
pub(crate) const KITTY_UNICODE_PLACEHOLDER: u32 = 0x10EEEE;

/// Fallback colours used until the program or host sets its own defaults.
const DEFAULT_FOREGROUND: RgbColor = RgbColor {
    r: 0xff,
    g: 0xff,
    b: 0xff,
};
const DEFAULT_BACKGROUND: RgbColor = RgbColor { r: 0, g: 0, b: 0 };

// This parser boundary returns clipboard effects as data and has no logging
// dependency; oversize-store diagnostics belong with the pane-level consumer.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveScreen {
    Primary,
    Alternate,
}

/// Input-related terminal modes captured together from one terminal state.
/// Pane callers collect this while holding the shared core lock, then make
/// one event's routing and encoding decisions from this value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputModes {
    alternate_screen: bool,
    application_cursor_keys: bool,
    bracketed_paste: bool,
    focus_reporting: bool,
    mouse_protocol: Option<MouseProtocol>,
    /// Mode 1016 may be enabled before mouse tracking itself is enabled.
    pixel_mouse: PanePixelMouse,
    mouse_alternate_scroll: bool,
    kitty_keyboard_flags: KittyKeyboardFlags,
    modify_other_keys: ModifyOtherKeysLevel,
    color_scheme_reporting: bool,
}

impl InputModes {
    pub const fn alternate_screen_active(self) -> bool {
        self.alternate_screen
    }

    pub const fn application_cursor_keys_enabled(self) -> bool {
        self.application_cursor_keys
    }

    pub const fn bracketed_paste_enabled(self) -> bool {
        self.bracketed_paste
    }

    pub const fn focus_reporting_enabled(self) -> bool {
        self.focus_reporting
    }

    pub const fn mouse_protocol(self) -> Option<MouseProtocol> {
        self.mouse_protocol
    }

    pub const fn pixel_mouse(self) -> PanePixelMouse {
        self.pixel_mouse
    }

    pub const fn mouse_alternate_scroll_enabled(self) -> bool {
        self.mouse_alternate_scroll
    }

    pub const fn kitty_keyboard_flags(self) -> KittyKeyboardFlags {
        self.kitty_keyboard_flags
    }

    pub const fn modify_other_keys_level(self) -> ModifyOtherKeysLevel {
        self.modify_other_keys
    }

    pub const fn color_scheme_reporting_enabled(self) -> bool {
        self.color_scheme_reporting
    }

    pub fn mouse_tracking_enabled(self) -> bool {
        self.mouse_protocol.is_some()
    }

    pub fn plain_page_keys_use_host_scrollback(self) -> bool {
        !self.alternate_screen
            && !self.mouse_tracking_enabled()
            // Bracketed paste distinguishes zsh's line editor (where it's on)
            // from e.g. less -X (where it's off).
            && (!self.application_cursor_keys || self.bracketed_paste)
    }
}

/// Movement of the user-visible viewport, independent of screen observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollTowards {
    Older(usize),
    Newer(usize),
}

fn term_config(scrolling_history: usize) -> Config {
    Config {
        scrolling_history,
        osc52: Osc52::OnlyCopy,
        ..Config::default()
    }
}

struct TermSize {
    columns: usize,
    screen_lines: usize,
}

impl Dimensions for TermSize {
    fn total_lines(&self) -> usize {
        self.screen_lines
    }

    fn screen_lines(&self) -> usize {
        self.screen_lines
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

/// Result of a host-requested clear operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearScreenOutcome {
    Cleared,
    AlternateScreenActive,
}

/// The terminal, as parts with one concern each. Parser-driven mutation
/// borrows the parts it needs side by side (`with_handler`).
pub struct Terminal {
    /// `Term`, its parser and the adapter state that tracks both.
    emu: Emulator,
    /// Scans the sequences vte never dispatches (`scan.rs`).
    scanner: Scanner,
    pending_osc: Option<Vec<u8>>,
    /// The history line capacity and the byte budget behind it.
    history: HistoryCapacity,
    /// Absolute row accounting (`rows.rs`): lines evicted from the top of
    /// the primary screen, so `origin + screen row` never shifts.
    rows: RowOrigin,
    /// The host's palette, default colours, cell pitch and colour scheme.
    host: HostDefaults,
    /// The effects outbox the pane collects.
    effects: Effects,
    /// Generation counters [`RenderState`] reads.
    damage: Damage,
}

/// The one rule for selecting the active alacritty grid.
fn primary_screen_active<T>(term: &Term<T>) -> bool {
    !term.mode().contains(TermMode::ALT_SCREEN)
}

impl Terminal {
    pub fn new(geometry: shepr_core::geometry::PaneGeometry, scrollback: ScrollbackBudget) -> Self {
        let columns = usize::from(geometry.cols());
        let screen_lines = usize::from(geometry.rows());
        let history = HistoryCapacity::new(scrollback, columns);
        let effects = Effects::new();
        let emu = Emulator::new(
            history.lines().get(),
            columns,
            screen_lines,
            effects.listener(),
        );
        let mut host = HostDefaults::new();
        host.set_cell(geometry.cell());
        Self {
            emu,
            scanner: Scanner::default(),
            pending_osc: None,
            history,
            rows: RowOrigin::new(),
            host,
            effects,
            damage: Damage::new(screen_lines),
        }
    }

    /// Turns the collection of complete OSC bodies on or off. While on,
    /// [`TerminalEffects::osc_bodies`] carries each OSC the terminal saw,
    /// framed the way the parser framed it, except that a body over the
    /// scanner's size bound is left out entirely (not truncated). Off by
    /// default.
    pub fn set_osc_body_capture(&mut self, capture: bool) {
        self.scanner.set_capture_osc_bodies(capture);
    }

    /// Feed child output into the terminal. Replies are queued in byte order
    /// and collected with [`Terminal::take_effects`].
    ///
    /// Everything vte dispatches to a `Handler` (including the adapter's own
    /// modes, RIS and DECRQM in `handler.rs`) is
    /// applied in byte order, and inside a synchronized update (mode 2026) only
    /// when vte replays the buffered frame. Scanner events with a spelling vte
    /// dispatches are fed back through the parser at their byte offset too.
    /// Queries such as XTGETTCAP, `CSI ? 996 n` and `CSI 16 t` have no such
    /// dispatch point, so their replies are applied as their bytes arrive. This
    /// puts scanner replies ahead of core replies requested earlier in the same
    /// frame. Deferring replies to the end of the frame would put them after a
    /// DA1 sentinel's answer, so the program could conclude the capability is
    /// missing and read the late reply as input. Working-directory and progress
    /// reports are side-band observations of the child's live state; they do
    /// not change parser or emulator state and are collected as they arrive.
    pub fn write(&mut self, bytes: &[u8]) {
        // clock-io-ok: callers without a read boundary of their own write now.
        self.write_at(bytes, Instant::now());
    }

    /// Feed child output using the caller's clock for synchronized-update
    /// deadlines. The ordinary `write` entry point supplies the current time.
    pub fn write_at(&mut self, bytes: &[u8], now: Instant) {
        if bytes.is_empty() {
            return;
        }
        let mut skipping_oversized_osc = self.scanner.has_oversized_osc();
        let events = self.scanner.scan_stream(bytes);
        let mut written = 0usize;
        // An input without scanner events takes one parser batch. Keep event
        // boundaries so injected spellings and scanner replies stay at their
        // original byte positions, including inside synchronized updates.
        let mut events = events.into_iter().peekable();
        while let Some(scanned) = events.next() {
            // An OSC that is whole in this input and needs no rewrite stays in
            // the surrounding batch: each batch of its own costs another round
            // of row and damage accounting, which link-heavy output would pay
            // twice a link.
            if !skipping_oversized_osc
                && scanned.event == ScanEvent::HoldOsc
                && events
                    .next_if(|next| {
                        next.event == ScanEvent::FlushOsc
                            && osc::passes_unchanged(&bytes[scanned.end..next.end])
                    })
                    .is_some()
            {
                continue;
            }
            let end = scanned.end.min(bytes.len());
            if end > written {
                if !skipping_oversized_osc {
                    self.feed_segment(&bytes[written..end], now);
                }
                written = end;
            }
            match scanned.event {
                ScanEvent::HoldOsc => self.pending_osc = Some(Vec::new()),
                ScanEvent::FlushOsc => {
                    if let Some(body) = self.pending_osc.take() {
                        self.advance(&osc::validated(body), now);
                    }
                }
                ScanEvent::AbortOversizedOsc {
                    clipboard_store_bytes_at_least,
                } => {
                    // vte's std parser retains OSC bodies without a size cap.
                    // End it at our bound, then omit the remainder until the
                    // scanner sees the original terminator.
                    // CAN dispatches the prefix even on synchronized replay.
                    // Only an explicit link close may reach it on overflow.
                    if self
                        .pending_osc
                        .take()
                        .is_some_and(|body| body.starts_with(b"8;"))
                    {
                        self.advance(b"8;;", now);
                    }
                    self.advance(b"\x18", now);
                    if let Some(minimum_bytes) = clipboard_store_bytes_at_least {
                        self.effects
                            .note_cut_oversized_clipboard_store(minimum_bytes);
                    }
                    skipping_oversized_osc = true;
                }
                ScanEvent::ResumeAfterOversizedOsc => skipping_oversized_osc = false,
                event => self.apply_scan_event(event, now),
            }
        }
        if written < bytes.len() && !skipping_oversized_osc {
            self.feed_segment(&bytes[written..], now);
        }
    }

    fn feed_segment(&mut self, bytes: &[u8], now: Instant) {
        if let Some(body) = &mut self.pending_osc {
            // Match vte's ignored C0 bytes. Bound separators too, since they
            // do not count towards the parser's raw payload limit.
            let room = limits::MAX_HELD_OSC_BYTES + 1 - body.len();
            body.extend(
                bytes
                    .iter()
                    .copied()
                    .filter(|byte| *byte >= 0x20)
                    .take(room),
            );
        } else {
            self.advance(bytes, now);
        }
    }

    fn advance(&mut self, bytes: &[u8], now: Instant) {
        self.emu.set_clock(now);
        self.with_handler(|handler, parser| parser.advance(handler, bytes));
    }

    /// Runs an operation with the parser and its handler inside one row batch.
    /// Every parser-driven terminal mutation must use this entry point so the
    /// row tracker and queued events are settled together.
    fn with_handler<R>(
        &mut self,
        operation: impl FnOnce(&mut CoreHandler<'_, Listener>, &mut Processor<SyncUpdateTimeout>) -> R,
    ) -> R {
        let Self {
            emu,
            history,
            rows,
            host,
            effects,
            damage,
            ..
        } = self;
        let Emulator {
            term,
            parser,
            keyboards,
            modes,
        } = emu;

        rows.begin(term);
        let result = {
            let mut handler = CoreHandler {
                term,
                keyboards,
                modes,
                host,
                effects,
                rows,
                history,
            };
            operation(&mut handler, parser)
        };
        rows.finish(term, history.lines());
        effects.drain();
        damage.collect(term);
        result
    }

    /// The xterm modifyOtherKeys level the child selected (0, 1 or 2).
    pub fn modify_other_keys_level(&self) -> ModifyOtherKeysLevel {
        self.emu.modes.modify_other_keys
    }

    /// Ends a synchronized update (mode 2026) whose timeout has passed so its
    /// buffered output becomes visible. The runtime calls this from its tick
    /// path, before rendering or before parsing later child output. Returns
    /// whether an expired update was ended, even if it contained no visible
    /// changes.
    ///
    /// VTE's shepr-owned timeout stores the frame deadline; supplying `now`
    /// here keeps expiry checks runtime-driven and lets tests exercise either
    /// side of that deadline without sleeping.
    ///
    /// The frame's effects (replies, clipboard writes, title and colour
    /// changes) stay queued like any other write's, for whoever collects
    /// them next; nothing here discards them.
    pub fn tick(&mut self, now: Instant) -> bool {
        // vte arms this deadline on BSU; ending the frame also applies its mode
        // transition when the buffered content made no visible changes.
        let expired = self
            .emu
            .sync_deadline()
            .is_some_and(|deadline| now >= deadline);
        if expired {
            self.emu.set_clock(now);
            self.with_handler(|handler, parser| parser.stop_sync(handler));
        }
        expired
    }

    /// Whether the parser is buffering a synchronized update (BSU seen, ESU or
    /// timeout not yet): the screen is not drawable. This is the parser's
    /// deadline, which `mode_get(DecMode::SynchronizedOutput)` answers from; it
    /// is not the replay-order flag DECRQM ?2026 reads
    /// (`ExtraModes::sync_update_in_replay`), which differs inside a buffered
    /// frame.
    pub fn sync_update_buffering(&self) -> bool {
        self.emu.sync_deadline().is_some()
    }

    /// When the pending synchronized update will be force-ended, if one is active.
    pub fn synchronized_output_deadline(&self) -> Option<Instant> {
        self.emu.sync_deadline()
    }

    pub fn take_pty_responses(&mut self) -> Vec<PtyResponse> {
        self.effects.take_responses()
    }

    /// Collect every queued effect at one boundary. The returned value can be
    /// dropped when the caller intentionally discards all effects.
    /// Drain each read or timeout batch. A tick and the following write
    /// share one ordered batch in the pane. Replies and clipboard stores
    /// accumulate until collected and cannot be coalesced like titles.
    pub fn take_effects(&mut self) -> TerminalEffects {
        self.effects.take()
    }

    fn apply_scan_event(&mut self, event: ScanEvent, now: Instant) {
        match event {
            // `write_at` consumes these boundaries while slicing parser input.
            ScanEvent::HoldOsc
            | ScanEvent::FlushOsc
            | ScanEvent::AbortOversizedOsc { .. }
            | ScanEvent::ResumeAfterOversizedOsc => {}
            ScanEvent::ColorSchemeQuery => {
                if let Some(scheme) = self.host.color_scheme() {
                    self.effects.push_bytes(scheme.report().to_vec());
                }
            }
            ScanEvent::CellSizeQuery => {
                // Mouse coordinates use this same integer pitch. A clamped
                // extent can have trailing pixels outside the last cell.
                if let Some(extent) = self.pixel_extent() {
                    let (cell_width, cell_height) = extent.cell_pitch();
                    let reply = seq::CellSizeReply(shepr_core::geometry::CellReport {
                        width: cell_width,
                        height: cell_height,
                    })
                    .to_string();
                    self.effects.push_bytes(reply.into_bytes());
                }
            }
            ScanEvent::Xtgettcap(replies) => {
                for reply in replies {
                    self.effects.push_bytes(reply);
                }
            }
            // Working-directory and progress payloads describe live child
            // state, not parser state, so publish them as bytes arrive.
            ScanEvent::WorkingDirectory(payload) => self.effects.push_working_directory(payload),
            ScanEvent::Progress(progress) => self.effects.set_progress(progress),
            ScanEvent::OscBody(body) => self.effects.push_osc_body(body),
            // The parser has just consumed (and ignored) `CSI ? 3 J`; feed the
            // ED3 spelling it does dispatch. Going through the parser keeps
            // the erase in byte order even inside a synchronized update.
            ScanEvent::EraseScrollback => self.advance(b"\x1b[3J", now),
            // Feed a spelling vte dispatches rather than updating adapter
            // state here. During synchronized output the parser buffers these
            // bytes and replays them in order with the surrounding frame.
            ScanEvent::ModifyOtherKeys(level) => {
                self.advance(level.set_sequence(), now);
            }
        }
    }

    fn push_in_band_size_report(&mut self) {
        if let Some(report) = handler::in_band_size_report(self.current_geometry()) {
            self.effects.push_bytes(report.into_bytes());
        }
    }

    fn current_geometry(&self) -> shepr_core::geometry::PaneGeometry {
        self.host.geometry(&self.emu.term)
    }

    /// Whether the child chose a cursor shape (DECSCUSR 1-6 or OSC 50) that
    /// is still in effect.
    pub fn cursor_shape_overridden(&self) -> bool {
        self.emu.modes.cursor_shape_set
    }

    pub fn resize(&mut self, geometry: shepr_core::geometry::PaneGeometry) {
        let cols = geometry.cols();
        let rows = geometry.rows();
        let cell = geometry.cell();
        let columns = usize::from(cols);
        let screen_lines = usize::from(rows);
        let columns_changed = columns != self.emu.term.columns();
        let lines_changed = screen_lines != self.emu.term.screen_lines();
        let geometry_changed = columns_changed || lines_changed || cell != self.host.cell();

        // A column change re-wraps every line, so no earlier row id may keep
        // naming one. So does any reflow of the primary screen while the
        // alternate one is active: the tracker cannot see the inactive grid.
        // A height change on the primary screen only moves lines between
        // screen and history (evicting at the history limit), which the
        // tracker follows.
        let alternate = !primary_screen_active(&self.emu.term);
        let rewraps = columns_changed || (alternate && lines_changed);
        if rewraps {
            self.rows.invalidate_primary(&self.emu.term);
        } else {
            self.rows.begin(&self.emu.term);
            // A shorter screen pushes its top lines into history.
            self.rows
                .count_pushed(self.emu.term.screen_lines().saturating_sub(screen_lines));
        }

        // Grow capacity before reflow. A height change never lowers it:
        // growing the height pulls history onto the screen, and a capacity
        // floor at the shrunken history would leave no room to put those
        // lines back on the next shrink, recycling the oldest retained rows.
        let budget_lines = self.history.budget_lines(columns);
        if budget_lines > self.history.lines() {
            self.history
                .set(&mut self.emu.term, &self.effects, budget_lines);
        }
        self.emu.term.resize(TermSize {
            columns,
            screen_lines,
        });
        // The byte budget buys fewer lines at a wider width. After a width
        // change on the primary screen (row ids are retired by the rewrap
        // anyway), lower the capacity toward the new budget, but never below
        // the lines held in history and on screen: dropping content that fit
        // before would make a zoom/unzoom cycle destroy scrollback, and the
        // screen lines must still fit when a later shrink pushes them back.
        // A widened pane can thus hold more than its byte budget, bounded by
        // the content it already had, until it narrows or its history is
        // cleared.
        if columns_changed {
            self.history.settle_width(&mut self.emu.term, &self.effects);
        }
        if rewraps {
            self.rows.observe(&self.emu.term);
        } else {
            self.rows.finish(&self.emu.term, self.history.lines());
        }
        self.host.set_cell(cell);
        self.effects.drain();
        self.damage.collect(&mut self.emu.term);
        if geometry_changed && self.emu.modes.in_band_resize {
            self.push_in_band_size_report();
        }
    }

    pub fn set_color_scheme(&mut self, color_scheme: Option<ColorScheme>) -> Option<ColorScheme> {
        self.host.replace_color_scheme(color_scheme)
    }

    /// The live value of a DEC private mode; `false` when the table in
    /// `modes.rs` reports it as unsupported.
    pub fn mode_get(&self, mode: DecMode) -> bool {
        let spec = modes::lookup(mode);
        match spec.get {
            modes::Getter::Term(flag) if flag == TermMode::ALT_SCREEN => {
                !primary_screen_active(&self.emu.term)
            }
            modes::Getter::Term(flag) => self.emu.term.mode().contains(flag),
            modes::Getter::CursorBlink => self.emu.term.cursor_style().blinking,
            modes::Getter::Extra(extra) => extra.get(&self.emu.modes),
            modes::Getter::SyncUpdateBuffering => self.sync_update_buffering(),
            modes::Getter::Unsupported => false,
        }
    }

    /// Active kitty keyboard flags (bit 0 disambiguate through bit 4 associated text).
    pub fn kitty_keyboard_flags(&self) -> KittyKeyboardFlags {
        let mode = self
            .emu
            .keyboards
            .active(primary_screen_active(&self.emu.term));
        KittyKeyboardFlags::from_bits_retain(u16::from(mode.bits()))
    }

    pub fn mouse_tracking_enabled(&self) -> bool {
        self.mouse_tracking_mode(*self.emu.term.mode()).is_some()
    }

    /// The tracking and coordinate protocol the child selected, with the
    /// same precedence used by every pane input path.
    pub fn mouse_protocol(&self) -> Option<MouseProtocol> {
        self.mouse_protocol_for_terminal_mode(*self.emu.term.mode())
    }

    fn mouse_tracking_mode(&self, terminal_mode: TermMode) -> Option<MouseProtocolMode> {
        if terminal_mode.contains(TermMode::MOUSE_MOTION) {
            Some(MouseProtocolMode::AnyMotion)
        } else if terminal_mode.contains(TermMode::MOUSE_DRAG) {
            Some(MouseProtocolMode::ButtonMotion)
        } else if terminal_mode.contains(TermMode::MOUSE_REPORT_CLICK) {
            Some(MouseProtocolMode::PressRelease)
        } else if self.emu.modes.x10_mouse {
            Some(MouseProtocolMode::Press)
        } else {
            None
        }
    }

    fn mouse_protocol_for_terminal_mode(&self, terminal_mode: TermMode) -> Option<MouseProtocol> {
        let mode = self.mouse_tracking_mode(terminal_mode)?;
        let encoding = if terminal_mode.contains(TermMode::SGR_MOUSE) {
            MouseEncoding::Sgr
        } else if terminal_mode.contains(TermMode::UTF8_MOUSE) {
            MouseEncoding::Utf8
        } else {
            MouseEncoding::Default
        };
        Some(MouseProtocol { mode, encoding })
    }

    /// Whether the child set mode 1016 and the extent it was told. The one
    /// reader of the 1016 bit for everything outside the parser.
    pub fn pixel_mouse(&self) -> PanePixelMouse {
        PanePixelMouse::new(
            self.emu.modes.sgr_pixels_mouse,
            self.current_geometry().pixel_extent(),
        )
    }

    /// Capture every mode needed to route and encode one pane input event.
    /// Pane wrappers call this while holding the shared core lock.
    pub fn input_modes(&self) -> InputModes {
        let terminal_mode = *self.emu.term.mode();
        InputModes {
            alternate_screen: self.active_screen() == ActiveScreen::Alternate,
            application_cursor_keys: terminal_mode.contains(TermMode::APP_CURSOR),
            bracketed_paste: terminal_mode.contains(TermMode::BRACKETED_PASTE),
            focus_reporting: terminal_mode.contains(TermMode::FOCUS_IN_OUT),
            mouse_protocol: self.mouse_protocol_for_terminal_mode(terminal_mode),
            pixel_mouse: self.pixel_mouse(),
            mouse_alternate_scroll: terminal_mode.contains(TermMode::ALTERNATE_SCROLL),
            kitty_keyboard_flags: self.kitty_keyboard_flags(),
            modify_other_keys: self.modify_other_keys_level(),
            color_scheme_reporting: self.emu.modes.color_scheme_report,
        }
    }

    pub fn active_screen(&self) -> ActiveScreen {
        if primary_screen_active(&self.emu.term) {
            ActiveScreen::Primary
        } else {
            ActiveScreen::Alternate
        }
    }

    /// Compare within one server boot. Swaps, RIS and reflows
    /// replace the row space. Edits and scrolling leave it live, so callers
    /// must still check individual rows for eviction.
    pub fn screen_generation(&self) -> u64 {
        self.rows.generation
    }

    pub fn total_rows(&self) -> usize {
        self.emu.term.total_lines()
    }

    pub fn scrollbar(&self) -> ScrollMetrics {
        ScrollMetrics::new(
            self.emu.term.grid().display_offset(),
            self.emu.term.history_size(),
            self.emu.term.screen_lines(),
            self.history_origin(),
        )
        .on_screen(self.screen_generation())
    }

    pub fn set_scroll_offset_from_bottom(&mut self, offset: usize) {
        let offset = offset.min(self.emu.term.history_size());
        self.scroll_viewport_row(ScreenRow(self.emu.term.history_size() - offset));
    }

    /// The absolute row id of screen row 0, the oldest retained line.
    ///
    /// A primary-screen line's absolute row id is `history_origin() + its
    /// screen row`. Primary screen rows shift under a caller whenever lines
    /// leave the top of the retained buffer (history at its line limit evicting
    /// its oldest line on every new one, `ED 3`, the host's clear); absolute
    /// ids do not: an id names the same primary line for as long as it is
    /// retained and is never reused, and ids below the origin name lines that
    /// are gone. A column change (which re-wraps every line) and RIS move the
    /// origin past every earlier id. On the alternate screen and on a primary
    /// screen without scrollback, nothing identifies a line once it scrolls
    /// off: rows there are viewport rows and the origin stays put (`rows.rs`).
    /// Alternate viewport coordinates can therefore numerically collide with
    /// primary row ids and identify only the current viewport row, not a stable
    /// line. Consumers retaining an alternate-screen location must include
    /// the active screen and invalidate the location when the screen changes.
    pub fn history_origin(&self) -> AbsRow {
        AbsRow(self.rows.origin())
    }

    /// The screen row of an absolute row id, `None` for a line that is no
    /// longer (or not yet) retained.
    pub fn screen_row_for_absolute(&self, row: AbsRow) -> Option<ScreenRow> {
        let y = usize::try_from(row.0.checked_sub(self.rows.origin())?).ok()?;
        (y < self.emu.term.total_lines()).then_some(ScreenRow(y))
    }

    /// The absolute row id of screen row `y`.
    pub fn absolute_row_for_screen(&self, y: ScreenRow) -> AbsRow {
        self.history_origin().saturating_add(y.0)
    }

    /// Clears the screen and scrollback but keeps the cursor's (possibly
    /// soft-wrapped) line, moved to the top of the screen together with any
    /// DECSC-saved cursor position. For an overlong line, keep the cursor
    /// row and as many preceding rows as fit, then any trailing rows that fit.
    /// Cleared rows are blank in default colours,
    /// whatever SGR the child has active. A no-op returning
    /// `AlternateScreenActive` while the alternate screen is active: the full-screen app owns
    /// that screen, and the primary history must survive until it exits.
    pub fn clear_screen(&mut self) -> ClearScreenOutcome {
        if !primary_screen_active(&self.emu.term) {
            return ClearScreenOutcome::AlternateScreenActive;
        }
        let screen_lines = self.emu.term.screen_lines();
        let last_column = self.emu.term.last_column();
        let history = self.emu.term.history_size();
        let grid = self.emu.term.grid_mut();
        // This is a host action, not the child's erase, so vacated rows are
        // blank in default colours rather than filled with the child's current
        // pen (`scroll_up` and `reset_region` fill from the cursor template).
        let pen = mem::take(&mut grid.cursor.template);
        let mut top = grid.cursor.point.line;
        let screen_lines_line = i32::try_from(screen_lines).unwrap_or(i32::MAX);
        let earliest = grid
            .topmost_line()
            .max(Line(grid.cursor.point.line.0 + 1 - screen_lines_line));
        while top > earliest
            && grid[Line(top.0 - 1)][last_column]
                .flags
                .contains(Flags::WRAPLINE)
        {
            top = Line(top.0 - 1);
        }
        let last_line = Line(screen_lines_line - 1);
        let mut bottom = grid.cursor.point.line;
        while bottom < last_line && grid[bottom][last_column].flags.contains(Flags::WRAPLINE) {
            bottom = Line(bottom.0 + 1);
        }
        let truncated = bottom.0 - top.0 >= screen_lines_line;
        let shift = usize::try_from(top.0).unwrap_or(0);
        if top < Line(0) {
            // Copy backwards so a destination never overwrites a pending source.
            for row in (0..screen_lines_line).rev() {
                grid[Line(row)] = grid[Line(row + top.0)].clone();
            }
        } else if shift > 0 {
            grid.scroll_up(&(Line(0)..Line(screen_lines_line)), shift);
        }
        grid.cursor.point.line.0 -= top.0;
        let saved = &mut grid.saved_cursor.point.line;
        saved.0 = (saved.0 - top.0).clamp(0, last_line.0);
        bottom = Line((bottom.0 - top.0).min(last_line.0));
        if truncated {
            grid[bottom][last_column].flags.remove(Flags::WRAPLINE);
        }
        let kept_rows = usize::try_from(bottom.0 + 1).unwrap_or(1);
        if kept_rows < screen_lines {
            grid.reset_region(Line(i32::try_from(kept_rows).unwrap_or(i32::MAX))..);
        }
        grid.cursor.template = pen;
        grid.clear_history();
        // Everything above the kept line is gone: the history and the
        // `shift` screen rows the kept line moved up over.
        self.rows
            .evict(history.saturating_add_signed(top.0 as isize));
        self.history
            .restore_after_purge(&mut self.emu.term, &self.effects);
        self.damage.bump_full();
        ClearScreenOutcome::Cleared
    }

    pub fn scroll_viewport_bottom(&mut self) {
        self.emu.term.scroll_display(Scroll::Bottom);
        self.damage.collect(&mut self.emu.term);
    }

    /// Scroll the user-visible viewport without signed caller conventions.
    pub fn scroll_viewport_delta(&mut self, towards: ScrollTowards) {
        let current = self.emu.term.grid().display_offset();
        let target = match towards {
            ScrollTowards::Older(rows) => current.saturating_add(rows),
            ScrollTowards::Newer(rows) => current.saturating_sub(rows),
        };
        self.set_scroll_offset_from_bottom(target);
    }

    /// Scrolls so the viewport's top row is screen row `row` (0 = oldest),
    /// clamped to the available history.
    pub fn scroll_viewport_row(&mut self, row: ScreenRow) {
        let history = self.emu.term.history_size();
        let target_offset = history - row.0.min(history);
        let current = self.emu.term.grid().display_offset();
        let target_offset_i64 = i64::try_from(target_offset).unwrap_or(i64::MAX);
        let current_i64 = i64::try_from(current).unwrap_or(i64::MAX);
        // row.min(history) keeps the first subtraction nonnegative. These
        // offsets are in [0, i64::MAX], so their difference cannot overflow
        // i64; clamp to Scroll::Delta's range before converting to i32.
        let delta = i32::try_from(
            (target_offset_i64 - current_i64).clamp(i64::from(i32::MIN), i64::from(i32::MAX)),
        )
        .unwrap_or(i32::MAX);
        if delta != 0 {
            self.emu.term.scroll_display(Scroll::Delta(delta));
            self.damage.collect(&mut self.emu.term);
        }
    }

    pub fn cols(&self) -> u16 {
        saturating_u16(self.emu.term.columns())
    }

    pub fn rows(&self) -> u16 {
        saturating_u16(self.emu.term.screen_lines())
    }

    /// The cursor's row in the retained screen buffer: the live screen starts
    /// at the buffer's last `rows()` rows, whatever the viewport shows.
    pub fn cursor_screen_row(&self) -> ScreenRow {
        let line = self.emu.term.grid().cursor.point.line.0.max(0);
        let line = usize::try_from(line).unwrap_or(usize::MAX);
        let live_top = self
            .emu
            .term
            .total_lines()
            .saturating_sub(self.emu.term.screen_lines());
        ScreenRow(live_top.saturating_add(line))
    }

    /// The pane's ioctl-representable pixel extent, absent without a cell pitch.
    pub fn pixel_extent(&self) -> Option<shepr_core::geometry::PanePixelExtent> {
        self.current_geometry().pixel_extent()
    }
}

fn saturating_u16(value: usize) -> u16 {
    u16::try_from(value).unwrap_or(u16::MAX)
}

#[cfg(test)]
impl PtyResponse {
    /// The reply the terminal would send on its own (colour queries answered
    /// with `core_color`, dropped when that is unset).
    fn into_core_bytes(self) -> Option<Vec<u8>> {
        match self {
            Self::Bytes(bytes) => Some(bytes),
            Self::ColorQuery(query) => query.core_color.map(|color| query.encode(color)),
        }
    }
}

#[cfg(test)]
impl Terminal {
    pub fn scrollback_rows(&self) -> usize {
        self.emu.term.history_size()
    }

    /// The cursor colour set with OSC 12, if any.
    fn effective_cursor_color(&self) -> Option<RgbColor> {
        self.emu.term.colors()[NamedColor::Cursor].map(color::rgb_from_vte)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod alloc_tests;
