//! The server draws the choices and sends the resulting pane-local hits.
//! The client uses those hits even if its view clips part of the card.

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};
use shepr_protocol::{ClientKeyCode, RestoreButtons, SurfaceRect, WireModifiers};

#[derive(Clone, Copy)]
pub enum RestoreChoice {
    Resume,
    Close,
}

struct Binding {
    code: ClientKeyCode,
    modifiers: WireModifiers,
    full: &'static str,
    compact: &'static str,
    tiny: &'static str,
}

impl RestoreChoice {
    fn binding(self, unknown: bool) -> Binding {
        match self {
            Self::Resume => Binding {
                code: ClientKeyCode::Enter,
                modifiers: WireModifiers::NONE,
                full: if unknown {
                    " New shell (Enter) "
                } else {
                    " Resume (Enter) "
                },
                compact: if unknown { " Shell " } else { " Resume " },
                tiny: "Enter",
            },
            Self::Close => Binding {
                code: ClientKeyCode::Delete,
                modifiers: WireModifiers::CONTROL,
                full: " Close pane (Ctrl+Del) ",
                compact: " Close ",
                tiny: "Close",
            },
        }
    }

    pub fn key(code: &ClientKeyCode, modifiers: WireModifiers) -> Option<Self> {
        [Self::Resume, Self::Close].into_iter().find(|choice| {
            // An unknown session changes only the label.
            let binding = choice.binding(false);
            *code == binding.code && modifiers == binding.modifiers
        })
    }

    fn rect(self, hits: RestoreButtons) -> SurfaceRect {
        match self {
            Self::Resume => hits.resume,
            Self::Close => hits.close,
        }
    }

    pub fn click(hits: RestoreButtons, column: u16, row: u16) -> Option<Self> {
        [Self::Resume, Self::Close].into_iter().find(|choice| {
            let rect = choice.rect(hits);
            (rect.x..rect.x.saturating_add(rect.width)).contains(&column)
                && (rect.y..rect.y.saturating_add(rect.height)).contains(&row)
        })
    }
}

pub struct RestoreRow {
    pub hits: RestoreButtons,
    resume: &'static str,
    close: &'static str,
}

impl RestoreRow {
    pub fn new(area: Rect, unknown: bool) -> Self {
        let resume = RestoreChoice::Resume.binding(unknown);
        let close = RestoreChoice::Close.binding(unknown);
        let width = |label: &str| {
            u16::try_from(shepr_term::width::text_width(label)).unwrap_or(u16::MAX)
        };
        let (resume, close) = [(resume.full, close.full), (resume.compact, close.compact)]
            .into_iter()
            .find(|(a, b)| width(a) + width(b) < area.width)
            .unwrap_or((resume.tiny, close.tiny));
        let left = width(resume);
        let right = width(close);
        let x = area.width.saturating_sub(left + right + 1) / 2;
        let y = (area.height / 2 + 2).min(area.height.saturating_sub(1));
        let button = |x: u16, width: u16| {
            SurfaceRect::new(
                x,
                y,
                width.min(area.width.saturating_sub(x)),
                area.height.min(1),
            )
        };
        Self {
            hits: RestoreButtons {
                resume: button(x, left),
                close: button(x + left + 1, right),
            },
            resume,
            close,
        }
    }

    pub fn draw(&self, buf: &mut Buffer) {
        for (choice, label) in [
            (RestoreChoice::Resume, self.resume),
            (RestoreChoice::Close, self.close),
        ] {
            let button = choice.rect(self.hits);
            if button.width > 0 && button.height > 0 {
                buf.set_stringn(
                    buf.area.x + button.x,
                    buf.area.y + button.y,
                    label,
                    usize::from(button.width),
                    Style::default().add_modifier(Modifier::REVERSED),
                );
            }
        }
    }
}
