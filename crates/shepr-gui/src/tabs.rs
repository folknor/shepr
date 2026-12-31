//! Selection and order are the presented endpoint's own workspace projection.
//! Dropping on a tab moves the dragged workspace to that tab's position.
use crate::{
    Action, Desktop,
    sidebar::{Space, dot, title},
};
use gpui::{Context, Div, ScrollHandle, Window, div, prelude::*, px, rgb};
use shepr_client::{LocationTarget, WindowAction, WindowTarget};
use shepr_protocol::{
    WorkspaceId,
    command::{EndpointAppCommand, WorkspaceMoveParams},
};

#[derive(Default)]
pub(super) struct Strip {
    scroll: ScrollHandle,
    shown: Option<(WindowTarget, WorkspaceId, usize, gpui::Pixels, usize)>,
}

#[derive(Clone)]
struct Drag {
    target: WindowTarget,
    id: WorkspaceId,
    name: String,
    family: gpui::SharedString,
    size: gpui::Pixels,
}

impl Render for Drag {
    fn render(&mut self, _: &mut Window, _: &mut Context<'_, Self>) -> impl IntoElement {
        div()
            .font_family(self.family.clone())
            .text_size(self.size)
            .px_2()
            .py_1()
            .bg(rgb(0x334253))
            .text_color(rgb(crate::terminal::FOREGROUND))
            .max_w(px(196.))
            .truncate()
            .child(self.name.clone())
    }
}

impl Desktop {
    pub(super) fn tabs(&mut self, width: gpui::Pixels, cx: &Context<'_, Self>) -> Div {
        let root = div()
            .size_full()
            .flex()
            .items_center()
            .overflow_hidden()
            .text_size(px(self.layout.style.font.into()))
            .bg(rgb(self.layout.style.chrome));
        let Some(machine) = self.display.nav.machines.iter().find(|m| m.selected) else {
            return root;
        };
        let Some(target) = machine.target.as_ref() else {
            return root;
        };
        let mut strip = div()
            .id("tabs")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .overflow_x_scroll()
            .track_scroll(&self.strip.scroll);
        // Resizing the rail and adding a duplicate name can both push the
        // selected tab out of view without changing its position in the list.
        let mut wide = 0;
        for (i, w) in machine.spaces.iter().enumerate() {
            wide += usize::from(w.directory.is_some());
            if w.focused {
                let shown = (target.clone(), w.id, i, width, wide);
                if self.strip.shown.as_ref() != Some(&shown) {
                    self.strip.scroll.scroll_to_item(i);
                    self.strip.shown = Some(shown);
                }
            }
            strip = strip.child(self.tab(target, w, cx));
        }
        let target = target.clone();
        let add = target.clone();
        let gap = div()
            .id("tab-gap")
            // Wrap the hint out of sight when it cannot fit beside a
            // tab-sized grip. Both children remain part of the click target.
            .flex()
            .flex_wrap()
            .overflow_hidden()
            .when_some(self.speech_hint(), |gap, hint| {
                gap.child(div().flex_grow(1.).min_w(px(38.)).h_full())
                    .child(
                        crate::sidebar::muted(self.layout.style)
                            .flex_none()
                            .h_full()
                            .flex()
                            .items_center()
                            .pr_2()
                            .whitespace_nowrap()
                            .child(hint),
                    )
            })
            .flex_1()
            .min_w_0()
            .h_full()
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    this.add_workspace(&add, cx);
                }
            }));
        root.child(strip.child(gap))
            .child(self.command_launcher(cx))
            .child(
                div()
                    .id("add-tab")
                    .role(gpui::Role::Button)
                    .aria_label("+")
                    .flex_none()
                    .w(px(38.))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(self.settings.ui(21.))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(self.layout.style.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.add_workspace(&target, cx);
                    }))
                    .child("+"),
            )
    }

    pub(crate) fn add_workspace(&mut self, target: &WindowTarget, cx: &mut Context<'_, Self>) {
        self.show_master(false, cx);
        let _result = self
            .actions
            .send(Action::Dispatch(WindowAction::NewWorkspace(target.clone())));
    }

    fn tab(&self, target: &WindowTarget, w: &Space, cx: &Context<'_, Self>) -> impl IntoElement {
        let id = w.id;
        let selected = w.focused;
        let context_target = target.clone();
        let click = target.clone();
        let close = target.clone();
        let hint = format!(
            "{}  {}\nDouble-click to rename, drag to reorder",
            w.name,
            w.directory.as_deref().unwrap_or_default()
        );
        div()
            .id(("tab", id.number()))
            .role(gpui::Role::Tab)
            .aria_label(w.name.clone())
            .aria_selected(selected)
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    this.workspace_menu(context_target.clone(), id, cx);
                }),
            )
            .when(!self.popup_open(), |d| {
                d.tooltip(move |_, cx| cx.new(|_| crate::sidebar::Hint(hint.clone())).into())
            })
            .flex_none()
            .h_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .w(self.settings.ui(if w.directory.is_some() {
                238.
            } else if selected {
                176.
            } else {
                142.
            }))
            .border_b_2()
            .border_color(rgb(self.layout.style.selected))
            .cursor_pointer()
            .when(selected, |d| {
                d.bg(rgb(crate::terminal::BACKGROUND))
                    .border_color(rgb(self.accent()))
            })
            .hover(|s| s.bg(rgb(self.layout.style.selected)))
            .child(title(w.name.clone()))
            .when_some(w.state, |d, s| d.child(dot(self.layout.style, s)))
            .when_some(w.agent, |d, label| {
                d.child(
                    crate::sidebar::muted(self.layout.style)
                        .flex_none()
                        .child(label),
                )
            })
            .when(selected, |d| {
                d.child(
                    div()
                        .id("close")
                        .role(gpui::Role::Button)
                        .aria_label("Close workspace")
                        .flex_none()
                        .px_1()
                        .text_color(rgb(self.layout.style.muted))
                        .hover(|s| s.text_color(rgb(self.layout.style.blocked)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.show_master(false, cx);
                            let _result =
                                this.actions
                                    .send(Action::Dispatch(WindowAction::CloseWorkspace(
                                        close.clone(),
                                        id,
                                    )));
                        }))
                        .child("\u{00d7}"),
                )
            })
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                this.show_master(false, cx);
                let action = if event.click_count() == 2 {
                    WindowAction::RenameWorkspace(click.clone(), id)
                } else {
                    WindowAction::Navigate(click.clone(), LocationTarget::Workspace(id))
                };
                let _result = this.actions.send(Action::Dispatch(action));
            }))
            .map(|tab| self.reorderable(tab, target, w, cx))
    }

    /// Lets a tab or a sidebar row of a workspace be dragged onto another of
    /// the same machine, which gives it that place.
    pub(crate) fn reorderable(
        &self,
        row: gpui::Stateful<Div>,
        target: &WindowTarget,
        w: &Space,
        cx: &Context<'_, Self>,
    ) -> gpui::Stateful<Div> {
        let id = w.id;
        let target = target.clone();
        let drag = Drag {
            target: target.clone(),
            id,
            name: w.name.clone(),
            family: self.settings.body(),
            size: self.settings.ui(16.),
        };
        row.group(crate::sidebar::WORKSPACE)
            .on_drag(drag, |info, _, _, cx| cx.new(|_| info.clone()))
            .drag_over::<Drag>(|s, _, _, _| s.bg(rgb(0x405369)))
            .on_drop(cx.listener(move |this, drag: &Drag, _, _| {
                if target != drag.target {
                    return;
                }
                let mut machines = this.display.nav.machines.iter();
                let Some(machine) = machines.find(|m| m.target.as_ref() == Some(&target)) else {
                    return;
                };
                let order = machine.spaces.iter().map(|space| space.id);
                let Some(params) = tab_move(order, drag.id, id) else {
                    return;
                };
                let _result = this.actions.send(Action::Dispatch(WindowAction::Command(
                    target.clone(),
                    EndpointAppCommand::WorkspaceMove(params),
                )));
            }))
    }
}

// Another client can reorder tabs without changing the connection during a drag.
fn tab_move(
    mut order: impl Iterator<Item = WorkspaceId> + Clone,
    source: WorkspaceId,
    destination: WorkspaceId,
) -> Option<WorkspaceMoveParams> {
    let from = order.clone().position(|id| id == source)?;
    let to = order.position(|id| id == destination)?;
    if from == to {
        return None;
    }
    Some(WorkspaceMoveParams {
        workspace_id: source,
        before_workspace_id: if from < to {
            order.next()
        } else {
            Some(destination)
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drop_uses_current_order_and_requires_both_tabs() {
        let [a, b, c, d] = [1, 2, 3, 4].map(|n| WorkspaceId::from_number(n).expect("positive"));
        let before = |ids: [WorkspaceId; 4]| {
            tab_move(ids.into_iter(), a, c).map(|params| params.before_workspace_id)
        };
        assert_eq!(before([a, b, c, d]), Some(Some(d)));
        assert_eq!(before([b, c, d, a]), Some(Some(c)));
        assert_eq!(before([a, b, d, c]), Some(None));
        assert!(tab_move([b, c].into_iter(), a, c).is_none());
        assert!(tab_move([a, b].into_iter(), a, c).is_none());
    }
}
