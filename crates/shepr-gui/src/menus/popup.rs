//! Like Sheprd's pointer menus and herdr-app's position_popup, stay on
//! the parent surface. GPUI's anchored element measures before flipping.
//! A separate xdg_popup can leave the window and is absent from readback.
use super::*;
use gpui::{MouseDownEvent, MouseUpEvent, Pixels, Point, Window};
use shepr_client::{ClientEndpointId, LocationTarget, MachineState, WindowAction, WindowTarget};

struct Entry<'a> {
    label: &'a str,
    keys: &'a str,
    separator: bool,
    reason: Option<&'static str>,
}

struct Local {
    label: &'static str,
    keys: String,
    action: Option<Action>,
}

#[derive(Default)]
pub(super) struct Popup {
    pub(super) anchor: Option<Point<Pixels>>,
    local: Vec<Local>,
    selected: Option<usize>,
    right_down: bool,
}

fn select(rows: &[Entry<'_>], current: Option<usize>, key: &str) -> Option<usize> {
    if rows.is_empty() {
        return None;
    }
    let backwards = key == "up";
    let start = current.unwrap_or(if backwards { 0 } else { rows.len() - 1 });
    (1..=rows.len())
        .map(|step| (start + if backwards { rows.len() - step } else { step }) % rows.len())
        .find(|&i| {
            rows[i].reason.is_none()
                && (matches!(key, "up" | "down") || rows[i].label.to_lowercase().starts_with(key))
        })
        .or(current)
}

fn dragged(from: Point<Pixels>, to: Point<Pixels>) -> bool {
    (from.x - to.x).abs().max((from.y - to.y).abs()) >= px(5.)
}

impl Desktop {
    pub(crate) fn sidebar_menu(
        &mut self,
        endpoint: ClientEndpointId,
        target: Option<WindowTarget>,
        location: LocationTarget,
        state: Option<MachineState>,
        selected: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_settings(cx);
        self.show_master(false, cx);
        let mut local = Vec::new();
        let mut add = |label, keys, action| {
            local.push(Local {
                label,
                keys,
                action,
            });
        };
        if let Some(action) = state.and_then(MachineState::action) {
            let label = match state {
                Some(MachineState::NeedsLogin) => "Log in",
                Some(MachineState::Foreign(_)) => "Restart server",
                Some(MachineState::HostKey) => "Check host key",
                _ => "Connect",
            };
            add(
                label,
                String::new(),
                Some(Action::Machine(endpoint, action)),
            );
        } else {
            let label = match location {
                LocationTarget::Machine => "Go to machine",
                LocationTarget::Workspace(_) => "Go to workspace",
                LocationTarget::Pane(_) => "Go to agent",
            };
            add(
                label,
                String::new(),
                target
                    .clone()
                    .map(|t| Action::Dispatch(WindowAction::Navigate(t, location))),
            );
            if selected && let Some(target) = target {
                match location {
                    LocationTarget::Workspace(id) => return self.workspace_menu(target, id, cx),
                    LocationTarget::Pane(id) => {
                        let _result = self
                            .actions
                            .send(Action::Dispatch(WindowAction::PaneMenu(target, id)));
                        return;
                    }
                    LocationTarget::Machine => {
                        add(
                            "New workspace",
                            self.display.nav.bindings.as_deref().map_or_else(
                                String::new,
                                shepr_client::WindowCommand::new_workspace_keys,
                            ),
                            Some(Action::Dispatch(WindowAction::NewWorkspace(target.clone()))),
                        );
                        // Its only workspace has no row of its own to ask.
                        let mut machines = self.display.nav.machines.iter();
                        if let Some(m) = machines.find(|m| m.target.as_ref() == Some(&target))
                            && let [only] = m.spaces.as_slice()
                        {
                            for (label, action) in [
                                (
                                    "Rename workspace",
                                    WindowAction::RenameWorkspace(target.clone(), only.id),
                                ),
                                (
                                    "Close workspace",
                                    WindowAction::CloseWorkspace(target.clone(), only.id),
                                ),
                            ] {
                                add(label, String::new(), Some(Action::Dispatch(action)));
                            }
                        }
                    }
                }
            }
        }
        self.menus.popup.local = local;
        self.voice.leave_pane();
        cx.notify();
    }

    pub(super) fn context_destination(&self) -> Option<&WindowDestination> {
        self.display
            .surface
            .as_ref()
            .map(|s| &s.destination)
            .filter(|d| d.panel.as_ref().is_some_and(|p| p.is_context_menu()))
    }

    fn choose(&mut self, index: Option<usize>, cx: &mut Context<'_, Self>) {
        let action = if let Some(dest) = self.context_destination() {
            let Some(panel) = &dest.panel else { return };
            let button = match index {
                Some(i) => panel.rows.get(i).filter(|b| b.enabled),
                None => panel.buttons.first(),
            };
            button.map(|b| Action::Dispatch(b.press(dest.clone())))
        } else {
            let popup = &mut self.menus.popup;
            let action = index.and_then(|i| popup.local.get_mut(i)?.action.take());
            if index.is_some() && action.is_none() {
                return;
            }
            popup.local.clear();

            action
        };
        if let Some(action) = action {
            let _result = self.actions.send(action);
        }
        self.menus.popup.selected = None;
        cx.notify();
    }

    fn rows(&self) -> Vec<Entry<'_>> {
        if let Some(panel) = self.context_destination().and_then(|d| d.panel.as_ref()) {
            return panel
                .rows
                .iter()
                .map(|r| Entry {
                    label: &r.label,
                    keys: &r.detail,
                    separator: r.separator_before(),
                    reason: (!r.enabled).then_some("Zoom needs at least two panes"),
                })
                .collect();
        }
        self.menus
            .popup
            .local
            .iter()
            .map(|r| Entry {
                label: r.label,
                keys: &r.keys,
                separator: false,
                reason: r.action.is_none().then_some("The machine is offline"),
            })
            .collect()
    }

    pub(crate) fn popup_open(&self) -> bool {
        self.context_destination().is_some() || !self.menus.popup.local.is_empty()
    }

    pub(super) fn popup_key(
        &mut self,
        k: &Keystroke,
        kind: Kind,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if !self.popup_open() {
            return false;
        }
        if kind == Kind::Release {
            return true;
        }
        let current = self.menus.popup.selected;
        match k.key.as_str() {
            "escape" => self.choose(None, cx),
            "enter" | "return" if kind == Kind::Press => {
                if let Some(i) = current.or_else(|| select(&self.rows(), None, "down")) {
                    self.choose(Some(i), cx);
                }
            }
            key if matches!(key, "up" | "down") || key.len() == 1 => {
                self.menus.popup.selected = select(&self.rows(), current, key);
                cx.notify();
            }
            _ => {}
        }
        true
    }

    pub(crate) fn with_popups(
        &mut self,
        root: Div,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> Div {
        let root = root
            .capture_any_mouse_down(cx.listener(|this, e: &MouseDownEvent, _, _| {
                let popup = &mut this.menus.popup;
                popup.anchor = Some(e.position);
                popup.right_down = e.button == MouseButton::Right;
                popup.selected = None;
            }))
            .capture_any_mouse_up(cx.listener(|this, e: &MouseUpEvent, _, _| {
                if e.button == MouseButton::Right && !this.popup_open() {
                    this.menus.popup.right_down = false;
                }
            }));
        if !self.popup_open() {
            return root;
        }
        self.pressed = None;
        let style = self.layout.style;
        let popup = &self.menus.popup;
        let at = popup.anchor.unwrap_or_else(|| window.mouse_position());
        let rows = self.rows();
        let viewport = window.viewport_size();
        let measure = |text: &str| self.settings.measure(window, text, 13.);
        let width = rows
            .iter()
            .map(|row| {
                px(28.)
                    + measure(row.label)
                    + if row.keys.is_empty() {
                        px(0.)
                    } else {
                        measure(row.keys) + measure("  ").max(px(14.))
                    }
            })
            .max()
            .unwrap_or_default()
            .min(viewport.width);
        let mut card = div()
            .id("popup")
            .role(gpui::Role::Menu)
            .w(width)
            .max_h(viewport.height)
            .flex()
            .flex_col()
            .p(px(4.))
            .rounded_md()
            .shadow_lg()
            .bg(rgb(style.chrome))
            .border_1()
            .border_color(rgb(style.hover))
            .font_family(self.settings.body())
            .text_size(self.settings.ui(13.))
            .line_height(self.settings.ui(18.))
            .text_color(rgb(style.text))
            .overflow_y_scroll()
            .track_scroll(&self.menus.scroll)
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation());
        for (i, row) in rows.iter().enumerate() {
            let selected = popup.selected == Some(i);
            let item = div()
                .id(("popup-row", i))
                .role(gpui::Role::MenuItem)
                .aria_label(row.label.to_owned())
                .aria_disabled(row.reason.is_some())
                .aria_selected(selected)
                .h(self.settings.ui(24.))
                .flex()
                .items_center()
                .px(px(8.))
                .gap(px(12.))
                .rounded_sm()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(row.label.to_owned()),
                )
                .when(!row.keys.is_empty(), |d| {
                    d.child(
                        div()
                            .max_w(width * 0.65)
                            .truncate()
                            .opacity(0.76)
                            .child(row.keys.to_owned()),
                    )
                });
            let item = if let Some(reason) = row.reason {
                item.opacity(0.38)
                    .tooltip(move |_, cx| cx.new(|_| crate::sidebar::Hint(reason.into())).into())
            } else {
                item.cursor_pointer()
                    .when(selected, |d| {
                        d.bg(rgb(style.hover)).text_color(rgb(self.accent()))
                    })
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if this.menus.popup.selected != Some(i) {
                            this.menus.popup.selected = Some(i);
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseUpEvent, _, cx| {
                            if this.menus.popup.right_down && dragged(at, e.position) {
                                this.choose(Some(i), cx);
                            }
                        }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.choose(Some(i), cx)))
            };
            card = card.child(
                div()
                    .flex_none()
                    .when(row.separator, |d| {
                        d.mt(px(3.))
                            .pt(px(3.))
                            .border_t_1()
                            .border_color(rgb(style.hover))
                    })
                    .child(item),
            );
        }
        drop(rows);
        self.menus.reveal(self.menus.popup.selected);
        root.child(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_up(
                    MouseButton::Right,
                    cx.listener(|this, _, _, _| this.menus.popup.right_down = false),
                )
                .on_any_mouse_down(cx.listener(|this, _, _, cx| {
                    this.choose(None, cx);
                    cx.stop_propagation();
                }))
                .child(gpui::anchored().position(at).child(card)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_wraps_and_cycles_only_available_initials() {
        let rows = ["Split right", "Split down", "Zoom", "Send right-clicks"].map(|label| Entry {
            label,
            keys: "",
            separator: false,
            reason: (label == "Zoom").then_some("disabled"),
        });
        assert_eq!(select(&rows, None, "down"), Some(0));
        assert_eq!(select(&rows, None, "up"), Some(3));
        assert_eq!(select(&rows, Some(3), "up"), Some(1));
        assert_eq!(select(&rows, Some(1), "down"), Some(3));
        assert_eq!(select(&rows, Some(3), "s"), Some(0));
        assert_eq!(select(&rows, Some(0), "s"), Some(1));
        assert_eq!(select(&rows, None, "z"), None);
        assert_eq!(select(&[], None, "down"), None);
    }

    #[test]
    fn opening_release_ignores_small_pointer_jitter() {
        let origin = gpui::point(px(48.), px(80.));
        assert!(!dragged(origin, origin));
        assert!(!dragged(origin, gpui::point(px(51.), px(79.))));
        assert!(dragged(origin, gpui::point(px(48.), px(70.))));
    }
}
