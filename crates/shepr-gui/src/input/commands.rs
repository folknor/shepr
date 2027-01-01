use super::*;
use shepr_client::LocationTarget;
use shepr_config::SpeechDestination;

// Action, label and whether a spoken phrase may invoke the command.
pub(crate) const TRANSCRIPT: &[(W, &str, bool)] = &[
    (W::MasterPrevious, "Previous Master question", true),
    (W::MasterNext, "Next Master question", true),
    (W::MasterStart, "Start of Master transcript", true),
    (W::MasterEnd, "Latest Master message", true),
];

pub(crate) const LOCAL: &[(W, &str, bool)] = &[
    (W::Commands, "Commands and shortcuts", true),
    (W::Interrupt, "Interrupt what is working", true),
    (W::InterruptMaster, "Interrupt Master", true),
    (W::InterruptAgent, "Interrupt the focused agent", true),
    (W::Master, "Toggle Master", true),
    (W::NextMachine, "Next connected machine", true),
    (W::Attention, "Next blocked agent", true),
    (W::Copy, "Copy selection", true),
    (W::Paste, "Paste clipboard", false),
    (W::Picture, "Save window picture", false),
    (W::Builds, "Toggle build queue", true),
    (W::Meters, "Toggle performance meters", false),
    (W::CopyMeters, "Copy performance figures", false),
    (W::VectorText, "Toggle vector text", false),
    (W::Limits, "Account limits", true),
    (W::Settings, "Open settings", true),
    (W::ResetLayout, "Restore default layout", false),
    (W::Speech, "Speak here (hold or double tap)", false),
    (
        W::SpeechMaster,
        "Speak to Master (hold or double tap)",
        false,
    ),
    (W::ToggleSpeech, "Toggle hands-free speech", false),
    (
        W::ToggleSpeechMaster,
        "Toggle hands-free Master speech",
        false,
    ),
    (W::Language, "Switch dictation language", true),
    (W::Microphone, "Choose microphone", true),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Interrupt {
    Focused,
    Master,
    Agent,
}

impl Interrupt {
    pub(crate) fn from_key(key: W) -> Option<Self> {
        match key {
            W::Interrupt => Some(Self::Focused),
            W::InterruptMaster => Some(Self::Master),
            W::InterruptAgent => Some(Self::Agent),
            _ => None,
        }
    }
}

pub(crate) fn master_command(name: W) -> bool {
    matches!(
        name,
        W::Commands
            | W::Interrupt
            | W::InterruptMaster
            | W::InterruptAgent
            | W::Master
            | W::NextMachine
            | W::Attention
            | W::Copy
            | W::Paste
            | W::Picture
            | W::Builds
            | W::Meters
            | W::CopyMeters
            | W::VectorText
            | W::Limits
            | W::Settings
            | W::ResetLayout
            | W::Speech
            | W::SpeechMaster
            | W::ToggleSpeech
            | W::ToggleSpeechMaster
            | W::Language
            | W::Microphone
            | W::MasterPrevious
            | W::MasterNext
            | W::MasterStart
            | W::MasterEnd
    )
}

pub(crate) fn master_navigation(action: shepr_termio::input::KeybindAction) -> bool {
    use shepr_termio::input::KeybindAction as A;
    matches!(
        action,
        A::PreviousWorkspace | A::NextWorkspace | A::SwitchWorkspace(_) | A::ToggleSidebar
    )
}

impl Desktop {
    pub(crate) fn local_command(
        &mut self,
        name: W,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(selector) = Interrupt::from_key(name) {
            self.interrupt_work(selector, cx);
            return;
        }
        match name {
            W::Commands if self.display.destination().is_none_or(|d| d.terminal) => {
                self.open_commands(cx);
            }
            W::Master => self.show_master(!self.master.open, cx),
            W::Picture => self.save_picture(window, cx),
            W::Builds => self.toggle_builds(cx),
            W::Meters => self.toggle_meters(cx),
            W::VectorText => self.toggle_vector(cx),
            W::CopyMeters => {
                if let Some(text) = self.figures() {
                    cx.write_clipboard(
                        gpui::ClipboardKind::Standard,
                        gpui::ClipboardItem::new_string(text),
                    );
                }
            }
            W::Limits if !self.display.accounts.is_empty() => self.open_usage(0, cx),
            W::Settings => self.open_settings(cx),
            W::ResetLayout => {
                self.usage_detail = None;
                self.reset_layout();
            }
            W::Copy | W::Paste if self.master.open => {
                let editor_key = Keystroke {
                    key: if name == W::Copy { "c" } else { "v" }.into(),
                    key_char: None,
                    modifiers: Modifiers {
                        control: true,
                        ..Default::default()
                    },
                };
                self.master.key(&editor_key, false, cx);
            }
            W::Copy => self.send_input(WindowInput::Copy, cx),
            W::Paste => {
                if let Some(text) = cx
                    .read_clipboard(gpui::ClipboardKind::Standard)
                    .and_then(|i| i.text())
                {
                    self.send_input(WindowInput::Paste(text), cx);
                }
            }
            W::Language => self.switch_language(cx),
            W::Microphone => self.microphones(cx),
            W::Speech | W::ToggleSpeech => self.toggle_speech(SpeechDestination::Here, cx),
            W::SpeechMaster | W::ToggleSpeechMaster => {
                self.toggle_speech(SpeechDestination::Master, cx);
            }
            W::NextMachine | W::Attention => {
                let nav = &self.display.nav;
                let action = if name == W::Attention {
                    nav.next_blocked()
                } else {
                    let start = nav
                        .machines
                        .iter()
                        .position(|m| m.selected)
                        .map_or(0, |i| i + 1);
                    nav.machines
                        .iter()
                        .cycle()
                        .skip(start)
                        .take(nav.machines.len())
                        .filter(|m| !m.selected)
                        .find_map(|m| m.target.clone())
                        .map(|t| WindowAction::Navigate(t, LocationTarget::Machine))
                };
                if let Some(action) = action {
                    self.show_master(false, cx);
                    let _result = self.actions.send(Action::Dispatch(action));
                }
            }
            _ => {}
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_local_key_has_one_command_and_speech_policy() {
        let mut listed: Vec<_> = LOCAL.iter().chain(TRANSCRIPT).map(|row| row.0).collect();
        shepr_config::keybinding_rows! {
            $ local_commands;
            local(variant = $variant)
            => {
                // Master has a shell binding too, but the GUI handles it locally.
                for action in [W::Master, $(W::$variant,)*] {
                    let index = listed.iter().position(|key| *key == action)
                        .unwrap_or_else(|| panic!("missing command {action:?}"));
                    listed.swap_remove(index);
                }
            }
        }
        assert!(
            listed.is_empty(),
            "duplicate or unexpected commands {listed:?}"
        );
    }
}
