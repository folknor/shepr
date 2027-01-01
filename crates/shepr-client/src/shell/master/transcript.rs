//! Wrap one bounded page in terminal cells. Cache the wrapped rows after
//! the host accepts the frame, so draft edits and scrolling reuse them.
use super::*;
use crate::shell::{palette::Palette, presentation::text::rendered_text_width};
use ratatui::{
    style::{Modifier, Style},
    text::Span,
};
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Default)]
pub(super) struct Transcript {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) events: Vec<Event>,
    stream: String,
    pub(super) details: bool,
    pub(super) cache: Option<Arc<Rows>>,
}

impl Transcript {
    pub(super) fn from_page(end: usize, page: Page) -> Self {
        Self {
            start: end - page.events.len(),
            end,
            events: page.events,
            stream: page.draft,
            details: false,
            cache: None,
        }
    }

    pub(super) fn toggle_details(&mut self) {
        if !self
            .events
            .iter()
            .any(|e| matches!(e, Event::Report { .. }))
        {
            return;
        }
        self.details = !self.details;
        self.cache = None;
    }

    pub(super) fn copy_answer(&self) -> Option<String> {
        self.events.iter().rev().find_map(|event| match event {
            Event::Answer { text } => Some(shepr_chat::parse(text).plain()),
            _ => None,
        })
    }

    pub(super) fn set_stream(&mut self, draft: String) -> bool {
        if draft == self.stream {
            return false;
        }
        self.stream = draft;
        self.cache = None;
        true
    }

    pub(super) fn layout(&self, width: u16, palette: &Palette) -> Arc<Rows> {
        let width = usize::from(width.max(1));
        if let Some(rows) = &self.cache
            && rows.width == width
            && rows.palette == *palette
        {
            return Arc::clone(rows);
        }
        let mut out = Rows {
            palette: palette.clone(),
            width,
            used: 0,
            lines: Vec::new(),
            proposal: None,
        };
        for event in &self.events {
            out.event(event, palette, self.details);
        }
        if !self.stream.is_empty() {
            out.title("Master", Style::default().fg(palette.mauve));
            out.markdown(&self.stream, palette);
        }
        Arc::new(out)
    }
}

pub(super) struct Rows {
    palette: Palette,
    width: usize,
    used: usize,
    pub(super) lines: Vec<Vec<Span<'static>>>,
    pub(super) proposal: Option<usize>,
}

impl Rows {
    fn line(&mut self) {
        self.lines.push(Vec::new());
        self.used = 0;
    }

    fn push(&mut self, text: &str, style: Style) {
        for word in text.split_inclusive(char::is_whitespace) {
            let size = rendered_text_width(word.trim_end());
            if size <= self.width && self.used + size > self.width {
                self.line();
            }
            for grapheme in word.graphemes(true) {
                let grapheme = match grapheme {
                    "\n" | "\r\n" => {
                        self.line();
                        continue;
                    }
                    "\t" => "    ",
                    g if g.contains(char::is_control) => continue,
                    g => g,
                };
                let size = shepr_term::width::text_width(grapheme);
                if self.used == self.width && grapheme == " " {
                    continue;
                }
                if self.used + size > self.width && self.used > 0 {
                    self.line();
                }
                if let Some(line) = self.lines.last_mut() {
                    if let Some(span) = line.last_mut().filter(|s| s.style == style) {
                        span.content.to_mut().push_str(grapheme);
                    } else {
                        line.push(Span::styled(grapheme.to_owned(), style));
                    }
                }
                self.used += size;
            }
        }
    }

    fn title(&mut self, title: &str, style: Style) {
        if !self.lines.is_empty() {
            self.line();
        }
        self.line();
        self.push(title, style.add_modifier(Modifier::BOLD));
    }

    fn event(&mut self, event: &Event, p: &Palette, details: bool) {
        let body = Style::default().fg(p.text);
        self.proposal = None;
        let (title, color) = match event {
            Event::Owner { .. } => ("You", p.accent),
            Event::Held { .. } => ("Waiting for a session choice", p.yellow),
            Event::Answer { .. } => ("Master", p.mauve),
            Event::Approval { .. } => ("Approval requested", p.yellow),
            Event::Running { .. } => ("Running", p.accent),
            Event::Report { .. } => ("Result", p.subtext0),
            Event::Advisory { .. } | Event::Notice { .. } => ("Notice", p.yellow),
            Event::DeployResult { .. } => ("Deploy", p.subtext0),
            Event::Fault { .. } => ("Error", p.red),
            Event::Continued => ("Session continued", p.subtext0),
            Event::NewSession => ("New session", p.subtext0),
            Event::Compacted => ("Context compacted", p.subtext0),
            Event::Recovered => ("Session recovered", p.subtext0),
            Event::Denied => ("Denied", p.subtext0),
        };
        self.title(title, body.fg(color));
        match event {
            Event::Answer { text } => self.markdown(text, p),
            Event::Approval { action } | Event::Running { action } => {
                let (description, task) = action.description();
                self.line();
                if matches!(event, Event::Approval { .. }) {
                    self.proposal = Some(self.lines.len() - 1);
                }
                self.push(&description, body.add_modifier(Modifier::BOLD));
                if let Some(task) = task {
                    self.line();
                    self.push(task, body);
                }
            }
            Event::Report { output, .. } => {
                for key in ["machine", "pane_id", "outcome", "error"] {
                    if let Some(field) = output[key].as_str() {
                        self.push("  ", body);
                        self.push(field, if key == "error" { body.fg(p.red) } else { body });
                    }
                }
                self.push(
                    if details {
                        "    F6  Hide details"
                    } else {
                        "    F6  Details"
                    },
                    body.fg(p.subtext0),
                );
                if let Some(submission) = output["submission"].as_str() {
                    self.line();
                    self.push(&format!("Submission {submission}"), body);
                }
                if details {
                    self.line();
                    self.push(&format!("{output:#}"), body.fg(p.subtext0));
                }
            }
            Event::Owner { text }
            | Event::Held { text }
            | Event::Advisory { text }
            | Event::Notice { text }
            | Event::DeployResult { text }
            | Event::Fault { message: text } => {
                self.line();
                self.push(text, body);
            }
            Event::NewSession
            | Event::Continued
            | Event::Compacted
            | Event::Recovered
            | Event::Denied => {}
        }
    }

    fn markdown(&mut self, text: &str, p: &Palette) {
        let body = Style::default().fg(p.text);
        for block in shepr_chat::parse(text).blocks {
            self.line();
            if block.rule {
                self.push(&"-".repeat(self.width), body.fg(p.overlay0));
                continue;
            }
            self.push(&"> ".repeat(block.quotes), body.fg(p.subtext0));
            self.push(&"  ".repeat(block.depth), body);
            let style = if block.heading.is_some() {
                body.fg(p.mauve).add_modifier(Modifier::BOLD)
            } else if block.code {
                body.fg(p.green)
            } else {
                body
            };
            self.rich(&block.text, style, p);
            let mut widths = Vec::new();
            for row in &block.table {
                widths.resize(widths.len().max(row.len()), 0);
                for (width, cell) in widths.iter_mut().zip(row) {
                    *width = (*width).max(cell_width(cell));
                }
            }
            let align =
                widths.iter().sum::<usize>() + 3 * widths.len().saturating_sub(1) <= self.width;
            for (i, row) in block.table.iter().enumerate() {
                if i != 0 {
                    self.line();
                }
                for (j, cell) in row.iter().enumerate() {
                    if j != 0 {
                        self.push(" | ", body.fg(p.overlay1));
                    }
                    self.rich(
                        cell,
                        if i == 0 {
                            body.add_modifier(Modifier::BOLD)
                        } else {
                            body
                        },
                        p,
                    );
                    if align && j + 1 < row.len() {
                        self.push(&" ".repeat(widths[j] - cell_width(cell)), body);
                    }
                }
            }
        }
    }

    fn rich(&mut self, text: &shepr_chat::Text, base: Style, p: &Palette) {
        for (run, flags, linked, suffix) in text.expanded() {
            let mut style = base;
            if flags.bold {
                style = style.add_modifier(Modifier::BOLD);
            }
            if flags.italic {
                style = style.add_modifier(Modifier::ITALIC);
            }
            if flags.strike {
                style = style.add_modifier(Modifier::CROSSED_OUT);
            }
            if flags.code {
                style = style.fg(p.green);
            }
            if linked {
                style = style.fg(p.accent).add_modifier(Modifier::UNDERLINED);
            }
            self.push(run, style);
            if let Some(suffix) = suffix {
                self.push(&suffix, base.fg(p.subtext0));
            }
        }
    }
}

fn cell_width(cell: &shepr_chat::Text) -> usize {
    cell.expanded()
        .map(|(run, _, _, suffix)| {
            rendered_text_width(run) + suffix.as_deref().map_or(0, rendered_text_width)
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_includes_destination_after_styled_label() {
        let answer =
            shepr_chat::parse("| A | B |\n|---|---|\n| [a**b**](https://example.org) | c |");
        assert_eq!(
            cell_width(&answer.blocks[0].table[1][0]),
            "ab (https://example.org)".len()
        );
    }
}
