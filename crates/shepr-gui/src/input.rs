//! The window supplies physical pixels and semantic keys. The shared shell
//! chooses between a pane, a binding, selection, copy mode and an overlay.
use super::{Action, Desktop, Grid};
use gpui::{
    Bounds, ClipboardItem, Context, Div, EntityInputHandler, Keystroke, Modifiers, MouseButton,
    Pixels, Point, ScrollDelta, UTF16Selection, Window, prelude::*,
};
use shepr_client::{WindowAction, WindowInput};
use shepr_protocol::{
    ClientKeyCode as Code, ClientKeyKind as Kind, ClientMouseButton as Button,
    ClientMouseKind as Mouse, WireModifiers as Mods,
};
use shepr_term::key::TerminalKey;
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
    fn send_input(&self, event: WindowInput) {
        if self.pane_input()
            && let Some(surface) = self.painted.borrow().as_ref()
        {
            let _result = self.actions.send(Action::Dispatch(WindowAction::Host(
                surface.destination.clone(),
                event,
            )));
        }
    }

    pub(super) fn configured(&self, k: &Keystroke, kind: Kind) -> bool {
        self.display.nav.bindings.as_ref().is_some_and(|keys| {
            key(k, kind).is_some_and(|key| shepr_client::WindowFrame::bound(keys, &key))
        })
    }

    fn keyboard(&mut self, k: &Keystroke, kind: Kind, cx: &mut Context<'_, Self>) {
        let m = modifiers(k.modifiers);
        if k.key == "l" && m == (Mods::CONTROL | Mods::SHIFT) {
            if kind == Kind::Press {
                self.usage_detail = None;
                self.reset_layout();
            }
            cx.stop_propagation();
            return;
        }
        let usage = k.key == "y" && m == (Mods::CONTROL | Mods::SHIFT);
        if let Some(i) = self.usage_detail {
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
        if usage
            && !self.display.accounts.is_empty()
            && !self.menus.open()
            && !self.configured(k, kind)
        {
            if kind == Kind::Press {
                self.open_usage(0, cx);
            }
            cx.stop_propagation();
            return;
        }
        if !self.master.open && self.menu_key(k, kind, cx) {
            cx.stop_propagation();
            return;
        }
        if k.key == "m"
            && m == (Mods::CONTROL | Mods::SHIFT)
            && (self.master.open || !self.configured(k, kind))
        {
            if kind == Kind::Press {
                self.show_master(!self.master.open, cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.master.open {
            if k.key == "escape" && kind == Kind::Press {
                self.show_master(false, cx);
            } else if kind != Kind::Release {
                self.marked.clear();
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
        let paste = (k.key == "v"
            && (m == (Mods::CONTROL | Mods::SHIFT) || (modal && m == Mods::CONTROL)))
            || (k.key == "insert" && m == Mods::SHIFT)
            || k.key == "paste";
        if paste && (modal || !self.configured(k, kind)) {
            if kind == Kind::Press
                && let Some(text) = cx.read_from_clipboard().and_then(|i| i.text())
            {
                self.send_input(WindowInput::Paste(text));
            }
        } else if !self.marked.is_empty() && kind != Kind::Release {
            // Linux compose can deliver the final string as a key_char.
            if let Some(text) = &k.key_char {
                self.commit(text, cx);
            } else if k.key == "escape" {
                self.marked.clear();
                cx.notify();
            }
        } else if let Some(text) = k.key_char.as_deref()
            && single(text).is_none()
            && kind != Kind::Release
        {
            self.commit(text, cx);
        } else if let Some(key) = key(k, kind) {
            self.send_input(WindowInput::Key(key));
        }
        // Otherwise Linux GPUI also delivers key_char to the IME handler.
        cx.stop_propagation();
    }

    fn mouse(
        &self,
        kind: Mouse,
        position: Point<Pixels>,
        mods: Modifiers,
        window: &Window,
        cx: &Context<'_, Self>,
    ) {
        let (x, y) = Grid::new(window).pixels(position - self.origin.get());
        let primary = if kind == Mouse::Down(Button::Middle) {
            cx.read_from_primary().and_then(|i| i.text())
        } else {
            None
        };
        self.send_input(WindowInput::Mouse {
            kind,
            modifiers: modifiers(mods),
            grid: self.grid,
            x,
            y,
            primary,
        });
    }

    pub(super) fn keys(&self, root: Div, cx: &Context<'_, Self>) -> Div {
        root.track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, window, cx| {
                if this.master.open && e.keystroke.key == "tab" {
                    window.focus(&this.focus, cx);
                    cx.stop_propagation();
                    return;
                }
                this.keyboard(
                    &e.keystroke,
                    if e.is_held { Kind::Repeat } else { Kind::Press },
                    cx,
                );
            }))
            .on_key_up(cx.listener(|this, e: &gpui::KeyUpEvent, _, cx| {
                this.keyboard(&e.keystroke, Kind::Release, cx);
            }))
    }
    pub(super) fn interactive(&self, root: Div, cx: &Context<'_, Self>) -> Div {
        let mut root = self
            .keys(root, cx)
            .on_mouse_move(cx.listener(|this, e: &gpui::MouseMoveEvent, w, cx| {
                let kind = e
                    .pressed_button
                    .and_then(button)
                    .map_or(Mouse::Moved, Mouse::Drag);
                this.mouse(kind, e.position, e.modifiers, w, cx);
            }))
            .on_scroll(cx.listener(|this, e: &gpui::ScrollEvent, w, cx| {
                let delta = match e.delta {
                    ScrollDelta::Lines(p) => p.map(|v| v.clamp(-1., 1.)),
                    ScrollDelta::Pixels(p) => p.map(|v| f32::from(v) / crate::limits::LINE_HEIGHT),
                };
                this.scroll += delta;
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
                            w,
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
                           w: &mut Window,
                           cx: &mut Context<'_, Self>| {
                if this.pressed == Some(b) {
                    this.pressed = None;
                    this.mouse(Mouse::Up(id), e.position, e.modifiers, w, cx);
                }
            };
            root = root
                .on_mouse_down(
                    b,
                    cx.listener(move |this, e: &gpui::MouseDownEvent, w, cx| {
                        this.pressed = Some(b);
                        this.mouse(Mouse::Down(id), e.position, e.modifiers, w, cx);
                    }),
                )
                .on_mouse_up(b, cx.listener(up))
                .on_mouse_up_out(b, cx.listener(up));
        }
        root
    }

    fn commit(&mut self, text: &str, cx: &mut Context<'_, Self>) {
        self.marked.clear();
        if self.usage_detail.is_some() {
            return;
        }
        if self.menus.open() {
            self.menus.insert(text);
        } else if self.master.open {
            self.master.commit(text);
        } else if !text.is_empty() {
            self.send_input(WindowInput::Commit(text.to_owned()));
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
            if self.usage_detail.is_some() || self.master.open || self.menus.open() {
                self.commit(&text, cx);
            } else {
                self.send_input(WindowInput::Paste(text));
            }
        }
    }
    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.commit(text, cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        text.clone_into(&mut self.marked);
        cx.notify();
    }
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        w: &mut Window,
        _: &mut Context<'_, Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.master.open {
            return Some(bounds);
        }
        let mut cell = Grid::new(w).caret(&self.painted.borrow().as_ref()?.frame);
        cell.origin += bounds.origin;
        Some(cell)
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
                .generated_text
                .is_none()
        );
        k.modifiers.control = true;
        let shortcut = key(&k, Kind::Press).expect("shortcut");
        assert_eq!(shortcut.code, Code::Char('a').to_host());
        assert_eq!(shortcut.modifiers, Mods::CONTROL.to_host());
        assert!(shortcut.generated_text.is_none());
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
            key(&k, Kind::Repeat).expect("function").kind,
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
}
