use super::selection::Document;
use super::{Chat, Desktop, Event, State, markdown};
use crate::{
    sidebar::{dot, line, muted, title},
    terminal,
};
use gpui::{Context, Div, FontWeight, div, prelude::*, px, rgb};
use shepr_api::schema::master::{Action, AgentLink};
use shepr_protocol::AgentStatus;

fn local_time(seconds: u64) -> Option<jiff::Zoned> {
    Some(
        jiff::Timestamp::from_second(seconds.try_into().ok()?)
            .ok()?
            .to_zoned(jiff::tz::TimeZone::system()),
    )
}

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
        let state = self.master.chat.state();
        line()
            .id("master")
            .role(gpui::Role::Button)
            .aria_label("Master")
            .aria_selected(self.master.open)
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
        let label = format!(
            "{} on {}",
            if target.is_some() {
                "Open pane"
            } else {
                "Offline"
            },
            link.machine
        );
        div()
            .id(("agent", i))
            .px_2()
            .py_1()
            .rounded_md()
            .bg(rgb(0x203c43))
            .text_color(rgb(0x86e3cc))
            .role(gpui::Role::Button).aria_label(label.clone())
            .aria_disabled(target.is_none()).child(label)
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
                                m.chat.warning =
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
        doc: &mut Document,
        cx: &Context<'_, Self>,
    ) -> Div {
        let event = t.end - t.events.len() + i;
        let (label, prompt) = action.description();
        let style = self.chat_style();
        let next = t.events.get(i + 1);
        let previous = i.checked_sub(1).and_then(|n| t.events.get(n));
        let decision = if approval && matches!(next, Some(Event::Denied)) {
            "Denied"
        } else if !approval && matches!(previous, Some(Event::Approval { .. })) {
            "Approved"
        } else if approval {
            "Proposal"
        } else if next.is_none() && t.latest() {
            "Running"
        } else {
            ""
        };
        let mut row = div()
            .flex()
            .flex_col()
            .gap_1()
            .w_full()
            .when(prompt.is_some() || !decision.is_empty(), |d| {
                d.border_l_2()
                    .border_color(rgb(self.accent()))
                    .pl_3()
                    .py_1()
                    .bg(rgb(style.chrome))
            })
            .when(!decision.is_empty(), |d| {
                d.child(div().text_color(rgb(self.accent())).child(decision))
            })
            .child(doc.plain(event, label, &t.selection))
            .when_some(prompt, |d, text| {
                d.child(doc.plain(event, text.to_owned(), &t.selection))
            });
        if !approval
            && matches!(next, Some(Event::Answer { .. }))
            && matches!(
                action,
                Action::Publish { .. }
                    | Action::Deployment {
                        operation: shepr_api::schema::master::DeployOperation::Logs,
                        ..
                    }
            )
        {
            let revision = t.end - t.events.len() + i + 1;
            let id = t.id.clone();
            let visible = t.private_output.as_ref().filter(|(r, _)| *r == revision);
            let hide = visible.is_some();
            row = row.child(
                div()
                    .id(("private-output", revision))
                    .cursor_pointer()
                    .text_color(rgb(self.accent()))
                    .hover(|s| s.text_color(rgb(style.text)))
                    .child(if hide {
                        "Hide private output"
                    } else {
                        "Show private output"
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let m = &mut this.master;
                        let chat = &mut m.chat;
                        if chat.id != id {
                            return;
                        }
                        if hide {
                            chat.private_output = None;
                        } else {
                            chat.private_output = Some((revision, "Reading...".into()));
                            let key = id.clone();
                            let id_for_update = id.clone();
                            cx.spawn(async move |this, cx| {
                                let text = cx
                                    .background_executor()
                                    .spawn(async move { private_tail(&key, revision) })
                                    .await;
                                let _result = this.update(cx, |this, cx| {
                                    let m = &mut this.master;
                                    let chat = &mut m.chat;
                                    if chat.id == id_for_update
                                        && let Some((r, body)) = &mut chat.private_output
                                        && *r == revision
                                    {
                                        *body = text;
                                        cx.notify();
                                    }
                                });
                            })
                            .detach();
                        }
                        cx.notify();
                    })),
            );
            if let Some((_, text)) = visible {
                row = row
                    .child(
                        div().text_color(rgb(style.working)).child(
                            "Private output. Not shared with Master or kept in chat history.",
                        ),
                    )
                    .child(div().bg(rgb(style.chrome)).p_2().child(text.clone()));
            }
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
            let label = format!(
                "{result}   {}",
                if expanded { "Hide details" } else { "Details" }
            );
            row = row.child(
                line()
                    .flex_wrap()
                    .when_some(started.as_ref(), |d, l| d.child(self.agent_link(l, i, cx)))
                    .child(
                        muted(style)
                            .id(("report", i))
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgb(style.text)))
                            .role(gpui::Role::Button)
                            .aria_label(label.clone())
                            .child(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let m = &mut this.master;
                                let set = &mut m.chat.expanded;
                                if !set.remove(&i) {
                                    set.insert(i);
                                }
                                cx.notify();
                            })),
                    ),
            );
            if expanded {
                row = row.child(muted(style).child(doc.plain(
                    event,
                    format!("{output:#}"),
                    &t.selection,
                )));
                if let Some((_, r)) = pair {
                    row = row.child(muted(style).child(doc.plain(
                        event,
                        format!("{r:#}"),
                        &t.selection,
                    )));
                }
            }
        }
        row
    }

    fn transcript(&self, t: &Chat, cx: &Context<'_, Self>) -> impl IntoElement {
        let style = self.chat_style();
        let mut doc = Document::default();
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
                    .role(gpui::Role::Button)
                    .aria_label("Earlier messages")
                    .cursor_pointer()
                    .child("Earlier messages")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let m = &mut this.master;
                        m.chat.before = Some(start);
                        m.refresh();
                        cx.notify();
                    })),
            );
        }
        if t.before.is_some() {
            list = list.child(
                div()
                    .id("latest")
                    .role(gpui::Role::Button)
                    .aria_label("Back to latest")
                    .cursor_pointer()
                    .child("Back to latest")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let m = &mut this.master;
                        m.chat.before = None;
                        m.refresh();
                        cx.notify();
                    })),
            );
        }
        if t.events.is_empty() && !t.pending && t.latest() && t.summary.is_some() {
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
        let latest = t
            .events
            .iter()
            .rposition(|e| matches!(e, Event::Answer { .. }));
        for (i, event) in t.events.iter().enumerate() {
            let body =
                match event {
                    Event::NewSession | Event::Recovered => {
                        let time = t
                            .times
                            .get(i)
                            .copied()
                            .flatten()
                            .and_then(local_time)
                            .map_or_else(String::new, |t| t.strftime("%H:%M").to_string());
                        let label = if matches!(event, Event::Recovered) {
                            "Claude could not resume. Starting a new session with a short recap."
                        } else {
                            "New session"
                        };
                        muted(style)
                            .border_t_1()
                            .border_color(rgb(style.muted))
                            .child(format!("{label}   {time}"))
                    }
                    Event::Compacted => muted(style).child("Claude compacted the conversation."),
                    Event::Owner { text } => div().flex().justify_end().w_full().child(
                        div()
                            .max_w(gpui::relative(0.9))
                            .rounded_lg()
                            .px_3()
                            .py_2()
                            .bg(rgb(0x273d55))
                            .child(doc.plain(start + i, text.clone(), &t.selection)),
                    ),
                    Event::Answer { text } => markdown::answer(
                        t.answers
                            .borrow_mut()
                            .entry(t.end - t.events.len() + i)
                            .or_insert_with(|| markdown::parse(text)),
                        self.accent(),
                        &mut doc,
                        start + i,
                        &t.selection,
                    ),
                    Event::Approval { .. }
                        if matches!(t.events.get(i + 1), Some(Event::Running { .. })) =>
                    {
                        continue;
                    }
                    Event::Approval { .. } if i + 1 == t.events.len() && t.latest() => continue,
                    Event::Approval { action } => self.action_row(t, i, action, true, &mut doc, cx),
                    Event::Running {
                        action: Action::Wait { .. },
                    } if i >= 2 && receipt(&t.events[i - 2..]).is_some() => continue,
                    Event::Running { action } => self.action_row(t, i, action, false, &mut doc, cx),
                    Event::Denied if i > 0 => continue,
                    Event::Denied => muted(style).child("Denied"),
                    Event::Fault { message } => div()
                        .text_color(rgb(style.blocked))
                        .child(doc.plain(start + i, message.clone(), &t.selection)),
                    Event::Held { .. } | Event::Continued | Event::Report { .. } => continue,
                };
            let mut message = block().group("message").child(body);
            if let Some(time) = t.times.get(i).copied().flatten().and_then(local_time) {
                let short = time.strftime("%H:%M").to_string();
                let full = time.strftime("%Y-%m-%d %H:%M:%S %:z").to_string();
                message = message.child(
                    div()
                        .flex()
                        .when(matches!(event, Event::Owner { .. }), Div::justify_end)
                        .child(
                            muted(style)
                                .id(("time", start + i))
                                .text_size(px(11.))
                                .line_height(px(15.))
                                .when(latest != Some(i), |d| {
                                    d.opacity(0.).group_hover("message", |s| s.opacity(1.))
                                })
                                .tooltip(move |_, cx| {
                                    cx.new(|_| crate::sidebar::Hint(full.clone())).into()
                                })
                                .child(short),
                        ),
                );
            }
            list = list.child(message);
        }
        if !t.stream.is_empty() {
            list = list.child(block().child(markdown::answer(
                &markdown::parse(&t.stream),
                self.accent(),
                &mut doc,
                t.end,
                &t.selection,
            )));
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
        doc.bind(list, cx)
    }

    pub(crate) fn reviewing(&self) -> bool {
        let t = &self.master.chat;
        t.latest() && matches!(t.events.last(), Some(Event::Approval { .. }))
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
    pub(crate) fn chat(
        &self,
        origin: gpui::Point<gpui::Pixels>,
        _tabs: bool,
        size: crate::layout::Viewport,
        cx: &Context<'_, Self>,
    ) -> Div {
        let chat = self.conversation(size, cx);
        if !self.reviewing() {
            return chat;
        }

        div().child(gpui::deferred(
            gpui::anchored().position(origin).child(
                chat.w(size.width)
                    .h(size.height)
                    .occlude()
                    .text_color(rgb(0xdce5ef)),
            ),
        ))
    }

    fn conversation(&self, size: crate::layout::Viewport, cx: &Context<'_, Self>) -> Div {
        let m = &self.master;
        let style = self.chat_style();
        let mut root = self.keys(
            div()
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(terminal::BACKGROUND))
                .text_size(px(15.))
                .line_height(px(22.)),
            cx,
        );
        if !m.error.is_empty() {
            root = root.child(div().text_color(rgb(style.blocked)).child(m.error.clone()));
        }
        let t = &m.chat;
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
        root = root.child(self.transcript(t, cx));
        if let Some(Event::Approval { action }) = t.events.last()
            && t.latest()
        {
            root = root.child(self.review(t, action, size, cx));
        }
        if m.runtime.expired && !t.pending && t.latest() {
            let revision = t.end;
            let cost = m.runtime.report.used.map_or_else(
                || "Reload size unknown".into(),
                |n| format!("May reload about {n} tokens"),
            );
            let mut bar = line()
                .flex_wrap()
                .px_5()
                .py_1()
                .child(muted(style).child(cost));
            for (id, new, label) in [
                ("continue-session", false, "Continue  Ctrl+1"),
                ("new-session", true, "New session  Ctrl+2"),
            ] {
                bar = bar.child(
                    div()
                        .id(id)
                        .role(gpui::Role::Button)
                        .aria_label(label)
                        .cursor_pointer()
                        .rounded_md()
                        .px_2()
                        .bg(rgb(style.selected))
                        .hover(|s| s.bg(rgb(style.hover)))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.master.runtime.expired {
                                this.master.choose_session(revision, new);
                            }
                            cx.notify();
                        })),
                );
            }
            if let Some(text) = &m.runtime.held {
                bar = bar.child(
                    muted(style)
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(format!("Waiting to send: {text}")),
                );
            }
            root = root.child(bar);
        }
        let entity = cx.entity();
        let focus = self.focus.clone();
        let empty = t.draft.is_empty() && self.marked.is_empty();
        // Keep a final line for the caret even after a trailing newline.
        let preview = self.voice.preview(&t.id).filter(|_| empty);
        let text = if let Some(words) = preview {
            words.to_owned()
        } else if empty && self.reviewing() {
            "Reply yes or no".to_owned()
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
        let editor_value = text.clone();
        let text = gpui::StyledText::new(text);
        let layout = text.layout().clone();
        let hit = layout.clone();
        let caret = t.caret + self.marked.len();
        // Interim words are a one-line placeholder, never editor input.
        // The real caret and scroll position stay untouched.
        let scroll = t.editor.clone();
        let showing_preview = preview.is_some();

        let editor = div()
            .id(if showing_preview { "preview" } else { "draft" })
            .role(gpui::Role::TextInput)
            .aria_label("Message")
            .aria_value(editor_value)
            .when_else(
                showing_preview,
                |d| {
                    d.overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_start()
                },
                |d| d.track_scroll(&scroll).overflow_y_scroll(),
            )
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                    if this.marked.is_empty() {
                        let index = hit
                            .index_for_position(e.position)
                            .unwrap_or_else(std::convert::identity);
                        let m = &mut this.master;
                        let chat = &mut m.chat;
                        chat.caret = super::repair_caret(&chat.draft, index.min(chat.draft.len()));
                        cx.notify();
                    }
                }),
            )
            .cursor(gpui::CursorStyle::IBeam)
            .relative()
            .flex_1()
            .min_w_0()
            .max_h(px(if self.reviewing() { 44. } else { 132. }))
            .when(empty, |d| d.text_color(rgb(style.muted)))
            .child(text)
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        let mut input = bounds;
                        if !showing_preview && let Some(pos) = layout.position_for_index(caret) {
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
        let ready = m.runtime.held.is_none()
            && m.error.is_empty()
            && (!self.reviewing() || t.review_page >= t.review_last.get())
            && t.submitted.is_none()
            && t.latest()
            && t.state() != State::Working
            && !t.draft.trim().is_empty();
        if t.submitted.is_some() && !t.pending {
            root = root.child(
                div()
                    .id("restore")
                    .role(gpui::Role::Button)
                    .aria_label("Restore a copy to draft")
                    .cursor_pointer()
                    .child("Restore a copy to draft")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let m = &mut this.master;
                        m.chat.recover();
                        cx.notify();
                    })),
            );
        }
        let mut footer = div().mt_1();
        let runtime = !m.runtime.directory.is_empty();
        if runtime {
            let report = &m.runtime.report;
            let mut parts = Vec::new();
            if let Some(model) = &report.model {
                parts.push(super::effort::name(model));
            }
            if let Some((level, _)) = &m.effort {
                parts.push(format!("{level} effort"));
            }
            let (context, mut detail) = super::session::context(report);
            parts.push(context);
            if let Some((_, source)) = &m.effort {
                detail.push_str(&format!("  {source}"));
            }
            let summary = parts.join(", ");
            let label = format!(
                "{summary}    {} folder",
                if m.show_folder { "Hide" } else { "Show" }
            );
            footer = footer.child(
                muted(style)
                    .id("master-runtime")
                    .tooltip(move |_, cx| cx.new(|_| crate::sidebar::Hint(detail.clone())).into())
                    .flex_none()
                    .cursor_pointer()
                    .hover(|s| s.text_color(rgb(style.text)))
                    .role(gpui::Role::Button)
                    .aria_label(label.clone())
                    .child(label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.master.show_folder = !this.master.show_folder;
                        cx.notify();
                    })),
            );
            if m.show_folder {
                footer = footer.child(muted(style).child(m.runtime.directory.clone()));
            }
        }
        let hint = if self.reviewing() {
            Some("Yes / ja or no / nei")
        } else if !m.error.is_empty() {
            Some("Master unavailable. You can keep typing here.")
        } else if t.state() == State::Working {
            Some("Master is working. You can draft the next message.")
        } else if t.before.is_some() {
            Some("History only. Back to latest to send.")
        } else if !runtime {
            Some("Enter to send    Shift+Enter for a new line    Esc for panes")
        } else {
            None
        };
        if let Some(hint) = hint {
            footer = footer.child(muted(style).child(hint));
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
                                .role(gpui::Role::Button)
                                .aria_label("Send")
                                .aria_disabled(!ready)
                                .tooltip(|_, cx| cx.new(|_| crate::sidebar::Hint(
                                    "Enter to send    Shift+Enter for a new line    Esc for panes".into()
                                )).into())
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
                .child(footer),
        )
    }
}

// The server never puts this in an event. Render as plain text only.
fn private_tail(id: &str, revision: usize) -> String {
    let text = shepr_paths::AppPaths::resolve().ok().and_then(|paths| {
        let record = shepr_paths::deploy_record(&paths.data_dir().join("master"), id, revision);
        shepr_paths::deploy_tail(&record, crate::limits::PRIVATE_OUTPUT_BYTES).ok()
    });
    match text {
        Some(mut text) => {
            text.retain(|c| !c.is_control() || matches!(c, '\n' | '\t'));
            if text.trim().is_empty() {
                "No output.".into()
            } else {
                text
            }
        }
        None => "Private output unavailable.".into(),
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
