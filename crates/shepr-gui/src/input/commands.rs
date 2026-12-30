use super::*;
use shepr_client::LocationTarget;

// Name, label and whether a spoken phrase may invoke the command.
pub(crate) const TRANSCRIPT: &[(&str, &str, bool)] = &[
    ("master_previous", "Previous Master question", true),
    ("master_next", "Next Master question", true),
    ("master_start", "Start of Master transcript", true),
    ("master_end", "Latest Master message", true),
];

pub(crate) const LOCAL: &[(&str, &str, bool)] = &[
    ("commands", "Commands and shortcuts", true),
    ("interrupt", "Interrupt what is working", true),
    ("interrupt_master", "Interrupt Master", true),
    ("interrupt_agent", "Interrupt the focused agent", true),
    ("master", "Toggle Master", true),
    ("next_machine", "Next connected machine", true),
    ("attention", "Next blocked agent", true),
    ("copy", "Copy selection", true),
    ("paste", "Paste clipboard", false),
    ("picture", "Save window picture", false),
    ("builds", "Toggle build queue", true),
    ("meters", "Toggle performance meters", false),
    ("copy_meters", "Copy performance figures", false),
    ("vector_text", "Toggle vector text", false),
    ("limits", "Account limits", true),
    ("settings", "Open settings", true),
    ("reset_layout", "Restore default layout", false),
    ("speech", "Speak here (hold or double tap)", false),
    (
        "speech_master",
        "Speak to Master (hold or double tap)",
        false,
    ),
    ("toggle_speech", "Toggle hands-free speech", false),
    (
        "toggle_speech_master",
        "Toggle hands-free Master speech",
        false,
    ),
    ("language", "Switch dictation language", true),
    ("microphone", "Choose microphone", true),
];

pub(crate) fn master_command(name: &str) -> bool {
    matches!(
        name,
        "commands"
            | "interrupt"
            | "interrupt_master"
            | "interrupt_agent"
            | "master"
            | "next_machine"
            | "attention"
            | "copy"
            | "paste"
            | "picture"
            | "builds"
            | "meters"
            | "copy_meters"
            | "vector_text"
            | "limits"
            | "settings"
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
        A::PreviousWorkspace | A::NextWorkspace | A::SwitchWorkspace(_) | A::ToggleSidebar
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
            "commands" if self.display.destination().is_none_or(|d| d.terminal) => {
                self.open_commands(cx);
            }
            "interrupt" | "interrupt_master" | "interrupt_agent" => self.interrupt_work(name, cx),
            "master" => self.show_master(!self.master.open, cx),
            "picture" => self.save_picture(window, cx),
            "builds" => self.toggle_builds(cx),
            "meters" => self.toggle_meters(cx),
            "vector_text" => self.toggle_vector(cx),
            "copy_meters" => {
                if let Some(text) = self.figures() {
                    cx.write_clipboard(
                        gpui::ClipboardKind::Standard,
                        gpui::ClipboardItem::new_string(text),
                    );
                }
            }
            "limits" if !self.display.accounts.is_empty() => self.open_usage(0, cx),
            "settings" => self.open_settings(cx),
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
            "copy" => self.send_input(WindowInput::Copy, cx),
            "paste" => {
                if let Some(text) = cx
                    .read_clipboard(gpui::ClipboardKind::Standard)
                    .and_then(|i| i.text())
                {
                    self.send_input(WindowInput::Paste(text), cx);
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
