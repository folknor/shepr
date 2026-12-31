//! GPUI can still have the pane's input handler when a menu takes the
//! keyboard. Resolve ownership at delivery, including for IME callbacks.
//! Both kinds of popup use native rows. Other shell panels take keys and
//! text through the painted shell, but their buttons handle their own mouse.
use super::{Desktop, WindowInput};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Owner {
    Settings,
    Prompt,
    Popup,
    Usage(usize),
    Commands,
    Master,
    Runs,
    Panel,
    Pane,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum TextTarget {
    Settings,
    Commands,
    Master,
    Host,
}

#[derive(Clone, Copy, Default)]
struct Layers {
    settings: bool,
    prompt: bool,
    popup: bool,
    usage: Option<usize>,
    commands: bool,
    master: bool,
    runs: bool,
    panel: bool,
}

impl Layers {
    fn owner(self) -> Owner {
        // Settings wraps the whole frame and captures keys first. Login
        // and restart replace the content below it, even over Master.
        if self.settings {
            Owner::Settings
        } else if self.prompt {
            Owner::Prompt
        } else if self.popup {
            Owner::Popup
        } else if let Some(index) = self.usage {
            Owner::Usage(index)
        } else if self.commands {
            Owner::Commands
        } else if self.master {
            Owner::Master
        } else if self.runs {
            Owner::Runs
        } else if self.panel {
            Owner::Panel
        } else {
            Owner::Pane
        }
    }
}

impl Owner {
    pub(crate) fn modal(self) -> bool {
        !matches!(self, Self::Pane | Self::Master | Self::Runs)
    }

    /// Whether the window has drawn something of its own over the chat or the
    /// panes. A shell panel is part of the pane surface, so it does not count.
    pub(crate) fn covers(self) -> bool {
        self.modal() && self != Self::Panel
    }

    fn interrupts_jump(self, composing: bool) -> bool {
        self.modal() || composing
    }

    pub(super) fn text_target(self) -> Option<TextTarget> {
        match self {
            Self::Settings => Some(TextTarget::Settings),
            Self::Commands => Some(TextTarget::Commands),
            Self::Master => Some(TextTarget::Master),
            Self::Pane | Self::Panel => Some(TextTarget::Host),
            Self::Prompt | Self::Popup | Self::Usage(_) | Self::Runs => None,
        }
    }

    pub(super) fn host_input(self, event: &WindowInput) -> bool {
        if matches!(event, WindowInput::Mouse { .. }) {
            self == Self::Pane
        } else {
            self.text_target() == Some(TextTarget::Host)
        }
    }
}

impl Desktop {
    pub(crate) fn input_owner(&self) -> Owner {
        Layers {
            settings: self.settings.open,
            prompt: self.display.dialog.is_some() || self.display.question.is_some(),
            popup: self.popup_open(),
            usage: self.usage_detail,
            commands: self.menus.open(),
            master: self.master.open,
            runs: self.runs.is_open(),
            panel: self
                .display
                .surface
                .as_ref()
                .is_some_and(|s| s.destination.panel.is_some()),
        }
        .owner()
    }

    pub(crate) fn pane_input(&self) -> bool {
        self.input_owner() == Owner::Pane
    }

    pub(crate) fn jump_interrupted(&self) -> bool {
        self.input_owner().interrupts_jump(!self.marked.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_core::geometry::{GridSize, HostCell, HostGeometry};
    use shepr_protocol::{ClientMouseButton, ClientMouseKind, WireModifiers};

    #[test]
    fn popup_takes_primary_paste_and_compose_away_from_the_painted_surface() {
        let middle = WindowInput::Mouse {
            kind: ClientMouseKind::Down(ClientMouseButton::Middle),
            modifiers: WireModifiers::NONE,
            grid: HostGeometry::new(GridSize::clamped(80, 24), HostCell::Unknown),
            x: 1,
            y: 1,
            primary: Some("primary".into()),
        };
        let commit = WindowInput::Commit("composed".into());
        let paste = WindowInput::Paste("clipboard".into());
        // A local menu can leave a plain pane painted. A context menu
        // arrives as a panel. Both are handled by native popup rows.
        for panel in [false, true] {
            let mut layers = Layers {
                panel,
                ..Default::default()
            };
            let before = layers.owner();
            assert_eq!(before.host_input(&middle), !panel);
            assert!(before.host_input(&commit));
            assert!(before.host_input(&paste));
            assert_eq!(before.text_target(), Some(TextTarget::Host));
            layers.popup = true;
            let popup = layers.owner();
            assert_eq!(popup, Owner::Popup);
            assert!(popup.modal() && popup.covers());
            assert!(!before.covers());
            assert_eq!(popup.text_target(), None);
            for event in [&middle, &commit, &paste] {
                assert!(!popup.host_input(event));
            }
            layers.popup = false;
            layers.panel = false;
            assert_eq!(layers.owner(), Owner::Pane);
        }
    }

    #[test]
    fn a_login_during_composition_cannot_finish_text_in_an_underlying_editor() {
        let chat = Layers {
            master: true,
            ..Default::default()
        };
        for (mut layers, target) in [
            (Layers::default(), TextTarget::Host),
            (chat, TextTarget::Master),
            (
                Layers {
                    commands: true,
                    ..chat
                },
                TextTarget::Commands,
            ),
        ] {
            assert_eq!(layers.owner().text_target(), Some(target));
            assert!(layers.owner().interrupts_jump(true));
            layers.prompt = true;
            assert_eq!(layers.owner(), Owner::Prompt);
            assert_eq!(layers.owner().text_target(), None);
            assert!(layers.owner().interrupts_jump(false));
            layers.prompt = false;
            assert_eq!(layers.owner().text_target(), Some(target));
        }
        assert!(!chat.owner().interrupts_jump(false));
        let usage = Layers {
            usage: Some(2),
            ..chat
        };
        assert_eq!(usage.owner(), Owner::Usage(2));
        assert_eq!(usage.owner().text_target(), None);
        let settings = Layers {
            settings: true,
            ..chat
        };
        assert_eq!(settings.owner().text_target(), Some(TextTarget::Settings));
    }
}
