use super::*;
use shepr_client::LocationTarget;

pub(crate) const TRANSCRIPT: &[(&str, &str)] = &[
    ("master_previous", "Previous Master question"),
    ("master_next", "Next Master question"),
    ("master_start", "Start of Master transcript"),
    ("master_end", "Latest Master message"),
];

pub(crate) const LOCAL: &[(&str, &str)] = &[
    ("commands", "Commands and shortcuts"),
    ("master", "Toggle Master"),
    ("next_machine", "Next connected machine"),
    ("attention", "Next blocked agent"),
    ("copy", "Copy selection"),
    ("paste", "Paste clipboard"),
    ("picture", "Save window picture"),
    ("limits", "Account limits"),
    ("reset_layout", "Restore default layout"),
    ("speech", "Speak here (hold or double tap)"),
    ("speech_master", "Speak to Master (hold or double tap)"),
    ("toggle_speech", "Toggle hands-free speech"),
    ("toggle_speech_master", "Toggle hands-free Master speech"),
    ("language", "Switch dictation language"),
    ("microphone", "Choose microphone"),
];

pub(crate) fn master_command(name: &str) -> bool {
    matches!(
        name,
        "commands"
            | "master"
            | "next_machine"
            | "attention"
            | "copy"
            | "paste"
            | "picture"
            | "limits"
            | "reset_layout"
            | "speech"
            | "speech_master"
            | "toggle_speech"
            | "toggle_speech_master"
            | "language"
            | "microphone"
            | "master_previous"
            | "master_next"
            | "master_start"
            | "master_end"
    )
}

pub(crate) fn master_navigation(action: shepr_termio::input::KeybindAction) -> bool {
    use shepr_termio::input::KeybindAction as A;
    matches!(
        action,
        A::PreviousWorkspace | A::NextWorkspace | A::SwitchWorkspace(_)
    )
}

impl Desktop {
    pub(crate) fn local_command(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match name {
            "commands" if self.display.destination().is_some_and(|d| d.terminal) => {
                self.open_commands(cx);
            }
            "master" => self.show_master(!self.master.open, cx),
            "picture" => self.save_picture(window, cx),
            "limits" if !self.display.accounts.is_empty() => self.open_usage(0, cx),
            "reset_layout" => {
                self.usage_detail = None;
                self.reset_layout();
            }
            "copy" | "paste" if self.master.open => {
                let editor_key = Keystroke {
                    key: if name == "copy" { "c" } else { "v" }.into(),
                    key_char: None,
                    modifiers: Modifiers {
                        control: true,
                        ..Default::default()
                    },
                };
                self.master.key(&editor_key, false, cx);
            }
            "copy" => self.send_input(WindowInput::Copy),
            "paste" => {
                if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                    self.send_input(WindowInput::Paste(text));
                }
            }
            "language" => self.switch_language(cx),
            "microphone" => self.microphones(cx),
            "speech" | "toggle_speech" => self.toggle_speech(false, cx),
            "speech_master" | "toggle_speech_master" => self.toggle_speech(true, cx),
            "next_machine" | "attention" => {
                let nav = &self.display.nav;
                let action = if name == "attention" {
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
