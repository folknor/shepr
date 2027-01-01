//! The window supplies physical pixels and semantic keys. The shared shell
//! chooses between a pane, a binding, selection, copy mode and an overlay.
pub(crate) mod commands;
pub(crate) mod gesture;
mod owner;
use super::{Action, Desktop};
use gpui::{
    Bounds, ClipboardItem, Context, Div, EntityInputHandler, Keystroke, Modifiers, MouseButton,
    Pixels, Point, ScrollDelta, UTF16Selection, Window, prelude::*,
};
pub(crate) use owner::Owner;
use owner::TextTarget;
use shepr_client::{WindowAction, WindowInput};
use shepr_config::WindowKey as W;
use shepr_protocol::{
    ClientKeyCode as Code, ClientKeyKind as Kind, ClientMouseButton as Button,
    ClientMouseKind as Mouse, WireModifiers as Mods,
};
use shepr_term::key::TerminalKey;
use shepr_termio::input::KeybindAction;
use std::ops::Range;

fn modifiers(m: Modifiers) -> Mods {
    let mut flags = Mods::NONE;
    for (active, flag) in [
        (m.control, Mods::CONTROL),
        (m.shift, Mods::SHIFT),
        (m.alt, Mods::ALT),
        (m.platform, Mods::SUPER),
    ] {
        if active {
            flags |= flag;
        }
    }
    flags
}

/// The paste keys every surface shares. `prompt` is a text field of the
/// window's own, where Ctrl+V (with or without Shift) pastes too. In a pane
/// it belongs to the child.
pub(crate) fn paste_shortcut(k: &Keystroke, prompt: bool) -> bool {
    let m = modifiers(k.modifiers);
    k.key == "paste"
        || (k.key == "insert" && m == Mods::SHIFT)
        || (prompt && k.key == "v" && (m == Mods::CONTROL || m == (Mods::CONTROL | Mods::SHIFT)))
}

fn single(text: &str) -> Option<char> {
    let mut chars = text.chars();
    let ch = chars.next()?;
    chars.next().is_none().then_some(ch)
}

fn key(k: &Keystroke, kind: Kind) -> Option<TerminalKey> {
    let m = k.modifiers;
    let text = k
        .key_char
        .as_deref()
        .filter(|_| !m.control && !m.platform && !m.alt);
    let code = match k.key.as_str() {
        "enter" | "return" => Code::Enter,
        "escape" => Code::Esc,
        "backspace" => Code::Backspace,
        "tab" if m.shift => Code::BackTab,
        "tab" => Code::Tab,
        "space" => Code::Char(' '),
        "insert" => Code::Insert,
        "delete" => Code::Delete,
        "home" => Code::Home,
        "end" => Code::End,
        "pageup" => Code::PageUp,
        "pagedown" => Code::PageDown,
        "left" => Code::Left,
        "right" => Code::Right,
        "up" => Code::Up,
        "down" => Code::Down,
        name if let Some(n @ 1..=35) = name
            .strip_prefix(['f', 'F'])
            .and_then(|s| s.parse::<u8>().ok()) =>
        {
            Code::F(n)
        }
        name => Code::Char(text.and_then(single).or_else(|| single(name))?),
    };
    Some(
        TerminalKey::new(code.to_host(), modifiers(m).to_host())
            .with_generated_text(text.map(str::to_owned))
            .with_kind(kind.to_host()),
    )
}

fn button(b: MouseButton) -> Option<Button> {
    match b {
        MouseButton::Left => Some(Button::Left),
        MouseButton::Middle => Some(Button::Middle),
        MouseButton::Right => Some(Button::Right),
        _ => None,
    }
}

impl Desktop {
    pub(crate) fn shortcut_label(&self, action: W) -> String {
        self.display
            .nav
            .bindings
            .as_ref()
            .map_or_else(String::new, |keys| keys.window_label(action))
    }

    pub(crate) fn speech_hint(&self) -> Option<String> {
        for (action, verb) in [(W::Speech, "Hold"), (W::ToggleSpeech, "Tap")] {
            let label = self.shortcut_label(action);
            if let Some(key) = label.split(" / ").find(|key| !key.is_empty()) {
                let mut initial = true;
                let key: String = key
                    .chars()
                    .map(|c| {
                        let ch = if initial { c.to_ascii_uppercase() } else { c };
                        initial = matches!(c, '+' | ' ');
                        ch
                    })
                    .collect();
                return Some(format!("{verb} {key} to speak"));
            }
        }
        None
    }

    fn send_input(&self, event: WindowInput, cx: &mut Context<'_, Self>) {
        if self.input_owner().host_input(&event)
            && let Some(surface) = self.painted.borrow().as_ref()
            && let Some(latest) = &self.display.surface
            // Leave drag and release leases to the shell. Never cross a
            // panel transition between the last paint and the next one.
            && ((surface.destination.panel.is_none() && latest.destination.panel.is_none())
                || surface.destination == latest.destination)
            && self
                .actions
                .send(Action::Dispatch(WindowAction::Host(
                    surface.destination.clone(),
                    event,
                )))
                .is_err()
        {
            cx.notify();
        }
    }

    pub(crate) fn window_binding(&self, action: W, k: &Keystroke) -> bool {
        self.display
            .nav
            .bindings
            .as_ref()
            .map(|keys| keys.binding(action))
            .is_some_and(|binding| {
                key(k, Kind::Press).is_some_and(|key| {
                    if self.prefix {
                        binding.matches_prefix_key(&key)
                    } else {
                        binding.matches_direct_key(&key)
                    }
                })
            })
    }

    fn keyboard(
        &mut self,
        k: &Keystroke,
        kind: Kind,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let m = modifiers(k.modifiers);
        let usage = self.window_binding(W::Limits, k);
        if self.window_binding(W::ResetLayout, k) {
            if kind == Kind::Press {
                self.prefix = false;
                self.local_command(W::ResetLayout, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        let owner = self.input_owner();
        if matches!(owner, Owner::Prompt | Owner::Settings) {
            cx.stop_propagation();
            return;
        }
        if let Owner::Usage(i) = owner {
            if kind != Kind::Release {
                let last = self.display.accounts.len().saturating_sub(1);
                match k.key.as_str() {
                    "escape" => self.usage_detail = None,
                    "up" => self.open_usage(i.min(last).saturating_sub(1), cx),
                    "down" => self.open_usage((i + 1).min(last), cx),
                    "pageup" | "pagedown" => {
                        let scroll = &self.usage_scroll;
                        let mut offset = scroll.offset();
                        let step = scroll.bounds().size.height * 0.8;
                        offset.y += if k.key == "pageup" { step } else { -step };
                        scroll.set_offset(offset);
                    }
                    _ if usage && kind == Kind::Press => self.usage_detail = None,
                    _ => {}
                }
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        if self.menu_key(owner, k, kind, window, cx) {
            cx.stop_propagation();
            return;
        }
        let master = owner == Owner::Master;
        let terminal = self.display.destination().is_some_and(|d| d.terminal);
        let prefix = self
            .display
            .nav
            .bindings
            .as_ref()
            .and_then(|keys| keys.prefix)
            .is_some_and(|prefix| key(k, kind).is_some_and(|k| prefix.matches(&k)));
        if prefix && (master || terminal || self.display.destination().is_none()) {
            if kind == Kind::Press {
                if self.prefix
                    && !master
                    && let Some(key) = key(k, kind)
                {
                    self.send_input(WindowInput::Key(key.clone()), cx);
                    self.send_input(WindowInput::Key(key), cx);
                }
                if master {
                    self.consumed_keys.insert(k.key.clone(), false);
                }
                self.prefix = !self.prefix;
            }
            cx.stop_propagation();
            return;
        }
        if master
            && let Some(&(name, _, _)) = commands::TRANSCRIPT
                .iter()
                .find(|(name, _, _)| self.window_binding(*name, k))
        {
            if kind != Kind::Release {
                self.prefix = false;
                if commands::master_command(name) {
                    self.master.navigate_transcript(name.name(), cx);
                }
            }
            cx.stop_propagation();
            return;
        }
        if let Some(&(name, _, _)) = commands::LOCAL
            .iter()
            .find(|(name, _, _)| self.window_binding(*name, k))
        {
            if kind == Kind::Press {
                self.prefix = false;
                if !master || commands::master_command(name) {
                    self.local_command(name, window, cx);
                }
            }
            cx.stop_propagation();
            return;
        }
        if owner == Owner::Runs {
            // Every other binding acts on a pane behind the conversation.
            if kind != Kind::Release {
                self.prefix = false;
                if k.key == "escape" {
                    // Held, it would go on to the pane this returns to.
                    self.consumed_keys.insert(k.key.clone(), false);
                }
                self.run_key(k, cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.prefix {
            if kind == Kind::Press {
                self.prefix = false;
                if master {
                    self.consumed_keys.insert(k.key.clone(), false);
                }
                if let Some(keys) = &self.display.nav.bindings
                    && let Some(k) = key(k, kind)
                    && let Some(action) =
                        shepr_termio::input::resolve_prefix_binding(&keys.keybinds, &k)
                    && (!master || commands::master_navigation(action))
                    && let Some(dest) = self.display.destination().cloned()
                {
                    if master && action != KeybindAction::ToggleSidebar {
                        self.show_master(false, cx);
                    }
                    let _result = self
                        .actions
                        .send(Action::Dispatch(WindowAction::Binding(dest, action)));
                }
            }
            cx.stop_propagation();
            return;
        }
        if master {
            // Sidebar visibility belongs to the window. Reserve the other
            // shell shortcuts so they cannot act on a hidden pane.
            if let Some(keys) = &self.display.nav.bindings
                && let Some(action) = key(k, Kind::Press).and_then(|key| {
                    shepr_termio::input::resolve_direct_binding(&keys.keybinds, &key)
                })
                && !(action == KeybindAction::Zoom
                    && k.key == "z"
                    && m == (Mods::CONTROL | Mods::SHIFT))
            {
                if kind == Kind::Press {
                    self.consumed_keys.insert(k.key.clone(), false);
                    if action == KeybindAction::ToggleSidebar
                        && let Some(dest) = self.display.destination().cloned()
                    {
                        let _result = self
                            .actions
                            .send(Action::Dispatch(WindowAction::Binding(dest, action)));
                    }
                }
            } else if k.key == "tab" && !k.modifiers.control && kind != Kind::Release {
                window.focus(&self.focus, cx);
            } else if paste_shortcut(k, false) {
                if kind == Kind::Press {
                    self.local_command(W::Paste, window, cx);
                }
            } else if !self.marked.is_empty() && kind != Kind::Release {
                if let Some(text) = &k.key_char {
                    self.insert_text(text, false, cx);
                } else if k.key == "escape" {
                    self.marked.clear();
                    cx.notify();
                }
            } else if k.key == "escape" && kind == Kind::Press {
                self.show_master(false, cx);
            } else if kind != Kind::Release
                && !(matches!(k.key.as_str(), "c" | "v")
                    && k.modifiers.control
                    && m != Mods::CONTROL)
            {
                self.marked.clear();
                if kind == Kind::Press
                    && matches!(k.key.as_str(), "enter" | "return")
                    && !k.modifiers.shift
                {
                    // The key that sends or approves can outlive Master.
                    self.consumed_keys.insert(k.key.clone(), false);
                }
                self.master.key(k, kind == Kind::Repeat, cx);
            }
            cx.stop_propagation();
            return;
        }
        let modal = self
            .painted
            .borrow()
            .as_ref()
            .is_some_and(|s| s.modal_paste);
        let paste = paste_shortcut(k, modal)
            && !self.display.nav.bindings.as_ref().is_some_and(|keys| {
                key(k, Kind::Press).is_some_and(|key| {
                    shepr_termio::input::resolve_direct_binding(&keys.keybinds, &key).is_some()
                })
            });
        if paste {
            if kind == Kind::Press
                && let Some(text) = cx
                    .read_clipboard(gpui::ClipboardKind::Standard)
                    .and_then(|i| i.text())
            {
                self.send_input(WindowInput::Paste(text), cx);
            }
        } else if !self.marked.is_empty() && kind != Kind::Release {
            // Linux compose can deliver the final string as a key_char.
            if let Some(text) = &k.key_char {
                self.insert_text(text, false, cx);
            } else if k.key == "escape" {
                self.marked.clear();
                cx.notify();
            }
        } else if let Some(text) = k.key_char.as_deref()
            && single(text).is_none()
            && kind != Kind::Release
        {
            self.insert_text(text, false, cx);
        } else if let Some(key) = key(k, kind) {
            self.send_input(WindowInput::Key(key), cx);
        }
        // Otherwise Linux GPUI also delivers key_char to the IME handler.
        cx.stop_propagation();
    }

    fn mouse(
        &self,
        kind: Mouse,
        position: Point<Pixels>,
        mods: Modifiers,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let painted = self.painted.borrow();
        let Some(shown) = painted.as_ref() else {
            return false;
        };
        let captured = matches!(kind, Mouse::Drag(_) | Mouse::Up(_));
        let Some((x, y)) = shown.transform.pixels(position, captured) else {
            return false;
        };
        let primary = if kind == Mouse::Down(Button::Middle) {
            cx.read_clipboard(gpui::ClipboardKind::Primary)
                .and_then(|i| i.text())
        } else {
            None
        };
        self.send_input(
            WindowInput::Mouse {
                kind,
                modifiers: modifiers(mods),
                grid: shown.transform.grid,
                x,
                y,
                primary,
            },
            cx,
        );
        true
    }

    pub(super) fn keys(&self, root: Div, cx: &Context<'_, Self>) -> Div {
        root.track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, window, cx| {
                this.keyboard(
                    &e.keystroke,
                    if e.is_held { Kind::Repeat } else { Kind::Press },
                    window,
                    cx,
                );
            }))
            .on_key_up(cx.listener(|this, e: &gpui::KeyUpEvent, window, cx| {
                this.keyboard(&e.keystroke, Kind::Release, window, cx);
            }))
    }
    pub(super) fn interactive(&self, root: Div, cx: &Context<'_, Self>) -> Div {
        let mut root = self
            .keys(root, cx)
            .on_mouse_move(cx.listener(|this, e: &gpui::MouseMoveEvent, _, cx| {
                if !this.pane_input()
                    || (e.pressed_button.is_some() && e.pressed_button != this.pressed)
                {
                    return;
                }
                let kind = e
                    .pressed_button
                    .and_then(button)
                    .map_or(Mouse::Moved, Mouse::Drag);
                this.mouse(kind, e.position, e.modifiers, cx);
            }))
            .on_scroll(cx.listener(|this, e: &gpui::ScrollEvent, w, cx| {
                if !this.pane_input() {
                    return;
                }
                let painted = this.painted.borrow();
                let Some(shown) = painted.as_ref() else {
                    return;
                };
                if shown.transform.pixels(e.position, false).is_none() {
                    return;
                }
                let delta = match e.delta {
                    ScrollDelta::Lines(p) => p.map(|v| v.clamp(-1., 1.)),
                    delta => {
                        let height = shown.transform.line_height();
                        delta
                            .pixel_delta(gpui::px(height), w.viewport_size())
                            .map(|v| f32::from(v) / height)
                    }
                };
                this.scroll.x += finite_scroll(delta.x);
                this.scroll.y += finite_scroll(delta.y);
                for (horizontal, positive, negative) in [
                    (false, Mouse::ScrollUp, Mouse::ScrollDown),
                    (true, Mouse::ScrollLeft, Mouse::ScrollRight),
                ] {
                    let axis = if horizontal {
                        &mut this.scroll.x
                    } else {
                        &mut this.scroll.y
                    };
                    let steps = axis.trunc();
                    *axis -= steps;
                    let mut left = steps.abs();
                    while left >= 1. {
                        this.mouse(
                            if steps > 0. { positive } else { negative },
                            e.position,
                            e.modifiers,
                            cx,
                        );
                        left -= 1.;
                    }
                }
            }));
        for b in [MouseButton::Left, MouseButton::Middle, MouseButton::Right] {
            let Some(id) = button(b) else { continue };
            let up = move |this: &mut Self,
                           e: &gpui::MouseUpEvent,
                           _: &mut Window,
                           cx: &mut Context<'_, Self>| {
                if this.pressed == Some(b) {
                    this.pressed = None;
                    this.mouse(Mouse::Up(id), e.position, e.modifiers, cx);
                }
            };
            root = root
                .on_mouse_down(
                    b,
                    cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                        if !this.pane_input() {
                            return;
                        }
                        if this.mouse(Mouse::Down(id), e.position, e.modifiers, cx) {
                            this.pressed = Some(b);
                        }
                    }),
                )
                .on_mouse_up(b, cx.listener(up))
                .on_mouse_up_out(b, cx.listener(up));
        }
        root
    }

    fn insert_text(&mut self, text: &str, paste: bool, cx: &mut Context<'_, Self>) {
        if !text.is_empty() {
            self.owner_input();
        }
        self.marked.clear();
        match self.input_owner().text_target() {
            Some(TextTarget::Settings) => self.filter_fonts(text, cx),
            Some(TextTarget::Commands) => self.menus.insert(text),
            Some(TextTarget::Master) if paste => self.master.paste(text),
            Some(TextTarget::Master) => self.master.commit(text),
            Some(TextTarget::Host) => {
                if paste {
                    self.send_input(WindowInput::Paste(text.to_owned()), cx);
                } else if !text.is_empty() {
                    self.send_input(WindowInput::Commit(text.to_owned()), cx);
                }
            }
            None => {}
        }
        cx.notify();
    }
}

impl EntityInputHandler for Desktop {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<'_, Self>,
    ) -> Option<String> {
        let units: Vec<_> = self.marked.encode_utf16().collect();
        let range = range.start.min(units.len())..range.end.min(units.len());
        let text = String::from_utf16_lossy(units.get(range.clone())?);
        *adjusted = Some(range);
        Some(text)
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<'_, Self>,
    ) -> Option<UTF16Selection> {
        let end = self.marked.encode_utf16().count();
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<'_, Self>) -> Option<Range<usize>> {
        (!self.marked.is_empty()).then(|| 0..self.marked.encode_utf16().count())
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) {
        self.marked.clear();
        cx.notify();
    }
    fn paste(&mut self, item: ClipboardItem, _: &mut Window, cx: &mut Context<'_, Self>) {
        if let Some(text) = item.text() {
            self.insert_text(&text, true, cx);
        }
    }
    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.insert_text(text, false, cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if !text.is_empty() {
            self.owner_input();
        }
        if self.input_owner().text_target().is_some() {
            text.clone_into(&mut self.marked);
        } else {
            self.marked.clear();
        }
        cx.notify();
    }
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<'_, Self>,
    ) -> Option<Bounds<Pixels>> {
        if !self.pane_input() {
            return Some(bounds);
        }
        let painted = self.painted.borrow();
        let shown = painted.as_ref()?;
        Some(shown.transform.caret(&shown.frame))
    }
    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<'_, Self>,
    ) -> Option<usize> {
        None
    }
}

// Discard excess motion at the event boundary, keeping only sub-line carry.
fn finite_scroll(lines: f32) -> f32 {
    if lines.is_finite() {
        lines.clamp(-16., 16.)
    } else {
        0.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_text_and_shortcuts_keep_their_distinct_identities() {
        let mut k = Keystroke {
            key: "a".into(),
            key_char: Some("ø".into()),
            modifiers: Modifiers::default(),
        };
        let typed = key(&k, Kind::Press).expect("printable");
        assert_eq!(typed.committed_char(), Some('ø'));
        assert_eq!(typed.code, Code::Char('ø').to_host());
        assert!(
            key(&k, Kind::Release)
                .expect("release")
                .generated_text()
                .is_none()
        );
        k.modifiers.control = true;
        let shortcut = key(&k, Kind::Press).expect("shortcut");
        assert_eq!(shortcut.code, Code::Char('a').to_host());
        assert_eq!(shortcut.modifiers, Mods::CONTROL.to_host());
        assert!(shortcut.generated_text().is_none());
    }

    #[test]
    fn shift_insert_pastes_in_panes_and_prompts() {
        let mut k = Keystroke {
            key: "insert".into(),
            key_char: None,
            modifiers: Modifiers::shift(),
        };
        assert!(paste_shortcut(&k, false));
        assert!(paste_shortcut(&k, true));
        k.modifiers.alt = true;
        assert!(!paste_shortcut(&k, true));
        k.key = "v".into();
        for shift in [false, true] {
            k.modifiers = Modifiers {
                control: true,
                shift,
                ..Default::default()
            };
            assert!(paste_shortcut(&k, true));
            assert!(!paste_shortcut(&k, false));
        }
    }

    #[test]
    fn shifted_tab_and_function_keys() {
        let mut k = Keystroke {
            key: "tab".into(),
            key_char: None,
            modifiers: Modifiers::shift(),
        };
        assert_eq!(
            key(&k, Kind::Press).expect("tab").code,
            Code::BackTab.to_host()
        );
        k.key = "f12".into();
        assert_eq!(
            key(&k, Kind::Repeat).expect("function").kind(),
            Kind::Repeat.to_host()
        );
        k.modifiers.control = true;
        for n in 1..=35 {
            k.key = format!("f{n}");
            let chord = key(&k, Kind::Press).expect("function");
            assert_eq!(chord.code, Code::F(n).to_host());
            assert_eq!(chord.modifiers, (Mods::CONTROL | Mods::SHIFT).to_host());
        }
        k.key = "f36".into();
        assert!(key(&k, Kind::Press).is_none());
    }

    #[test]
    fn scroll_outliers_have_a_fixed_step_budget() {
        for (lines, kept) in [
            (f32::MAX, 16.),
            (f32::MIN, -16.),
            (f32::NAN, 0.),
            (f32::INFINITY, 0.),
            (0.25, 0.25),
        ] {
            assert!(
                (finite_scroll(lines) - kept).abs() < f32::EPSILON,
                "{lines}"
            );
        }
    }
}
