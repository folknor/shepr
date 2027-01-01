use super::*;
use crate::limits::{MASTER_DRAFT_ROWS, MASTER_MIN_COLS, MASTER_MIN_ROWS};
use crate::shell::{
    palette::Palette,
    presentation::text::{display_width, put_right_text, put_spans, put_text},
    sidebar::layout::SidebarView,
};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};
use shepr_protocol::{CursorShapeParam, CursorState, FrameData};
use shepr_surface::compose::Canvas;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

#[derive(PartialEq)]
pub(super) struct Stamp {
    target: WindowTarget,
    pub(super) conversation: Conversation,
    pub(super) expired: bool,
    pub(super) held: bool,
}

#[derive(Default)]
pub(in crate::shell) struct Painted {
    width: u16,
    pub(super) stamp: Option<Stamp>,
    // How many rows of the current proposal have yet to reach the host.
    // Count from the bottom so expanding older reports cannot skip a row.
    proposal_left: Option<usize>,
    pub(super) max: usize,
    pub(super) height: usize,
    offset: usize,
    rows: Option<Arc<transcript::Rows>>,
}

impl Painted {
    pub(super) fn can_decide(&self) -> bool {
        self.proposal_left == Some(0) && self.offset == 0
    }
}

impl ClientShellState {
    /// Draws the chat beside the sidebar, or over the whole screen when too little would be
    /// left. It needs no pane surface, so it opens while the selected machine has none.
    pub(in crate::shell) fn draw_master(
        &self,
        cols: u16,
        rows: u16,
    ) -> Option<(FrameData, Painted, SidebarView)> {
        let chat = self.chat.as_ref()?;
        let screen = Rect::new(0, 0, cols, rows);
        let layout = self.layout(cols, rows);
        let beside = layout.sidebar.width > 0
            && layout.pane_surface.width >= MASTER_MIN_COLS
            && rows >= MASTER_MIN_ROWS;
        let area = if beside { layout.pane_surface } else { screen };

        // The chat counts reviewed rows and wraps its draft in its own coordinates.
        let mut local = Buffer::empty(Rect::new(0, 0, area.width, area.height));
        let (painted, cursor) = chat.draw(&mut local, &self.palette, self.master_status());
        let mut buffer = Buffer::empty(screen);
        let (sidebar, link) = if beside {
            self.draw_sidebar_beside_master(&mut buffer, layout.sidebar)
        } else {
            (SidebarView::Hidden, None)
        };
        for y in 0..area.height {
            for x in 0..area.width {
                if let (Some(from), Some(to)) = (
                    local.cell((x, y)),
                    buffer.cell_mut((area.x + x, area.y + y)),
                ) {
                    *to = from.clone();
                }
            }
        }
        let mut canvas = Canvas::from_buffer(&buffer).ok()?;
        if let Some((rect, url)) = link {
            canvas.link(rect, url);
        }
        canvas.set_cursor(cursor.map(|cursor| CursorState {
            x: cursor.x + area.x,
            y: cursor.y + area.y,
            ..cursor
        }));
        Some((canvas.into_frame(), painted, sidebar))
    }

    pub(in crate::shell) fn commit_master(&mut self, mut painted: Painted) {
        if let Some(chat) = self.chat.as_mut().filter(|chat| chat.open) {
            chat.log.cache = painted.rows.take();
            // A draw of the outgoing page must not consume the request
            // to start at the top of the following page.
            if !chat
                .pending
                .as_ref()
                .is_some_and(|p| matches!(p.request, Request::Recent(_)))
            {
                chat.offset = painted.offset;
            }
            chat.painted = painted;
        }
    }
}

impl Chat {
    pub(super) fn move_draft(&mut self, up: bool) {
        if self.painted.width == 0 {
            return;
        }
        let draft = Draft::wrap(&self.draft, self.painted.width);
        let row = if up {
            draft.row.saturating_sub(1)
        } else {
            draft.row + 1
        };
        if row == draft.row {
            return;
        }
        let Some(&(start, line)) = draft.lines.get(row) else {
            return;
        };
        let mut offset = start;
        let mut col = 0;
        for cluster in line.graphemes(true) {
            col += draft_width(cluster);
            if col > draft.col {
                break;
            }
            offset += cluster.len();
        }
        self.draft.set_caret(offset);
    }

    pub(super) fn current(&self) -> Option<Stamp> {
        if !self.ready || !self.newer.is_empty() {
            return None;
        }
        Some(Stamp {
            target: self.target.clone()?,
            conversation: self.summary.clone()?,
            expired: self.runtime.expired,
            held: self.runtime.held.is_some(),
        })
    }

    fn status(&self, p: &Palette, route: MasterStatus) -> (&'static str, ratatui::style::Color) {
        if route == MasterStatus::Unconfigured {
            return ("Unconfigured", p.red);
        }
        if route == MasterStatus::Offline {
            return ("Offline", p.red);
        }
        if self.writing() {
            return ("Sending...", p.yellow);
        }
        if !self.newer.is_empty() {
            return ("History", p.subtext0);
        }
        let Some(s) = self.summary.as_ref().filter(|_| self.ready) else {
            return ("Updating...", p.subtext0);
        };
        match s.state {
            State::Blocked => ("Approval", p.yellow),
            State::Working => ("Working", p.yellow),
            State::Idle if self.runtime.held.is_some() => ("Order held", p.yellow),
            State::Idle if self.runtime.expired => ("Session expired", p.yellow),
            State::Idle => ("Idle", p.green),
        }
    }

    fn hints(&self, view: &Painted) -> &'static str {
        if self.unknown && view.stamp.is_some() {
            return "F8  Checked history";
        }
        if !self.newer.is_empty() {
            return "Ctrl+End  Latest    PgUp/PgDn  Scroll    F7  Copy reply";
        }
        let Some(stamp) = &view.stamp else {
            return "Esc  Back to panes";
        };
        match stamp.conversation.state {
            State::Blocked if view.can_decide() && view.width < 21 => "F2 Approve  F3 Deny",
            State::Blocked if view.can_decide() => "F2  Approve    F3  Deny    PgUp/PgDn  Review",
            State::Blocked if view.offset > 0 => "PgDn  Review task    Ctrl+End  Start proposal",
            State::Blocked => "Ctrl+End  Review",
            _ if view.offset > 0 => "Ctrl+End  Latest    PgUp/PgDn  Scroll    F7  Copy reply",
            State::Working => "Ctrl+C  Interrupt    PgUp/PgDn  Scroll    F7  Copy reply",
            State::Idle if stamp.expired && view.width < 29 => "F4 Continue  F5 New",
            State::Idle if stamp.expired => "F4  Continue    F5  New session    PgUp/PgDn  Scroll",
            State::Idle => {
                "Enter  Send    Alt+Enter  Newline    F5  New session    F7  Copy    PgUp  History"
            }
        }
    }

    fn draw(
        &self,
        b: &mut Buffer,
        p: &Palette,
        route: MasterStatus,
    ) -> (Painted, Option<CursorState>) {
        let area = b.area;
        let (cols, rows) = (area.width, area.height);
        let base = Style::default().bg(p.panel_bg).fg(p.text);
        let muted = base.fg(p.subtext0);
        let strong = base.add_modifier(Modifier::BOLD);
        b.set_style(area, base);
        if cols < MASTER_MIN_COLS || rows < MASTER_MIN_ROWS {
            put_text(b, 0, 0, cols, "Esc: panes. Enlarge for Master.", muted);
            return (Painted::default(), None);
        }

        let width = cols - 4;
        let (status, color) = self.status(p, route);
        let mut heading = format!("Master  {HOST}  {status}");
        if display_width(&heading) > width {
            heading = format!(
                "Master  {}",
                status.strip_prefix("Session ").unwrap_or(status)
            );
        }
        b.set_style(Rect::new(0, 0, cols, 1), base.bg(p.surface0));
        put_text(b, 2, 0, width, &heading, strong.fg(color).bg(p.surface0));
        let help = if self.log.details {
            "F6  Hide details    Esc  Panes"
        } else {
            "Esc  Panes"
        };
        if width >= display_width(&heading) + display_width(help) + 2 {
            put_right_text(b, Rect::new(2, 0, width, 1), 0, help, muted.bg(p.surface0));
        }

        let advice;
        let warning = if self.unknown {
            "Delivery unknown. Do not resend. Check the transcript."
        } else if matches!(route, MasterStatus::Unconfigured | MasterStatus::Offline) {
            advice = match route {
                MasterStatus::Unconfigured => {
                    format!("Configure {HOST} in client.toml for Master.")
                }
                _ => format!("Master offline. Check {HOST} in the machine list."),
            };
            advice.as_str()
        } else if self.unreachable {
            "No reply from Master. Reconnecting..."
        } else {
            self.warning.as_str()
        };
        let draft = Draft::wrap(&self.draft, width);
        let input_height = u16::try_from(draft.lines.len())
            .unwrap_or(u16::MAX)
            .min(MASTER_DRAFT_ROWS)
            .min(rows - 5);
        let input_top = rows - 1 - input_height;
        let bottom = input_top - u16::from(!warning.is_empty());
        let height = usize::from(bottom - 2);
        let log = self.log.layout(width, p);
        let max = log.lines.len().saturating_sub(height);
        let mut offset = self.offset.min(max);
        let stamp = self.current();
        let proposal_left = log.proposal.filter(|_| stamp.is_some()).map(|start| {
            let count = log.lines.len() - start;
            let reviewed = (self.painted.width == width && self.painted.stamp == stamp)
                .then_some(self.painted.proposal_left)
                .flatten();
            if reviewed.is_none() {
                offset = count.saturating_sub(height);
            }
            // Require a continuous review from the target to the end of
            // the task. A burst of Page Down keys can skip a whole frame.
            let left = reviewed.unwrap_or(count);
            if offset + height >= left {
                left.min(offset)
            } else {
                left
            }
        });
        let top = max - offset;
        for (y, spans) in (2..bottom).zip(log.lines.iter().skip(top)) {
            put_spans(b, Rect::new(2, y, width, 1), spans, base);
        }
        if log.lines.is_empty() && self.ready {
            put_text(b, 2, 2, width, "What needs doing?", strong.fg(p.accent));
        }
        if self.log.start > 0 || offset > 0 || !self.newer.is_empty() {
            let label = format!(
                "Events {}-{}    PgUp/PgDn  Scroll    Ctrl+End  Latest",
                self.log.start + 1,
                self.log.end
            );
            put_text(b, 2, 1, width, &label, muted);
        }
        if !warning.is_empty() {
            put_text(b, 2, bottom, width, warning, strong.fg(p.yellow));
        }

        let editor = base.bg(p.surface0);
        b.set_style(Rect::new(0, input_top, cols, input_height), editor);
        let first = draft.row.saturating_sub(usize::from(input_height) - 1);
        for (y, (_, line)) in (input_top..rows - 1).zip(draft.lines.iter().skip(first)) {
            put_text(b, 2, y, width, &line.replace('\t', TAB), editor);
        }
        if self.draft.is_empty() {
            put_text(
                b,
                2,
                input_top,
                width,
                "Message Master",
                muted.bg(p.surface0),
            );
        }
        let cursor = CursorState {
            x: 2 + draft.col,
            y: input_top + u16::try_from(draft.row - first).unwrap_or_default(),
            visible: true,
            shape: CursorShapeParam::Default,
        };
        let painted = Painted {
            width,
            stamp,
            height,
            max,
            offset,
            proposal_left,
            rows: Some(log),
        };
        let mut x = 2;
        for hint in self.hints(&painted).split("    ") {
            let size = display_width(hint);
            if x + size > cols - 2 {
                break;
            }
            put_text(b, x, rows - 1, size, hint, muted);
            x += size + 2;
        }
        (painted, Some(cursor))
    }
}

/// How the chat draws one tab. A cell cannot hold a tab itself.
pub(super) const TAB: &str = "    ";

/// The columns one cluster of the draft takes as drawn.
fn draft_width(cluster: &str) -> u16 {
    display_width(if cluster == "\t" { TAB } else { cluster })
}

struct Draft<'a> {
    lines: Vec<(usize, &'a str)>,
    row: usize,
    col: u16,
}

impl<'a> Draft<'a> {
    fn wrap(editor: &'a TextEditor, width: u16) -> Self {
        let mut lines = Vec::new();
        let mut column = 0;
        let mut start = 0;
        let mut caret = None;
        for (i, cluster) in editor.grapheme_indices(true) {
            let size = draft_width(cluster);
            if column + size > width {
                lines.push((start, &editor[start..i]));
                start = i;
                column = 0;
            }
            if i == editor.caret() {
                caret = Some((lines.len(), column));
            }
            if cluster == "\n" {
                lines.push((start, &editor[start..i]));
                start = i + 1;
                column = 0;
            } else {
                column += size;
            }
        }
        lines.push((start, &editor[start..]));
        if column == width && editor.caret() == editor.len() {
            lines.push((editor.len(), ""));
            column = 0;
        }
        let (row, col) = caret.unwrap_or((lines.len() - 1, column));
        Self { lines, row, col }
    }
}
