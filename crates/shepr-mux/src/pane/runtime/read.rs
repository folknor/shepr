use super::*;

/// Why the detector could not read one coherent snapshot from the pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentDetectionReadError {
    TerminalCorePoisoned,
    ScreenReadFailed(shepr_vt::ReadError),
}

impl std::fmt::Display for AgentDetectionReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TerminalCorePoisoned => f.write_str("terminal core lock is poisoned"),
            Self::ScreenReadFailed(error) => {
                write!(f, "terminal screen text could not be read: {error}")
            }
        }
    }
}

impl std::error::Error for AgentDetectionReadError {}

#[derive(Clone, Copy)]
pub struct PaneRead<'a> {
    pub(super) terminal: &'a Arc<PaneTerminal>,
}

impl PaneRead<'_> {
    pub fn scroll_metrics(&self) -> Option<ScrollMetrics> {
        self.terminal.scroll_metrics()
    }

    /// Capture the active screen and its scroll metrics from one terminal-core
    /// hold for pane-surface layout.
    pub fn alternate_screen_and_scroll_metrics(&self) -> (bool, Option<ScrollMetrics>) {
        self.terminal.alternate_screen_and_scroll_metrics()
    }

    /// Capture the cursor (placed in `area`, as [`Self::cursor`] places it)
    /// and scroll metrics from one terminal-core hold for cursor presentation.
    pub fn cursor_and_scroll_metrics(
        &self,
        area: Rect,
    ) -> (crate::pane::CursorRead, Option<ScrollMetrics>) {
        let (cursor, metrics) = self.terminal.cursor_read_and_scroll_metrics();
        (place_cursor(cursor, area), metrics)
    }

    /// The second value certifies the count only when the same history
    /// origin was retained from the first chunk through the last.
    pub fn search_text_window(
        &self,
        generation: u64,
        search: crate::pane::TerminalTextSearch<'_>,
    ) -> Result<
        (
            crate::pane::TerminalSearchWindow,
            Option<shepr_term::AbsRow>,
        ),
        crate::pane::TerminalCopyMotionError,
    > {
        self.terminal.search_text_window(generation, search)
    }

    pub fn copy_motion(
        &self,
        generation: u64,
        cursor: crate::pane::TerminalTextPoint,
        motion: crate::pane::TerminalCopyMotion,
    ) -> Result<crate::pane::TerminalTextPoint, crate::pane::TerminalCopyMotionError> {
        self.terminal.copy_motion(generation, cursor, motion)
    }

    pub fn terminal_dimensions(&self) -> Option<shepr_core::geometry::GridSize> {
        self.terminal.dimensions()
    }

    pub fn bracketed_paste_enabled(&self) -> bool {
        self.terminal.bracketed_paste_enabled()
    }

    /// Capture all pane input modes together for one routing and encoding
    /// decision.
    pub fn input_modes(&self) -> Option<shepr_vt::InputModes> {
        self.terminal.input_modes()
    }

    pub fn mouse_reporting_enabled(&self) -> bool {
        self.terminal.mouse_reporting_enabled()
    }

    pub fn pixel_mouse(&self) -> shepr_term::mouse::PanePixelMouse {
        self.terminal.pixel_mouse()
    }

    pub fn plain_page_keys_use_host_scrollback(&self) -> Option<bool> {
        self.terminal.plain_page_keys_use_host_scrollback()
    }

    pub fn alternate_screen_active(&self) -> bool {
        self.terminal.alternate_screen_active()
    }

    /// Whether output has flipped the active screen since the last
    /// `take_screen_flip`. A lock-free load, for the server's per-plan check.
    pub fn screen_flip_pending(&self) -> bool {
        self.terminal.screen_flip_pending()
    }

    /// Clip to the pane content area before translating into surface coordinates.
    /// The synchronized-output gate is decided in the same terminal-core hold
    /// as the cursor ([`CursorRead::Deferred`]).
    pub fn cursor(&self, area: Rect) -> crate::pane::CursorRead {
        place_cursor(self.terminal.cursor_read(), area)
    }

    /// Whether a synchronized update is open, read without the core lock.
    pub fn synchronized_output_active(&self) -> bool {
        self.terminal.synchronized_output_active()
    }

    /// Whether the pane's surface is held back: its core is poisoned or a
    /// synchronized update is open. Lock-free, so a caller planning a render
    /// never waits on a PTY reader; drawing still decides under the lock
    /// ([`Self::synchronized_output_state`]).
    pub fn surface_held(&self) -> bool {
        self.terminal.surface_held()
    }

    /// The synchronized-output flag and epoch together. A poisoned core reads
    /// as [`SyncState::Poisoned`], so render callers defer the frame instead of
    /// treating an invented state as a successful read.
    pub fn synchronized_output_state(&self) -> super::SyncState {
        self.terminal.synchronized_output_state()
    }

    /// The live screen with recent scrollback, independent of a desktop
    /// viewer's scroll offset. Skip unchanged and held output.
    pub fn observe_text(
        &self,
        since: Option<ContentRevision>,
    ) -> Option<(ContentRevision, String)> {
        self.terminal.observe_text(since)
    }

    pub fn terminal_title(&self) -> Option<String> {
        self.terminal.terminal_title()
    }

    /// Snapshot of screen text, OSC title and OSC progress, read together
    /// under one terminal lock. A failed read stays an error so on-demand
    /// diagnostics cannot present fabricated empty-screen evidence.
    pub fn agent_detection_inputs(
        &self,
    ) -> Result<super::AgentDetectionInputs, AgentDetectionReadError> {
        self.terminal
            .agent_detection_inputs_result()
            .map_err(AgentDetectionReadError::ScreenReadFailed)?
            .ok_or(AgentDetectionReadError::TerminalCorePoisoned)
    }

    /// A selection must fit the caller's reply budget. On early refusal
    /// the measured size is the prefix already known to exceed that budget.
    pub fn extract_selection<P>(
        &self,
        generation: u64,
        selection: &shepr_vt::selection::Selection<P>,
        max_bytes: usize,
    ) -> Result<String, shepr_protocol::command::EndpointError> {
        use crate::pane::terminal::SelectionError;
        use shepr_protocol::command::EndpointError;
        use shepr_protocol::{Limit, LimitExceeded, LimitKind};

        self.terminal
            .extract_selection(generation, selection, max_bytes)
            .map_err(|error| match error {
                SelectionError::Read(error) => EndpointError::CopyRead(error),
                SelectionError::Changed => {
                    EndpointError::Busy("the pane was resized during the copy".into())
                }
                SelectionError::TooLarge(actual) => {
                    EndpointError::LimitExceeded(LimitExceeded::new(
                        Limit::new(LimitKind::EndpointResponseBytes, max_bytes),
                        actual,
                    ))
                }
            })
    }

    /// Draws the visible screen into `area` of a wire frame; see
    /// [`PaneTerminal::render_into`]. The result says whether it drew and, if
    /// it did, the state it drew from.
    pub fn render_into(
        &self,
        frame: &mut shepr_protocol::FrameData,
        area: Rect,
    ) -> crate::pane::PaneDraw {
        self.terminal.render_into(frame, area)
    }

    pub fn collect_dirty_patch_snapshot(
        &self,
        area_width: u16,
        area_height: u16,
    ) -> Result<TerminalDirtyPatchSnapshot, crate::pane::PatchUnavailable> {
        // Patch, revision and metadata are read in one terminal-core hold.
        self.terminal
            .collect_dirty_patch_snapshot(area_width, area_height)
    }

    /// The cursor's row while everything from `column` on is blank or faint,
    /// and the row that ends the filled block it stands in, if it has one.
    /// Only final dictation needs cell attributes. Keep them out of the
    /// detection loop and bind the cursor observation to the screen read.
    pub fn blank_or_faint_cursor_row(
        &self,
        revision: super::ContentRevision,
        column: usize,
    ) -> Option<(usize, Option<usize>)> {
        let core = self.terminal.core.lock().ok()?;
        if !core.unchanged_prompt(revision) {
            return None;
        }
        let row = core.terminal.blank_or_faint_cursor_row(column)?;
        Some((row, core.terminal.cursor_fill_end()))
    }

    /// The render revision; `None` when the core is poisoned, which must
    /// never certify a stable surface ([`ContentRevision::certify`]).
    pub fn content_revision(&self) -> Option<super::ContentRevision> {
        self.terminal.content_revision()
    }
}

/// A terminal cursor placed in the pane's content `area`: offset by its
/// origin, and unavailable when it falls outside the area.
fn place_cursor(cursor: crate::pane::CursorRead, area: Rect) -> crate::pane::CursorRead {
    use crate::pane::CursorRead;

    match cursor {
        CursorRead::Shown(cursor) if cursor.x >= area.width || cursor.y >= area.height => {
            CursorRead::Unavailable
        }
        CursorRead::Shown(cursor) => CursorRead::Shown(TerminalCursorState {
            x: area.x + cursor.x,
            y: area.y + cursor.y,
            visible: cursor.visible,
            shape: cursor.shape,
        }),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::{CursorRead, PaneRuntime};

    #[test]
    fn dictation_cursor_evidence_expires_on_redraw() {
        let runtime = PaneRuntime::test_with_screen_bytes(30, 4, b"> \x1b[2mexample\x1b[0m\x1b[3G");
        let read = runtime.read();
        let revision = read.content_revision().expect("revision");
        assert_eq!(read.blank_or_faint_cursor_row(revision, 2), Some((0, None)));
        runtime.test_process_pty_bytes(b"\x1b[K");
        assert_eq!(read.blank_or_faint_cursor_row(revision, 2), None);
    }

    #[test]
    fn alternate_screen_and_scroll_metrics_are_captured_together() {
        let runtime = PaneRuntime::test_with_scrollback_bytes(
            20,
            4,
            100_000,
            b"one\r\ntwo\r\nthree\r\nfour\r\nfive\x1b[?1049h",
        );

        let (alternate_screen, metrics) = runtime.read().alternate_screen_and_scroll_metrics();

        assert!(alternate_screen);
        assert_eq!(metrics, runtime.read().scroll_metrics());
    }

    #[test]
    fn cursor_and_scroll_metrics_preserve_cursor_and_sync_update_states() {
        let runtime = PaneRuntime::test_with_scrollback_bytes(
            20,
            4,
            100_000,
            b"one\r\ntwo\r\nthree\r\nfour\r\nfive",
        );
        let area = Rect::new(0, 0, 20, 4);
        let expected_cursor = runtime.read().cursor(area);

        let (cursor, metrics) = runtime.read().cursor_and_scroll_metrics(area);

        assert_eq!(cursor, expected_cursor);
        assert!(matches!(cursor, CursorRead::Shown(_)));
        assert_eq!(metrics, runtime.read().scroll_metrics());

        runtime.test_process_pty_bytes(b"\x1b[?2026h");
        assert_eq!(
            runtime.read().cursor_and_scroll_metrics(area),
            (CursorRead::Deferred, None)
        );
    }
}
