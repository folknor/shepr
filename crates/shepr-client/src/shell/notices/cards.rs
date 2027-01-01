use crate::endpoint::{ClientEndpointId, ClientEndpointStatus};
use crate::limits::{
    MAX_MACHINE_DIAGNOSTIC_CHARS, NOTICE_CARD_READABLE_WIDTH, NOTICE_CARD_RIGHT_MARGIN,
    NOTICE_CARD_TOP_MARGIN,
};
use crate::shell::endpoints::endpoint_status_presentation;
use crate::shell::notices::ClientVisibleEndpointNotice;
use crate::shell::palette::Palette;
use crate::shell::presentation::text::{put_text, truncate_end};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Widget};
use unicode_segmentation::UnicodeSegmentation;

/// A closed reason for endpoint-unavailable text. The endpoint label and the
/// sentence are composed here so callers cannot quietly invent competing wording.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EndpointNoticeKind {
    NotReady,
    WorkspaceNoLongerAvailable,
    AgentNoLongerAvailable,
    WaitingForSelection(Option<ClientEndpointStatus>),
    StatusFailure(String),
    MoveRejected(String),
    MoveSurfaceTimedOut,
    ConnectionLost(&'static str),
    MoveInterrupted(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EndpointNotice {
    pub(crate) endpoint: ClientEndpointId,
    pub(crate) kind: EndpointNoticeKind,
}

impl EndpointNotice {
    pub(crate) fn new(endpoint: ClientEndpointId, kind: EndpointNoticeKind) -> Self {
        Self { endpoint, kind }
    }

    /// The notice's sentence. `local` is the local server's label, which names the
    /// local endpoint.
    pub(crate) fn body(&self, local: &shepr_config::MachineLabel) -> String {
        let label = self.endpoint.display_label(local);
        match &self.kind {
            EndpointNoticeKind::NotReady => format!("{label} is not ready"),
            EndpointNoticeKind::WorkspaceNoLongerAvailable => {
                "Workspace is no longer available; select a connected workspace".to_owned()
            }
            EndpointNoticeKind::AgentNoLongerAvailable => {
                "Agent is no longer available; select a connected agent".to_owned()
            }
            EndpointNoticeKind::WaitingForSelection(status) => match status {
                Some(ClientEndpointStatus::Connecting) => {
                    format!("{label} is connecting; selection will resume when it is ready")
                }
                Some(ClientEndpointStatus::Reconnecting) => {
                    format!("{label} is reconnecting; selection will resume when it is ready")
                }
                Some(ClientEndpointStatus::Attention) => format!("{label} needs attention"),
                Some(ClientEndpointStatus::Online) | None => format!(
                    "{label} is waiting for its workspace snapshot; selection will resume when it is ready"
                ),
            },
            EndpointNoticeKind::StatusFailure(reason)
            | EndpointNoticeKind::MoveRejected(reason) => {
                format!("{label}: {reason}")
            }
            EndpointNoticeKind::MoveSurfaceTimedOut => {
                format!("{label} did not produce a coherent surface in time")
            }
            EndpointNoticeKind::ConnectionLost(reason) => format!("{label} {reason}"),
            EndpointNoticeKind::MoveInterrupted(reason) => {
                format!("machine switch interrupted: {label} {reason}")
            }
        }
    }
}

/// Each row includes its line ending so the lengths give byte offsets
/// for paging. Drawing a page only walks the graphemes that fit on it. A row
/// breaks before the word that does not fit, or inside one wider than the
/// card. The spaces at a break stay on the row they end, where drawing clips
/// them, so wrapping the rows above an offset again gives the same rows.
pub(super) fn body_rows(mut body: &str, card_width: u16) -> impl Iterator<Item = &str> {
    let width = usize::from(card_width.saturating_sub(4)).max(1);
    std::iter::from_fn(move || {
        if body.is_empty() {
            return None;
        }
        let mut used = 0;
        let mut end = body.len();
        // An indent alone is no row of its own.
        let mut in_text = false;
        let mut next_word = None;
        for (index, grapheme) in body.grapheme_indices(true) {
            if grapheme.ends_with('\n') {
                end = index + grapheme.len();
                break;
            }
            used += shepr_term::width::text_width(grapheme);
            if grapheme.chars().all(char::is_whitespace) {
                if in_text {
                    next_word = Some(index + grapheme.len());
                }
                continue;
            }
            if used > width && index > 0 {
                end = next_word.unwrap_or(index);
                break;
            }
            in_text = true;
        }
        let (row, rest) = body.split_at(end);
        body = rest;
        Some(row)
    })
}

/// Where a notice card anchored to the top-right corner of `area` goes: below `top_offset`
/// rows and `NOTICE_CARD_TOP_MARGIN` more, `NOTICE_CARD_RIGHT_MARGIN` columns in from the
/// right edge, and never wider than `area` less that margin, so a long line wraps inside it.
/// On an area too narrow for the margin it gives way, leaving the card at least a column.
/// Empty when `area` is.
fn notification_card_rect(
    area: Rect,
    title: &str,
    body: &str,
    top_offset: u16,
    body_row_limit: Option<usize>,
) -> Rect {
    if area.is_empty() {
        return Rect::default();
    }
    let right_margin = NOTICE_CARD_RIGHT_MARGIN.min(area.width.saturating_sub(1));
    let max_width = area.width.saturating_sub(right_margin);
    // Explicit machine diagnostic cards can grow for their full body. Automatic notices show a
    // preview capped below, while the machine badge can reopen the complete diagnostic. A click
    // anywhere on the card dismisses it.
    // Bound sizing work even when a long diagnostic is open on every repaint.
    let width = if body.chars().nth(MAX_MACHINE_DIAGNOSTIC_CHARS).is_some() {
        max_width
    } else {
        let content_width = body
            .lines()
            .map(shepr_term::width::text_width)
            .chain([shepr_term::width::text_width(title)])
            .max()
            .unwrap_or(0)
            .saturating_add(6);
        u16::try_from(content_width)
            .unwrap_or(u16::MAX)
            .max(NOTICE_CARD_READABLE_WIDTH)
            .min(max_width)
    };
    let desired_height = if body.is_empty() {
        3
    } else {
        let limit = body_row_limit.unwrap_or(usize::from(area.height));
        let body_rows = body_rows(body, width).take(limit).count();
        u16::try_from(body_rows.saturating_add(3)).unwrap_or(u16::MAX)
    };
    let top = top_offset.saturating_add(NOTICE_CARD_TOP_MARGIN);
    let available_height = area.height.saturating_sub(top.min(area.height));
    let height = desired_height.min(available_height.max(1));
    let x = area
        .right()
        .saturating_sub(right_margin)
        .saturating_sub(width);
    let max_y = area.bottom().saturating_sub(height).max(area.y);
    let y = area.y.saturating_add(top).clamp(area.y, max_y);
    Rect::new(x, y, width, height)
}

/// Where the lifecycle banner goes: the first row of `area`, right-aligned. Empty when
/// nothing is drawn.
pub(in crate::shell) fn lifecycle_banner_rect(
    area: Rect,
    label: &str,
    status: ClientEndpointStatus,
    palette: &Palette,
) -> Rect {
    if area.is_empty() || status == ClientEndpointStatus::Online {
        return Rect::default();
    }
    let (symbol, state, _) = endpoint_status_presentation(status, palette);
    let text = format!("{symbol} {label} · {state}");
    let width = u16::try_from(shepr_term::width::text_width(&text) + 2)
        .unwrap_or(u16::MAX)
        .min(area.width);
    Rect::new(area.right().saturating_sub(width), area.y, width, 1)
}

/// Draws the lifecycle banner into `rect`, which `lifecycle_banner_rect` placed.
pub(in crate::shell) fn draw_lifecycle_banner(
    buffer: &mut Buffer,
    rect: Rect,
    label: &str,
    status: ClientEndpointStatus,
    palette: &Palette,
) {
    if rect.is_empty() {
        return;
    }
    let (symbol, state, color) = endpoint_status_presentation(status, palette);
    let text = format!("{symbol} {label} · {state}");
    Clear.render(rect, buffer);
    buffer.set_style(rect, Style::default().bg(palette.surface0));
    crate::shell::presentation::text::put_text(
        buffer,
        rect.x.saturating_add(1),
        rect.y,
        rect.width.saturating_sub(2),
        &text,
        Style::default().fg(color).bg(palette.surface0),
    );
}

/// Where the notice card goes in `area`, the pane area, below `top_offset` rows (the banner
/// or placeholder line on its first row) and the card's own margin.
pub(in crate::shell) fn notice_card_rect(
    area: Rect,
    notice: &ClientVisibleEndpointNotice,
    top_offset: u16,
) -> Rect {
    notification_card_rect(
        area,
        &notice.title,
        &notice.body,
        top_offset,
        notice.key.automatic_body_row_limit(),
    )
}

/// Draws the notice card into `rect`, which `notice_card_rect` placed.
pub(in crate::shell) fn draw_notice_card(
    buffer: &mut Buffer,
    rect: Rect,
    notice: &ClientVisibleEndpointNotice,
    palette: &Palette,
) {
    if rect.is_empty() {
        return;
    }
    Clear.render(rect, buffer);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(palette.overlay0))
        .style(Style::default().bg(palette.panel_bg));
    let inner = block.inner(rect);
    block.render(rect, buffer);
    if inner.is_empty() {
        return;
    }
    let color = if notice.key.warning() {
        palette.yellow
    } else {
        palette.red
    };
    let width = inner.width.saturating_sub(2);
    let title = truncate_end(&notice.title, usize::from(width));
    Paragraph::new(Line::from(vec![
        Span::styled("\u{25cf}", Style::default().fg(color)),
        Span::raw(" "),
        Span::styled(
            title,
            Style::default()
                .fg(palette.text)
                .add_modifier(Modifier::BOLD),
        ),
    ]))
    .render(Rect::new(inner.x, inner.y, inner.width, 1), buffer);

    let mut lines = body_rows(&notice.body[notice.scroll..], rect.width);
    for y in inner.y + 1..inner.bottom() {
        let Some(line) = lines.next() else { break };
        put_text(
            buffer,
            inner.x + 2,
            y,
            width,
            line.trim_end_matches(['\r', '\n']),
            Style::default().fg(palette.overlay0),
        );
    }
    let marker = match (notice.scroll > 0, lines.next().is_some()) {
        (false, false) => return,
        (true, false) => "^ back",
        (true, true) if inner.width >= 8 => "^ v more",
        (_, true) => "v more",
    };
    put_text(
        buffer,
        inner.x,
        rect.bottom() - 1,
        inner.width,
        marker,
        Style::default().fg(palette.text).bg(palette.panel_bg),
    );
}

#[cfg(test)]
mod tests {
    use super::{body_rows, notification_card_rect};
    use crate::limits::{
        MAX_AUTOMATIC_NOTICE_BODY_ROWS, NOTICE_CARD_RIGHT_MARGIN, NOTICE_CARD_TOP_MARGIN,
    };
    use ratatui::layout::Rect;

    #[test]
    fn a_card_keeps_its_margin_from_the_top_right_corner() {
        let area = Rect::new(30, 0, 80, 24);
        for offset in [0, 1] {
            let card = notification_card_rect(area, "title", "body", offset, None);
            assert_eq!(card.right(), area.right() - NOTICE_CARD_RIGHT_MARGIN);
            assert_eq!(card.y, area.y + offset + NOTICE_CARD_TOP_MARGIN);
        }
    }

    #[test]
    fn rows_break_between_words_and_wrap_the_same_again() {
        let body = "one two  three\nabcdefghij k\n";
        let rows = body_rows(body, 11).collect::<Vec<_>>();
        assert_eq!(rows, ["one two  ", "three\n", "abcdefg", "hij k\n"]);
        for count in 1..rows.len() {
            let above = rows[..count].concat();
            assert_eq!(body_rows(&above, 11).collect::<Vec<_>>(), rows[..count]);
        }
    }

    #[test]
    fn a_long_line_wraps_within_the_area_less_the_margin() {
        let area = Rect::new(30, 0, 50, 24);
        let body = "x".repeat(400);
        let card = notification_card_rect(
            area,
            "title",
            &body,
            1,
            Some(MAX_AUTOMATIC_NOTICE_BODY_ROWS),
        );
        assert_eq!(card.x, area.x);
        assert_eq!(card.width, area.width - NOTICE_CARD_RIGHT_MARGIN);
        assert_eq!(usize::from(card.height), MAX_AUTOMATIC_NOTICE_BODY_ROWS + 3);
    }

    #[test]
    fn the_right_margin_gives_way_on_a_narrow_area() {
        let card = notification_card_rect(Rect::new(0, 0, 1, 10), "title", "body", 0, None);
        assert_eq!((card.x, card.width), (0, 1));
        let card = notification_card_rect(Rect::new(0, 0, 2, 10), "title", "body", 0, None);
        assert_eq!((card.x, card.width), (0, 1));
    }
}
