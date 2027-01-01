use super::jump::Link;
use super::selection::Document;
use super::{Chat, Desktop, Event, State, markdown};
use crate::{
    chrome,
    sidebar::{dot, line, muted, title},
    terminal,
};
use gpui::{Context, Div, FontWeight, div, prelude::*, px, rgb};
use shepr_api::schema::master::Action;
use shepr_protocol::AgentStatus;

/// Snapshot the window's zone once so earlier pages and live rows agree
/// even if the machine changes zones while the window is open.
#[derive(Clone)]
pub(super) struct DisplayZone(jiff::tz::TimeZone);

impl Default for DisplayZone {
    fn default() -> Self {
        Self(jiff::tz::TimeZone::system())
    }
}

impl DisplayZone {
    fn at(&self, seconds: u64) -> Option<jiff::ZonedDateTime> {
        let instant = jiff::Timestamp::from_second(seconds.try_into().ok()?).ok()?;
        Some(instant.to_zoned_datetime(self.0.clone()))
    }

    pub(super) fn full(&self, seconds: u64) -> String {
        self.format(seconds, "%Y-%m-%d %H:%M:%S %:z")
    }

    fn short(&self, seconds: u64) -> String {
        self.format(seconds, "%H:%M %:z")
    }

    fn format(&self, seconds: u64, pattern: &str) -> String {
        self.at(seconds).map_or_else(
            || format!("Unix seconds {seconds}"),
            |time| time.strftime(pattern).to_string(),
        )
    }
}

fn status(state: State) -> AgentStatus {
    match state {
        State::Idle => AgentStatus::Idle,
        State::Working => AgentStatus::Working,
        State::Blocked => AgentStatus::Blocked,
    }
}

// A wait belongs to a send only when all three identifiers agree.
fn receipt(t: &Chat, i: usize) -> Option<(&serde_json::Value, &serde_json::Value)> {
    let events = [
        t.event(i)?,
        t.event(i + 1)?,
        t.event(i + 2)?,
        t.event(i + 3)?,
    ];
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
        let row = line()
            .id("master")
            .role(gpui::Role::Button)
            .aria_label("Master")
            .aria_selected(self.master.open)
            .aria_value(status(state).label())
            .h_full()
            .px(px(chrome::PAD))
            .rounded_md()
            .cursor_pointer()
            .bg(rgb(if self.master.open {
                style.selected
            } else {
                chrome::NEUTRAL
            }))
            .hover(|s| s.bg(rgb(style.hover)))
            .child(dot(style, status(state)))
            .child(title("Master".into()).font_weight(FontWeight::MEDIUM))
            // The dot says what Master does. Only a lost connection needs a word.
            .child(muted(style).child(if self.master.error.is_empty() {
                super::HOST
            } else {
                "Offline"
            }))
            .on_click(cx.listener(|this, _, window, cx| {
                this.close_settings(cx);
                window.focus(&this.focus, cx);
                this.show_master(true, cx);
            }));
        div()
            .size_full()
            .px(px(chrome::INSET))
            .pt(px(chrome::INSET))
            // A scrolled list ends short of this row.
            .pb(px(4.))
            .child(row)
    }

    fn agent_link(&self, link: Link, i: usize, cx: &Context<'_, Self>) -> impl IntoElement {
        let target = self
            .display
            .nav
            .machines
            .iter()
            .find(|m| m.label == link.machine)
            .and_then(|m| m.target.clone());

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
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .aria_disabled(target.is_none())
            .child(label)
            .when(target.is_some(), |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(rgb(0x315660)))
                    .on_click(cx.listener(move |this, _, _, cx| this.visit(link.clone(), None, cx)))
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
        let event = i;
        let (label, prompt) = action.description();
        let style = self.chat_style();
        let next = t.event(i + 1);
        let previous = i.checked_sub(1).and_then(|n| t.event(n));
        let decision = if approval && matches!(next, Some(Event::Denied)) {
            "Denied"
        } else if !approval && matches!(previous, Some(Event::Approval { .. })) {
            "Approved"
        } else if approval {
            "Proposal"
        } else if i + 1 == t.end && t.latest() {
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
            && self
                .display
                .nav
                .master_target()
                .is_some_and(|(_, local)| local)
            // Older ledgers recorded the result of a deploy as an answer.
            && matches!(
                next,
                Some(Event::DeployResult { .. } | Event::Answer { .. })
            )
            && matches!(
                action,
                Action::Publish { .. }
                    | Action::Deployment {
                        operation: shepr_api::schema::master::DeployOperation::Logs,
                        ..
                    }
            )
        {
            let revision = i + 1;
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
        if let Some(report @ Event::Report { output, .. }) = next {
            let expanded = t.expanded.contains(&i);
            let pair = receipt(t, i);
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
                    .when_some(Link::report(action, report), |d, l| {
                        d.child(self.agent_link(l, i, cx))
                    })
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
                // A report is data, laid out for a fixed width.
                let literal =
                    |style| muted(style).font_family(self.settings.terminal().family.clone());
                row = row.child(literal(style).child(doc.plain(
                    event,
                    format!("{output:#}"),
                    &t.selection,
                )));
                if let Some((_, r)) = pair {
                    row = row.child(literal(style).child(doc.plain(
                        event,
                        format!("{r:#}"),
                        &t.selection,
                    )));
                }
            }
        }
        row
    }

    pub(super) fn message_row(&self, i: usize, doc: &mut Document, cx: &Context<'_, Self>) -> Div {
        let t = &self.master.chat;
        let style = self.chat_style();
        let mut list = div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .px_5()
            .pt_3();
        if t.events.is_empty() && !t.pending && t.latest() && t.summary.is_some() {
            list = list
                .child(
                    div()
                        .mt_8()
                        .font_family(self.settings.title())
                        .text_size(self.settings.heading(22.))
                        .line_height(self.settings.heading(22.))
                        .child("What should we work on?"),
                )
                .child(
                    muted(style).child("Name a project, a machine and a task to start an agent."),
                );
        }
        let block = || div().flex_none().w_full().max_w(px(840.));
        let latest = t.events.iter().rposition(|e| {
            matches!(
                e,
                Event::Answer { .. } | Event::Notice { .. } | Event::DeployResult { .. }
            )
        });
        if let Some(event) = t.event(i) {
            let body = match event {
                Event::NewSession | Event::Recovered => {
                    let time = t.time(i).map(|s| t.zone.short(s)).unwrap_or_default();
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
                Event::Advisory { text } => muted(style)
                    .text_color(rgb(style.blocked))
                    .child(text.clone()),
                // Server text, never Markdown: its words are not the model's.
                Event::Notice { text } => {
                    muted(style).child(doc.plain(i, text.clone(), &t.selection))
                }
                Event::DeployResult { text } => {
                    div().child(doc.plain(i, text.clone(), &t.selection))
                }
                Event::Compacted => muted(style).child("Claude compacted the conversation."),
                Event::Owner { text } => div().flex().justify_end().w_full().child(
                    div()
                        .max_w(gpui::relative(0.9))
                        .rounded_lg()
                        .px_3()
                        .py_2()
                        .bg(rgb(0x273d55))
                        .child(doc.plain(i, text.clone(), &t.selection)),
                ),
                Event::Answer { text } => markdown::answer(
                    &self.settings,
                    t.answers
                        .borrow_mut()
                        .entry(i)
                        .or_insert_with(|| markdown::parse(text)),
                    self.accent(),
                    doc,
                    i,
                    &t.selection,
                ),
                Event::Approval { .. } if matches!(t.event(i + 1), Some(Event::Running { .. })) => {
                    return div();
                }
                Event::Approval { .. } if i + 1 == t.end && t.latest() => return div(),
                Event::Approval { action } => self.action_row(t, i, action, true, doc, cx),
                Event::Running {
                    action: Action::Wait { .. },
                } if i >= 2 && receipt(t, i - 2).is_some() => return div(),
                Event::Running { action } => self.action_row(t, i, action, false, doc, cx),
                Event::Denied if i > 0 => return div(),
                Event::Denied => muted(style).child("Denied"),
                Event::Fault { message } => div().text_color(rgb(style.blocked)).child(doc.plain(
                    i,
                    message.clone(),
                    &t.selection,
                )),
                Event::Held { .. } | Event::Continued | Event::Report { .. } => return div(),
            };
            let mut message = block().group("message").child(body);
            let mut footer = div()
                .flex()
                .items_center()
                .gap_2()
                .when(matches!(event, Event::Owner { .. }), Div::justify_end);
            if let Some(seconds) = t.time(i) {
                let zone = t.zone.clone();
                footer = footer.child(
                    muted(style)
                        .id(("time", i))
                        .text_size(self.settings.ui(11.))
                        .line_height(self.settings.ui(15.))
                        .when(latest.map(|n| t.end - t.events.len() + n) != Some(i), |d| {
                            d.opacity(0.).group_hover("message", |s| s.opacity(1.))
                        })
                        .tooltip(move |_, cx| {
                            cx.new(|_| crate::sidebar::Hint(zone.full(seconds))).into()
                        })
                        .child(t.zone.short(seconds)),
                );
            }
            if matches!(event, Event::Answer { .. })
                && let Some(answer) = t.answers.borrow().get(&i)
            {
                footer = footer.child(answer.copy_button(&self.settings, i, style, cx));
            }
            message = message.child(footer);
            return list.child(message);
        }
        if !t.stream.is_empty() {
            list = list.child(block().child(markdown::answer(
                &self.settings,
                &markdown::parse(&t.stream),
                self.accent(),
                doc,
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
        list
    }

    pub(crate) fn reviewing(&self) -> bool {
        let t = &self.master.chat;
        t.latest() && matches!(t.events.last(), Some(Event::Approval { .. }))
    }

    fn chat_style(&self) -> shepr_layout::Style {
        if self.reviewing() {
            {
                let mut style = shepr_layout::Style::default();
                self.settings.apply(&mut style);
                style
            }
        } else {
            self.layout.style
        }
    }

    pub(crate) fn chat(
        &self,
        size: crate::layout::Viewport,
        accessible: bool,
        cx: &Context<'_, Self>,
    ) -> Div {
        let m = &self.master;
        let style = self.chat_style();
        let mut root = self.keys(
            div()
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(terminal::BACKGROUND))
                .text_color(rgb(style.text))
                .text_size(self.settings.ui(15.))
                .line_height(self.settings.ui(22.)),
            cx,
        );
        if !m.error.is_empty() {
            root = root.child(
                div()
                    .px_3()
                    .py_2()
                    .text_color(rgb(style.blocked))
                    .child(m.error.clone()),
            );
        }
        let t = &m.chat;
        if !t.warning.is_empty() {
            root = root.child(
                div()
                    .flex_none()
                    .px_3()
                    .py_2()
                    .bg(rgb(0x192838))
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
        root = root.child(self.transcript(t, accessible, cx));
        let uncovered = self.input_owner() == crate::input::Owner::Master;
        let ready = self.marked.is_empty() && uncovered && m.prepare(None).is_ok();
        t.painted_session.set(None);
        if let Some(Event::Approval { action }) = t.events.last()
            && t.latest()
        {
            root = root.child(self.review(t, action, size, uncovered, cx));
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
                let conversation = t.id.clone();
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
                                this.master.choose_session(&conversation, revision, new);
                            }
                            cx.notify();
                        })),
                );
            }
            let mut choice = div().relative().flex_none().flex().flex_col();
            if let Some(text) = &m.runtime.held {
                choice = choice.child(
                    div()
                        .id(("waiting-order", revision))
                        .flex_none()
                        .max_h(size.height * 0.3)
                        .px_5()
                        .overflow_y_scroll()
                        .child(format!("Waiting to send: {text}")),
                );
            }
            let painted = std::rc::Rc::clone(&t.painted_session);
            let obscured = std::rc::Rc::clone(&t.session_obscured);
            root = root.child(
                choice.child(bar).child(
                    gpui::canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| {
                            if uncovered && super::shows_all(window.content_mask().bounds, bounds) {
                                painted.set(Some(revision));
                                // The hint was drawn before this frame could
                                // show that the choice now fits.
                                if obscured.replace(false) {
                                    window.on_next_frame(|window, _| window.refresh());
                                }
                            }
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                ),
            );
        }
        if let Some(notice) = self.voice.chat_notice() {
            root = root.child(
                div()
                    .px_3()
                    .bg(rgb(0x192838))
                    .text_size(self.settings.ui(12.))
                    .line_height(self.settings.ui(18.))
                    .max_h(self.settings.ui(54.))
                    .overflow_hidden()
                    .child(notice.to_owned()),
            );
        }
        let editor = self.draft_box(style, cx);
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
        let mut footer = div().flex_1().min_w_0();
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
            if report.window.is_some() || report.used.is_some() {
                parts.push(context);
            }
            if let Some((_, source)) = &m.effort {
                detail.push_str(&format!("  {source}"));
            }
            let label = if m.show_folder {
                "Hide folder"
            } else {
                "Show folder"
            };
            let mut status = line().flex_wrap();
            if !parts.is_empty() {
                status = status.child(
                    muted(style)
                        .id("master-runtime")
                        .tooltip(move |_, cx| {
                            cx.new(|_| crate::sidebar::Hint(detail.clone())).into()
                        })
                        .child(parts.join(", ")),
                );
            }
            footer = footer.child(
                status.child(
                    muted(style)
                        .id("master-folder")
                        .flex_none()
                        .cursor_pointer()
                        .text_color(rgb(self.accent()))
                        .hover(|s| s.text_color(rgb(style.text)))
                        .role(gpui::Role::Button)
                        .aria_label(label)
                        .child(label)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.master.show_folder = !this.master.show_folder;
                            cx.notify();
                        })),
                ),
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
                        .border_color(rgb(self.accent()))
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
                                        .bg(rgb(self.accent()))
                                        .text_color(rgb(style.chrome))
                                        .hover(gpui::Styled::underline)
                                })
                                .child("Send")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if ready && this.marked.is_empty() { this.master.send(); }
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    line().mt_1().items_start().child(footer)
                        .when_some(self.speech_hint(), |d, hint| {
                            d.child(muted(style).flex_none().max_w_full().child(hint))
                        }),
                ),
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

#[cfg(test)]
mod tests {
    use super::DisplayZone;

    #[test]
    fn repeated_hour_and_unrepresentable_epoch() {
        let zone = DisplayZone(
            jiff::tz::TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").expect("test zone"),
        );
        assert_eq!(zone.full(1_730_611_800), "2024-11-03 01:30:00 -04:00");
        assert_eq!(zone.full(1_730_615_400), "2024-11-03 01:30:00 -05:00");
        assert_eq!(zone.short(1_730_611_800), "01:30 -04:00");
        assert_eq!(zone.short(1_730_615_400), "01:30 -05:00");
        assert_eq!(zone.full(u64::MAX), format!("Unix seconds {}", u64::MAX));
    }
}
