use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    text::Line,
    widgets::Widget,
};
use shepr_mux::terminal::TerminalState;
use shepr_protocol::FrameData;
use shepr_surface::restore::RestoreRow;

pub(crate) struct RestoreCard {
    pub(crate) buttons: RestoreRow,
    agent: shepr_agent::Agent,
    unknown: bool,
}

impl RestoreCard {
    pub(crate) fn new(terminal: &TerminalState, area: Rect) -> Option<Self> {
        let resume = terminal.agent_resume();
        let agent = resume.waiting_agent()?;
        let unknown = resume.plan().is_none();
        Some(Self {
            agent,
            unknown,
            buttons: RestoreRow::new(area, unknown),
        })
    }

    pub(crate) fn draw(&self, frame: &mut FrameData, area: Rect, terminal: &TerminalState) {
        let mut buf = Buffer::empty(area);
        let y = self.buttons.hits.resume.y;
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
        self.buttons.draw(&mut buf);
        super::chrome::overlay_buffer(frame, &buf, area);
    }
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
                let hits = card.buttons.hits;
                assert!(hits.resume.x + hits.resume.width <= hits.close.x);
                for button in [hits.resume, hits.close] {
                    if button.width > 0 {
                        assert!(button.x + button.width <= width);
                        assert!(button.y + button.height <= height);
                    }
                }
            }
        }
    }
}
