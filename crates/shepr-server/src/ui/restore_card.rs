use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    text::Line,
    widgets::Widget,
};
use shepr_mux::terminal::TerminalState;
use shepr_protocol::FrameData;

pub(crate) struct RestoreCard {
    pub(crate) buttons: [Rect; 2],
    labels: [&'static str; 2],
    agent: shepr_agent::Agent,
    unknown: bool,
}

impl RestoreCard {
    pub(crate) fn new(terminal: &TerminalState, area: Rect) -> Option<Self> {
        let resume = terminal.agent_resume();
        let agent = resume.waiting_agent()?;
        let unknown = resume.plan().is_none();
        let full = [
            if unknown {
                " New shell (Enter) "
            } else {
                " Resume (Enter) "
            },
            " Close pane (Ctrl+Del) ",
        ];
        let compact = [if unknown { " Shell " } else { " Resume " }, " Close "];
        let labels = if fits(full, area.width) {
            full
        } else if fits(compact, area.width) {
            compact
        } else {
            ["Enter", "Close"]
        };
        let [left, right] = labels.map(|label| u16::try_from(label.len()).unwrap_or_default());
        let x = area.width.saturating_sub(left + right + 1) / 2;
        let y = (area.height / 2 + 2).min(area.height.saturating_sub(1));
        let button = |x: u16, width: u16| {
            Rect::new(
                x,
                y,
                width.min(area.width.saturating_sub(x)),
                area.height.min(1),
            )
        };
        Some(Self {
            agent,
            unknown,
            labels,
            buttons: [button(x, left), button(x + left + 1, right)],
        })
    }

    pub(crate) fn draw(&self, frame: &mut FrameData, area: Rect, terminal: &TerminalState) {
        let mut buf = Buffer::empty(area);
        let y = self.buttons[0].y;
        let heading = if self.unknown {
            format!("{} - session unknown", self.agent.label())
        } else {
            self.agent.label().to_owned()
        };
        let path = terminal
            .cwd()
            .as_path()
            .to_string_lossy()
            .replace(char::is_control, " ");
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let gap = u16::from(y >= 3);
        for (index, line) in [(1, Line::raw(heading).style(bold)), (2, Line::raw(path))] {
            if y >= index {
                let row = y - gap - (y.min(2) - index) - 1;
                line.centered()
                    .render(Rect::new(area.x, area.y + row, area.width, 1), &mut buf);
            }
        }
        for (button, label) in self.buttons.into_iter().zip(self.labels) {
            if !button.is_empty() {
                buf.set_stringn(
                    area.x + button.x,
                    area.y + button.y,
                    label,
                    usize::from(button.width),
                    Style::default().add_modifier(Modifier::REVERSED),
                );
            }
        }
        super::chrome::overlay_buffer(frame, &buf, area);
    }
}

fn fits(labels: [&str; 2], width: u16) -> bool {
    labels[0].len() + labels[1].len() < usize::from(width)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_stay_inside_tiny_panes() {
        let mut terminal = TerminalState::new(shepr_core::absolute_path::AbsolutePath::root());
        terminal.wait_for_shell(shepr_agent::Agent::Codex);
        for width in 1..60 {
            for height in 1..10 {
                let area = Rect::new(3, 4, width, height);
                let card = RestoreCard::new(&terminal, area).expect("unknown session");
                let [a, b] = card.buttons;
                assert!(!a.intersects(b));
                for button in card.buttons {
                    assert!(
                        button.is_empty() || (button.right() <= width && button.bottom() <= height)
                    );
                }
            }
        }
    }
}
