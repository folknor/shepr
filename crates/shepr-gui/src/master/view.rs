use super::{Chat, Desktop, Event, State, markdown};
use crate::{
    sidebar::{dot, line, muted, title},
    terminal,
};
use gpui::{Context, Div, FontWeight, div, prelude::*, px, rgb};
use shepr_api::schema::master::{Action, AgentLink};
use shepr_protocol::AgentStatus;

fn status(state: State) -> AgentStatus {
    match state {
        State::Idle => AgentStatus::Idle,
        State::Working => AgentStatus::Working,
        State::Blocked => AgentStatus::Blocked,
    }
}

// A wait belongs to a send only when all three identifiers agree.
fn receipt(events: &[Event]) -> Option<(&serde_json::Value, &serde_json::Value)> {
    let [
        Event::Running {
            action: Action::Start { .. } | Action::Prompt { .. },
        },
        Event::Report { output: send, .. },
        Event::Running {
            action:
                Action::Wait {
                    machine,
                    pane_id,
                    submission,
                },
        },
        Event::Report { output: result, .. },
        ..,
    ] = events
    else {
        return None;
    };
    [send, result]
        .iter()
        .all(|v| {
            v["machine"] == *machine
                && v["pane_id"] == pane_id.to_string()
                && v["submission"] == *submission
        })
        .then_some((send, result))
}

impl Desktop {
    pub(crate) fn master_entry(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let style = self.layout.style;
        let state = self
            .master
            .chats
            .iter()
            .map(Chat::state)
            .max_by_key(|s| match s {
                State::Blocked => 2,
                State::Working => 1,
                State::Idle => 0,
            })
            .unwrap_or(State::Idle);
        line()
            .id("master")
            .h_full()
            .px_4()
            .cursor_pointer()
            .when(self.master.open, |d| d.bg(rgb(style.selected)))
            .hover(|s| s.bg(rgb(style.hover)))
            .child(dot(style, status(state)))
            .child(
                title("Master".into())
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(self.accent())),
            )
            .child(muted(style).child(if self.master.error.is_empty() {
                status(state).label()
            } else {
                "Offline"
            }))
            .on_click(cx.listener(|this, _, window, cx| {
                window.focus(&this.focus, cx);
                this.show_master(true, cx);
            }))
    }

    fn agent_link(&self, link: &AgentLink, i: usize, cx: &Context<'_, Self>) -> impl IntoElement {
        let target = self
            .display
            .nav
            .machines
            .iter()
            .find(|m| m.label == link.machine)
            .and_then(|m| m.target.clone());
        let link = link.clone();
        let pane = link.pane_id;
        div()
            .id(("agent", i))
            .px_2()
            .py_1()
            .rounded_md()
            .bg(rgb(0x203c43))
            .text_color(rgb(0x86e3cc))
            .child(format!(
                "{} on {}",
                if target.is_some() {
                    "Open pane"
                } else {
                    "Offline"
                },
                link.machine
            ))
            .when_some(target, |d, t| {
                d.cursor_pointer()
                    .hover(|s| s.bg(rgb(0x315660)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let navigation = this.master.navigate();
                        cx.notify();
                        let target = t.clone();
                        let check = link.clone();
                        let boot = target.boot_id().to_owned();
                        let machine = link.machine.clone();
                        cx.spawn(async move |this, cx| {
                            let valid = cx.background_executor()
                                .spawn(async move { live_link(&check, &boot) }).await;
                            let _result = this.update(cx, |this, cx| {
                                if !this.master.current_navigation(navigation) {
                                    return;
                                }
                                let current = this.display.nav.machines.iter()
                                    .find(|m| m.label == machine)
                                    .and_then(|m| m.target.as_ref());
                                if valid && current == Some(&target) {
                                    this.open_chat_pane(navigation, target, pane, cx);
                                    return;
                                }
                                let m = &mut this.master;
                                m.chats[m.active].warning =
                                    "Historical link. Could not verify the original agent on this connection.".into();
                                cx.notify();
                            });
                        }).detach();
                    }))
            })
    }

    fn action_row(
        &self,
        t: &Chat,
        i: usize,
        action: &Action,
        approval: bool,
        cx: &Context<'_, Self>,
    ) -> Div {
        let (label, prompt) = action.description();
        let style = self.chat_style();
        let next = t.events.get(i + 1);
        let pending = approval && next.is_none() && t.latest();
        let color = if pending {
            style.blocked
        } else {
            self.accent()
        };
        let mut row = div()
            .flex()
            .flex_col()
            .gap_1()
            .w_full()
            .when(prompt.is_some() || pending, |d| {
                d.border_l_2()
                    .border_color(rgb(color))
                    .pl_3()
                    .py_1()
                    .bg(rgb(style.chrome))
            })
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(color))
                    .child(format!(
                        "{}{}",
                        if approval {
                            "Approval   "
                        } else if next.is_none() && t.latest() {
                            "Running   "
                        } else {
                            ""
                        },
                        label
                    )),
            )
            .when_some(prompt, |d, text| d.child(text.to_owned()));
        if pending && !t.pending && self.master.error.is_empty() {
            if let Action::Layout {
                tool:
                    shepr_api::schema::master::LayoutTool::Apply { edits, .. }
                    | shepr_api::schema::master::LayoutTool::Check { edits, .. },
            } = action
            {
                for edit in edits {
                    row = row.child(format!("- {}\n+ {}", edit.find, edit.replace));
                }
            }
            let mut buttons = line();
            for (name, approve) in [("Approve", true), ("Deny", false)] {
                let id = t.id.clone();
                let revision = t.end;
                buttons = buttons.child(
                    div()
                        .id(name)
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(if approve { 0x275c53 } else { 0x394655 }))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(0x49657a)))
                        .child(name)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let m = &mut this.master;
                            if m.decide(&id, revision, approve) {
                                cx.notify();
                            }
                        })),
                );
            }
            row = row.child(buttons);
        }
        if let Some(Event::Report { output, started }) = next {
            let expanded = t.expanded.contains(&i);
            let pair = receipt(&t.events[i..]);
            let outcome = pair.map_or(output, |(_, r)| r);
            let result = outcome["outcome"]
                .as_str()
                .unwrap_or(if output.get("error").is_some() {
                    "failed"
                } else {
                    "Report"
                });
            if matches!(action, Action::Prompt { .. })
                && result != "accepted"
                && output["agent"] == "codex"
            {
                row = row.child(muted(style).child("Receipt unknown. Codex may pick up queued text later, even on resume. Do not resend."));
            }
            row = row.child(
                line()
                    .flex_wrap()
                    .when_some(started.as_ref(), |d, l| d.child(self.agent_link(l, i, cx)))
                    .child(
                        muted(style)
                            .id(("report", i))
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgb(style.text)))
                            .child(format!(
                                "{result}   {}",
                                if expanded { "Hide details" } else { "Details" }
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let m = &mut this.master;
                                let set = &mut m.chats[m.active].expanded;
                                if !set.remove(&i) {
                                    set.insert(i);
                                }
                                cx.notify();
                            })),
                    ),
            );
            if expanded {
                row = row.child(muted(style).child(format!("{output:#}")));
                if let Some((_, r)) = pair {
                    row = row.child(muted(style).child(format!("{r:#}")));
                }
            }
        }
        row
    }

    fn transcript(&self, t: &Chat, cx: &Context<'_, Self>) -> impl IntoElement {
        let style = self.chat_style();
        let mut list = div()
            .id("messages")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&t.scroll)
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .px_5()
            .py_4();
        let start = t.end - t.events.len();
        if start > 0 {
            list = list.child(
                muted(style)
                    .id("older")
                    .cursor_pointer()
                    .child("Earlier messages")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let m = &mut this.master;
                        m.chats[m.active].before = Some(start);
                        m.select(m.active);
                        cx.notify();
                    })),
            );
        }
        if t.before.is_some() {
            list = list.child(
                div()
                    .id("latest")
                    .cursor_pointer()
                    .child("Back to latest")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let m = &mut this.master;
                        m.chats[m.active].before = None;
                        m.select(m.active);
                        cx.notify();
                    })),
            );
        }
        if t.events.is_empty() && !t.pending && t.summary.is_none() {
            list = list
                .child(
                    div()
                        .mt_8()
                        .text_size(px(22.))
                        .child("What should we work on?"),
                )
                .child(
                    muted(style).child("Name a project, a machine and a task to start an agent."),
                );
        }
        let block = || div().flex_none().w_full().max_w(px(840.));
        for (i, event) in t.events.iter().enumerate() {
            let body = match event {
                Event::Owner { text } => div().flex().justify_end().w_full().child(
                    div()
                        .max_w(gpui::relative(0.9))
                        .rounded_lg()
                        .px_3()
                        .py_2()
                        .bg(rgb(0x273d55))
                        .child(text.clone()),
                ),
                Event::Answer { text } => markdown::answer(
                    t.answers
                        .borrow_mut()
                        .entry(t.end - t.events.len() + i)
                        .or_insert_with(|| markdown::parse(text)),
                    self.accent(),
                ),
                Event::Approval { .. }
                    if matches!(t.events.get(i + 1), Some(Event::Running { .. })) =>
                {
                    continue;
                }
                Event::Approval { .. } if i + 1 == t.events.len() && t.latest() => continue,
                Event::Approval { action } => self.action_row(t, i, action, true, cx),
                Event::Running {
                    action: Action::Wait { .. },
                } if i >= 2 && receipt(&t.events[i - 2..]).is_some() => continue,
                Event::Running { action } => self.action_row(t, i, action, false, cx),
                Event::Denied => muted(style).child("Denied"),
                Event::Fault { message } => {
                    div().text_color(rgb(style.blocked)).child(message.clone())
                }
                Event::Report { .. } => continue,
            };
            list = list.child(block().child(body));
        }
        if !t.stream.is_empty() {
            list = list
                .child(block().child(markdown::answer(&markdown::parse(&t.stream), self.accent())));
        }
        if t.latest() && t.state() == State::Working {
            list = list.child(
                block().child(muted(style).text_color(rgb(style.working)).child(
                    if t.stream.is_empty() {
                        "Working..."
                    } else {
                        "Writing..."
                    },
                )),
            );
        }
        list
    }

    fn reviewing(&self) -> bool {
        self.master
            .chats
            .get(self.master.active)
            .is_some_and(|t| t.latest() && matches!(t.events.last(), Some(Event::Approval { .. })))
    }

    fn chat_style(&self) -> shepr_layout::Style {
        if self.reviewing() {
            shepr_layout::Style::default()
        } else {
            self.layout.style
        }
    }

    // The parent slot is clipped to Lua geometry. Defer this layer so
    // review gets the entire window, above diagnostics. A login dialog
    // replaces the window tree before the chat is even constructed.
    pub(crate) fn chat(&self, cx: &Context<'_, Self>) -> Div {
        let chat = self.conversation(cx);
        if !self.reviewing() {
            return chat;
        }
        let size = self.live.viewport;
        div().child(gpui::deferred(
            gpui::anchored()
                .position(gpui::point(px(0.), px(0.)))
                .child(
                    chat.w(size.width)
                        .h(size.height)
                        .occlude()
                        .text_color(rgb(0xdce5ef)),
                ),
        ))
    }

    fn conversation(&self, cx: &Context<'_, Self>) -> Div {
        let m = &self.master;
        let style = self.chat_style();
        let mut tabs = div()
            .id("conversations")
            .flex()
            .flex_1()
            .min_w_0()
            .overflow_x_scroll()
            .track_scroll(&m.tabs);
        for (i, t) in m.chats.iter().enumerate() {
            let label = if t.label.is_empty() {
                format!("Chat {}", i + 1)
            } else {
                t.label.clone()
            };
            tabs = tabs.child(
                line()
                    .id(("chat", i))
                    .flex_none()
                    .w(px(174.))
                    .h(px(38.))
                    .px_3()
                    .cursor_pointer()
                    .when(m.active == i, |d| {
                        d.bg(rgb(style.selected))
                            .border_b_2()
                            .border_color(rgb(self.accent()))
                    })
                    .hover(|s| s.bg(rgb(style.hover)))
                    .child(dot(style, status(t.state())))
                    .child(title(label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.master.select(i);
                        this.marked.clear();
                        cx.notify();
                    })),
            );
        }
        let bar = line()
            .flex_none()
            .bg(rgb(style.chrome))
            .child(tabs)
            .child(
                div()
                    .id("new")
                    .px_2()
                    .cursor_pointer()
                    .text_color(rgb(self.accent()))
                    .child("+ New")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.master.add();
                        this.marked.clear();
                        cx.notify();
                    })),
            )
            .child(
                muted(style)
                    .id("back")
                    .px_2()
                    .cursor_pointer()
                    .child("Panes")
                    .on_click(cx.listener(|this, _, _, cx| this.show_master(false, cx))),
            );
        let mut root = self
            .keys(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .bg(rgb(terminal::BACKGROUND))
                    .text_size(px(15.))
                    .line_height(px(22.)),
                cx,
            )
            .child(bar);
        if !m.error.is_empty() {
            root = root.child(div().text_color(rgb(style.blocked)).child(m.error.clone()));
        }
        let Some(t) = m.chats.get(m.active) else {
            return root;
        };
        if !t.warning.is_empty() {
            root = root.child(
                div()
                    .text_color(rgb(style.blocked))
                    .child(t.warning.clone()),
            );
        }
        if self.reviewing()
            && let Some(opening) = &self.opening
        {
            root = root.child(
                div()
                    .text_color(rgb(style.blocked))
                    .child(if opening.failed {
                        "Could not reach the pane. Check the connection and try again."
                    } else {
                        "Opening pane..."
                    }),
            );
        }
        if let Some(Event::Approval { action }) = t.events.last()
            && t.latest()
        {
            root = root.child(self.transcript(t, cx)).child(
                div()
                    .id(("review", t.end))
                    .flex_none()
                    .w_full()
                    .max_h(self.live.viewport.height * 0.50)
                    .overflow_y_scroll()
                    .px_5()
                    .py_3()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(840.))
                            .flex_none()
                            .child(self.action_row(t, t.events.len() - 1, action, true, cx)),
                    ),
            );
        } else {
            root = root.child(self.transcript(t, cx));
        }
        let entity = cx.entity();
        let focus = self.focus.clone();
        let empty = t.draft.is_empty() && self.marked.is_empty();
        // Keep a final line for the caret even after a trailing newline.
        let text = if empty && self.reviewing() {
            "Reply yes or ja to approve, no or nei to deny".to_owned()
        } else if empty {
            "Message the master...".to_owned()
        } else {
            format!(
                "{}{}{} ",
                &t.draft[..t.caret],
                self.marked,
                &t.draft[t.caret..]
            )
        };
        let text = gpui::StyledText::new(text);
        let layout = text.layout().clone();
        let hit = layout.clone();
        let caret = t.caret + self.marked.len();
        let scroll = t.editor.clone();
        let painted = std::rc::Rc::clone(&t.painted_approval);
        let approval = self.reviewing().then_some(t.end);
        let editor = div()
            .id("draft")
            .track_scroll(&scroll)
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                    if this.marked.is_empty() {
                        let index = hit
                            .index_for_position(e.position)
                            .unwrap_or_else(std::convert::identity);
                        let m = &mut this.master;
                        let chat = &mut m.chats[m.active];
                        chat.caret = super::repair_caret(&chat.draft, index.min(chat.draft.len()));
                        cx.notify();
                    }
                }),
            )
            .cursor(gpui::CursorStyle::IBeam)
            .relative()
            .flex_1()
            .min_w_0()
            .max_h(px(132.))
            .overflow_y_scroll()
            .when(empty, |d| d.text_color(rgb(style.muted)))
            .child(text)
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        painted.set(approval);
                        let mut input = bounds;
                        if let Some(pos) = layout.position_for_index(caret) {
                            input =
                                gpui::Bounds::new(pos, gpui::size(px(2.), layout.line_height()));
                            window.paint_quad(gpui::fill(input, rgb(0x89d7ff)));
                            let view = scroll.bounds();
                            let dy = (view.top() - input.top()).max(px(0.))
                                - (input.bottom() - view.bottom()).max(px(0.));
                            let offset = scroll.offset();
                            let y = (offset.y + dy).clamp(-scroll.max_offset().y, px(0.));
                            if y != offset.y && view.size.height >= input.size.height {
                                scroll.set_offset(gpui::point(offset.x, y));
                                window.on_next_frame(|w, _| w.refresh());
                            }
                        }
                        window.handle_input(
                            &focus,
                            gpui::ElementInputHandler::new(input, entity),
                            cx,
                        );
                    },
                )
                .absolute()
                .size_full(),
            );
        let ready = m.error.is_empty()
            && t.submitted.is_none()
            && t.latest()
            && t.state() != State::Working
            && !t.draft.trim().is_empty();
        if t.submitted.is_some() && !t.pending {
            root = root.child(
                div()
                    .id("restore")
                    .cursor_pointer()
                    .child("Restore a copy to draft")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let m = &mut this.master;
                        m.chats[m.active].recover();
                        cx.notify();
                    })),
            );
        }
        root.child(
            div()
                .flex_none()
                .px_5()
                .pb_3()
                .child(
                    line()
                        .rounded_lg()
                        .p_3()
                        .border_1()
                        .border_color(rgb(0x669bd4))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                window.focus(&this.focus, cx);
                                cx.notify();
                            }),
                        )
                        .bg(rgb(style.chrome))
                        .child(editor)
                        .child(
                            div()
                                .id("send")
                                .px_3()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(style.selected))
                                .when(ready, |d| {
                                    d.cursor_pointer()
                                        .bg(rgb(0x305d91))
                                        .hover(|s| s.bg(rgb(0x4071ae)))
                                })
                                .child("Send")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.master.send();
                                    cx.notify();
                                })),
                        ),
                )
                .child(muted(style).mt_1().child(if !m.error.is_empty() {
                    "Master unavailable. You can keep typing here."
                } else if t.state() == State::Working {
                    "Master is working. You can draft the next message."
                } else if t.before.is_some() {
                    "History only. Back to latest to send."
                } else {
                    "Enter to send    Shift+Enter for a new line    Esc for panes"
                })),
        )
    }
}

fn same_agent(link: &AgentLink, boot: &str, row: &serde_json::Value) -> bool {
    !boot.is_empty()
        && row["boot_id"] == boot
        && row["machine"] == link.machine
        && row["pane_id"] == link.pane_id.to_string()
        && row["origin"] == link.submission
        && !link.submission.is_empty()
        && row["outcome"] != "failed"
        && row.get("error").is_none()
}

fn live_link(link: &AgentLink, boot: &str) -> bool {
    let Ok(executable) = shepr_platform::launch_executable() else {
        return false;
    };
    let Some(parent) = executable.parent() else {
        return false;
    };
    let Ok(output) = shepr_platform::child_command(parent.join("shepr"), parent)
        .args([
            "drive",
            "read",
            "--",
            &link.machine,
            &link.pane_id.to_string(),
        ])
        .output()
    else {
        return false;
    };
    output.status.success()
        && serde_json::from_slice(&output.stdout).is_ok_and(|row| same_agent(link, boot, &row))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replaced_or_removed_agents_are_historical() {
        let link = AgentLink {
            machine: "desk".into(),
            pane_id: "w2:p1".parse().expect("pane"),
            submission: "original".into(),
        };
        for (origin, valid) in [
            (Some("original"), true),
            (Some("other"), false),
            (None, false),
        ] {
            let row = serde_json::json!({"machine":"desk","pane_id":"w2:p1","origin":origin,"boot_id":"first"});
            assert_eq!(same_agent(&link, "first", &row), valid);
            assert!(!same_agent(&link, "second", &row));
        }
        assert!(!same_agent(
            &link,
            "first",
            &serde_json::json!({"error":"no pane"})
        ));
    }
}
