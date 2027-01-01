//! Client copy mode state: one `CopySession` per entered pane, owning its outstanding
//! request and the input queued behind it. Ending a session discards everything queued
//! against it.

pub(in crate::shell) mod keys;
mod pipeline;

use crate::shell::input::scroll_lanes::ScrollLanes;
use crate::shell::input::selection::MouseSelection;
use crate::shell::ledger::{Ledger, Ticket};
use crate::shell::mode::ModeState;
use crate::shell::state::{ClientShellMode, PrivateText};
pub(in crate::shell) use pipeline::CopyInput;
use pipeline::CopyPipeline;
use shepr_protocol::{ClientShellSnapshot, PaneSurfaceFrame};
use shepr_termio::text_editor::TextEditor;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::shell) struct CopyRows(Ticket);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell) enum ClientCopySelection {
    Character {
        anchor: shepr_term::Point<shepr_term::AbsRow>,
    },
    Linewise {
        anchor_row: shepr_term::AbsRow,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct ClientCopySearchPrompt {
    pub(in crate::shell) direction: shepr_protocol::command::PaneCopySearchDirection,
    pub(in crate::shell) query: TextEditor,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ClientCopyOperation {
    Motion(shepr_protocol::command::PaneCopyMotion),
    Search {
        query: PrivateText,
        direction: shepr_protocol::command::PaneCopySearchDirection,
        repeat: bool,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::shell) struct ClientCopySearchResult {
    pub(in crate::shell) matches: Vec<shepr_protocol::command::PaneTextRange>,
    /// Unknown after eviction: the returned window cannot count evicted matches
    /// outside it. The next search or repeat replaces the count from the server.
    pub(in crate::shell) total: Option<usize>,
    history_origin: Option<shepr_term::AbsRow>,
    /// The window index follows pruning; the global index belongs to the snapshot
    /// and is displayed only while `total` is known.
    pub(in crate::shell) current: Option<shepr_protocol::command::PaneCopySearchPosition>,
}

/// One live search lifecycle: prompt, query and result projection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::shell) struct ClientCopySearch {
    pub(in crate::shell) prompt: Option<ClientCopySearchPrompt>,
    pub(in crate::shell) query: PrivateText,
    direction: Option<shepr_protocol::command::PaneCopySearchDirection>,
    pub(in crate::shell) results: ClientCopySearchResult,
}

/// Stored copy cursor state; it can survive while the Copy input mode is parked.
/// Copy-mode coordinates are absolute rows. Output leaves retained points in
/// place within that screen. Surface installation clamps evicted cursor and selection rows and
/// prunes evicted search matches. The viewport is addressed by scroll offsets,
/// so these convert.
pub(in crate::shell) struct CopySession {
    pub(in crate::shell) pane_id: shepr_protocol::PublicPaneId,
    pub(in crate::shell) scroll: shepr_term::ScrollMetrics,
    pub(in crate::shell) geometry: (u16, u16),
    alternate_screen_active: bool,
    pub(in crate::shell) cursor: shepr_protocol::command::PaneTextPoint,
    /// The viewport row visible on entry, preserved across output while copy mode runs.
    /// `None` when copy mode was entered at the live bottom, which leaving it restores
    /// (following output) rather than the row that was then at the top.
    entry_viewport_top: Option<shepr_term::AbsRow>,
    /// The anchor and selection shape drive the projected VT range in `MouseSelection`.
    /// They are not a duplicate range: the projection changes as the copy cursor moves.
    pub(in crate::shell) selection: Option<ClientCopySelection>,
    pub(in crate::shell) search: Option<ClientCopySearch>,
    /// Entry, resize and screen switches give the session fresh coordinates.
    /// Stale replies still finish their flight so queued input can replay.
    rows: CopyRows,
    pipeline: CopyPipeline,
}

/// What a session starts from: the pane's geometry and cursor when copy mode is entered.
#[derive(Clone, Copy)]
struct CopyEntry {
    pane_id: shepr_protocol::PublicPaneId,
    scroll: shepr_term::ScrollMetrics,
    geometry: (u16, u16),
    alternate_screen_active: bool,
    cursor: shepr_protocol::command::PaneTextPoint,
    /// The session-entry ticket for `CopySession::rows`.
    rows: CopyRows,
}

impl CopySession {
    /// The only constructor; copy mode restores the row visible at entry, or the live
    /// bottom when it was entered there.
    fn start(entry: CopyEntry) -> Self {
        Self {
            pane_id: entry.pane_id,
            entry_viewport_top: (entry.scroll.offset_from_bottom != 0)
                .then(|| entry.scroll.viewport_top_row()),
            scroll: entry.scroll,
            geometry: entry.geometry,
            alternate_screen_active: entry.alternate_screen_active,
            cursor: entry.cursor,
            selection: None,
            search: None,
            rows: entry.rows,
            pipeline: CopyPipeline::default(),
        }
    }

    pub(in crate::shell) fn pipeline(&self) -> &CopyPipeline {
        &self.pipeline
    }

    pub(in crate::shell) fn pipeline_mut(&mut self) -> &mut CopyPipeline {
        &mut self.pipeline
    }

    /// The VT selection this session's anchor and cursor project, if it selects.
    fn projected_selection(
        &self,
    ) -> Option<shepr_term::selection::Selection<shepr_protocol::PublicPaneId>> {
        Some(match self.selection? {
            ClientCopySelection::Character { anchor } => shepr_term::selection::Selection::range(
                self.pane_id,
                anchor,
                shepr_term::Point::new(self.cursor.row, self.cursor.col),
            ),
            ClientCopySelection::Linewise { anchor_row } => {
                shepr_term::selection::Selection::line_range(
                    self.pane_id,
                    anchor_row,
                    self.cursor.row,
                )
            }
        })
    }

    /// Whether this stored copy session's pane currently owns focus.
    /// The caller still decides whether a focused session is active input mode.
    pub(in crate::shell) fn pane_is_focused(
        &self,
        focused_pane_id: Option<&shepr_protocol::PublicPaneId>,
    ) -> bool {
        focused_pane_id == Some(&self.pane_id)
    }

    /// The row at the top of the pane's viewport.
    pub(in crate::shell) fn viewport_top(&self) -> shepr_term::AbsRow {
        self.scroll.viewport_top_row()
    }

    /// The newest row the pane retains.
    fn last_row(&self) -> shepr_term::AbsRow {
        let rows = self
            .scroll
            .max_offset_from_bottom
            .saturating_add(usize::from(self.geometry.1.max(1)))
            .saturating_sub(1);
        self.scroll.history_origin.saturating_add(rows)
    }

    /// `row` clamped to the rows the pane retains.
    fn retained_row(&self, row: shepr_term::AbsRow) -> shepr_term::AbsRow {
        row.clamp(self.scroll.history_origin, self.last_row())
    }

    /// The scroll offset that puts `top` at the top of the viewport.
    fn offset_for_top(&self, top: shepr_term::AbsRow) -> usize {
        self.scroll.with_top(top).offset_from_bottom
    }

    /// Clamps the cursor into the top-left `visible` (columns, rows) of the viewport, the
    /// part of the pane that is drawn. Equal to `geometry` unless a surface laid out for a
    /// larger area is clipped to the client area until the resized one arrives; `geometry`
    /// stays the pane's full size either way, which coherence with the surfaces relies on.
    fn keep_cursor_within(&mut self, visible: (u16, u16)) {
        let top = self.viewport_top();
        let bottom = top.saturating_add(usize::from(visible.1.max(1) - 1));
        self.cursor.row = self.cursor.row.clamp(top, bottom);
        self.cursor.col = self.cursor.col.min(visible.0.saturating_sub(1));
    }
}

/// Makes the mouse selection show the session's own anchor and cursor projection, when
/// the session selects.
pub(super) fn project_selection(session: &CopySession, selection: &mut MouseSelection) {
    if let Some(projected) = session.projected_selection() {
        selection.screen_generation = session.scroll.screen_generation;
        selection.selection = Some(projected);
    }
}

/// Snapshot reconciliation: a removed pane ends the session (and its selection); a focused
/// one re-activates Copy from Terminal and re-projects an absent selection; an unfocused
/// one parks (clears its selection, Copy becomes Terminal). A session can also be parked
/// explicitly while its pane remains focused, so this is not derived from focus alone.
pub(in crate::shell) fn reconcile_snapshot(
    copy: &mut Option<CopySession>,
    mode: &mut ModeState,
    selection: &mut MouseSelection,
    snapshot: &ClientShellSnapshot,
) {
    let Some(session) = copy.as_ref() else {
        return;
    };
    let copy_pane_id = session.pane_id;
    let pane_exists = snapshot
        .panes
        .iter()
        .any(|pane| pane.pane_id == copy_pane_id);
    let pane_focused = session.pane_is_focused(snapshot.focused_pane_id.as_ref());
    if pane_exists && pane_focused {
        if mode.is(ClientShellMode::Terminal) {
            mode.set(ClientShellMode::Copy);
        }
        if selection.selection.is_none() {
            project_selection(session, selection);
        }
        return;
    }
    if !pane_exists {
        // Queued copy-mode keys belonged to this removed pane. Replaying them as input
        // into another pane would be dangerous; ending the session discards its queue.
        *copy = None;
    }
    if selection
        .selection
        .as_ref()
        .is_some_and(|selected| selected.belongs_to(&copy_pane_id))
    {
        selection.clear();
    }
    if mode.is(ClientShellMode::Copy) {
        mode.set(ClientShellMode::Terminal);
    }
}

/// A presented surface or slow-path patch: refreshes geometry, clamps rows, prunes
/// evicted matches, then re-projects or clears the selection. A resize or screen switch
/// re-issues the session's `rows` ticket from `ledger`, which this only mints tickets from.
pub(in crate::shell) fn surface_presented(
    copy: &mut Option<CopySession>,
    selection: &mut MouseSelection,
    lanes: &ScrollLanes,
    ledger: &mut Ledger,
    surface: &PaneSurfaceFrame,
) {
    let Some(session) = copy.as_mut() else {
        return;
    };
    let Some(pane) = surface
        .panes
        .iter()
        .find(|pane| pane.pane_id == session.pane_id)
    else {
        return;
    };
    let mut invalidated = false;
    let mut clamped = false;
    let geometry = (pane.content_rect.width, pane.content_rect.height);
    let replaced = pane
        .scroll
        .is_none_or(|s| s.screen_generation != session.scroll.screen_generation);
    let coordinates_changed = replaced
        || session.geometry != geometry
        || session.alternate_screen_active != pane.alternate_screen_active;
    // Copy-mode points are absolute rows, so output alone moves nothing; a resize or a
    // screen switch reflows or replaces the rows they name.
    if coordinates_changed {
        session.geometry = geometry;
        session.alternate_screen_active = pane.alternate_screen_active;
        session.selection = None;
        invalidated = true;
        if let Some(search) = session.search.as_mut() {
            search.results = ClientCopySearchResult::default();
        }
        session.rows = CopyRows(ledger.ticket());
    }
    if let Some(scroll) = pane.scroll {
        let top = session.viewport_top();
        if replaced {
            // Preserve the cursor's viewport position. No absolute point
            // from the previous screen can name a row on this one.
            let y = session.cursor.row.offset_from(top).unwrap_or(0);
            let y = u16::try_from(y)
                .unwrap_or(u16::MAX)
                .min(geometry.1.saturating_sub(1));
            session.cursor.row = scroll.absolute_row_at_viewport(shepr_term::ViewportRow(y));
            session.cursor.col = session.cursor.col.min(geometry.0.saturating_sub(1));
            session.entry_viewport_top =
                (scroll.offset_from_bottom != 0).then(|| scroll.viewport_top_row());
        }
        let offset = if replaced || lanes.target(&pane.pane_id).is_none() {
            scroll.offset_from_bottom
        } else if lanes.target(&pane.pane_id) == Some(0) {
            0
        } else {
            // Preserve the optimistic absolute viewport while the requested scroll
            // is outstanding; retaining its bottom offset would drift on new output.
            scroll.with_top(top).offset_from_bottom
        };
        session.scroll = scroll.with_offset(offset);
        let retained_cursor_row = session.retained_row(session.cursor.row);
        clamped |= retained_cursor_row != session.cursor.row;
        session.cursor.row = retained_cursor_row;
        if let Some(mut selected) = session.selection {
            match &mut selected {
                ClientCopySelection::Character { anchor } => {
                    let retained_row = session.retained_row(anchor.row);
                    clamped |= retained_row != anchor.row;
                    anchor.row = retained_row;
                }
                ClientCopySelection::Linewise { anchor_row } => {
                    let retained_row = session.retained_row(*anchor_row);
                    clamped |= retained_row != *anchor_row;
                    *anchor_row = retained_row;
                }
            }
            session.selection = Some(selected);
        }
        prune_evicted_search_matches(session);
    }
    if clamped {
        project_selection(session, selection);
    }
    if invalidated
        && selection
            .selection
            .as_ref()
            .is_some_and(|selected| selected.belongs_to(&session.pane_id))
    {
        selection.clear();
    }
}

/// Drops unretained highlights and repairs the current window index. Global
/// counts belong to the server's full search snapshot; eviction can remove
/// matches before this window, so no local subtraction can keep those counts
/// exact. Show them as unknown until the next search refreshes the snapshot.
fn prune_evicted_search_matches(session: &mut CopySession) {
    let Some(search) = session.search.as_mut() else {
        return;
    };
    let origin = session.scroll.history_origin;
    if search
        .results
        .history_origin
        .is_none_or(|searched_origin| origin > searched_origin)
    {
        search.results.total = None;
    }
    let current = search.results.current.and_then(|position| {
        search
            .results
            .matches
            .get(position.window_index)
            .copied()
            .map(|found| (found, position.global_index))
    });
    search
        .results
        .matches
        .retain(|found| found.start.row >= origin);
    search.results.current = current.and_then(|(current, global_index)| {
        search
            .results
            .matches
            .iter()
            .position(|found| *found == current)
            .map(
                |window_index| shepr_protocol::command::PaneCopySearchPosition {
                    window_index,
                    global_index,
                },
            )
    });
}

#[cfg(test)]
impl CopySession {
    fn with_selection(mut self, selection: ClientCopySelection) -> Self {
        self.selection = Some(selection);
        self
    }

    fn with_cursor(mut self, cursor: shepr_protocol::command::PaneTextPoint) -> Self {
        self.cursor = cursor;
        self
    }
}

/// Assertions about the live session's queue; without a session nothing is queued.
#[cfg(test)]
impl crate::shell::state::ClientShellState {
    pub(in crate::shell) fn copy_in_flight(&self) -> bool {
        self.copy
            .as_ref()
            .is_some_and(|session| session.pipeline().in_flight())
    }

    fn copy_keys_len(&self) -> usize {
        self.copy
            .as_ref()
            .map_or(0, |session| session.pipeline().keys_len())
    }

    pub(in crate::shell) fn copy_keys_empty(&self) -> bool {
        self.copy_keys_len() == 0
    }
}

#[cfg(test)]
mod tests;
