//! Keep review outside the scrolling transcript. Only a painted final page
//! enables a decision, including one given by speech.
use super::{Chat, Desktop};

use gpui::{Context, Div, IndentAdjustment, LineFragment, div, font, prelude::*, px, rgb};
use shepr_api::schema::master::{Action, Event};

// An observation can be the first contact with a pane. Do not make an
// unapproved read to identify its occupant.
fn observed_agent<'a>(action: &Action, events: &'a [Event]) -> Option<&'a str> {
    let (Action::Show { machine, pane_id }
    | Action::Read { machine, pane_id }
    | Action::Wait {
        machine, pane_id, ..
    }) = action
    else {
        return None;
    };
    let pane = pane_id.to_string();
    for event in events
        .iter()
        .rev()
        .take_while(|e| !matches!(e, Event::Owner { .. }))
    {
        let Event::Report { output, .. } = event else {
            continue;
        };
        let row = output["machines"]
            .as_array()
            .and_then(|rows| rows.iter().find(|r| r["machine"] == *machine))
            .unwrap_or(output);
        if row["machine"] != *machine {
            continue;
        }
        if row["pane_id"] == pane {
            return row["agent"].as_str();
        }
        if let Some(workspaces) = row["workspaces"].as_array() {
            return workspaces
                .iter()
                .filter_map(|w| w["panes"].as_array())
                .flatten()
                .find(|p| p["pane_id"] == pane)?
                .get("agent")?
                .as_str();
        }
    }
    None
}

impl Chat {
    fn fit_review(&self, last: usize) -> usize {
        self.review_last.set(last);
        let page = self.review_page.get().min(last);
        self.review_page.set(page);
        page
    }

    pub(super) fn turn_page(&mut self, forward: bool) {
        self.painted_review.set(None);
        self.painted_approval.set(None);
        self.review_page.set(if forward {
            (self.review_page.get() + 1).min(self.review_last.get())
        } else {
            self.review_page.get().saturating_sub(1)
        });
    }
}

impl Desktop {
    pub(super) fn review(
        &self,
        t: &Chat,
        action: &Action,
        size: crate::layout::Viewport,
        uncovered: bool,
        cx: &Context<'_, Self>,
    ) -> Div {
        // Send reflects the completed paint. Refresh once when clipping,
        // paging or an overlay changes the result of the mask check.
        t.painted_review.set(None);
        let previous = t.painted_approval.take();
        let reserve = self.settings.ui(292.).max(px(260.));
        if size.width < px(300.) || size.height < reserve + self.settings.ui(28.) {
            return div()
                .flex_none()
                .relative()
                .when(previous.is_some(), |d| {
                    d.child(
                        gpui::canvas(
                            |_, _, _| (),
                            |_, (), window, _| {
                                window.on_next_frame(|window, _| window.refresh());
                            },
                        )
                        .absolute()
                        .size_full(),
                    )
                })
                .child("Enlarge the window to review this proposal.");
        }
        let width = (size.width - px(64.)).min(px(960.));
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "the minimum window height leaves at least one whole line"
        )]
        let rows = ((size.height - reserve) / self.settings.ui(20.)).floor() as usize;
        let (mut body, task) = action.description();
        if let Some(agent) = observed_agent(action, &t.events) {
            body.push_str(&format!("\nLast observed agent: {agent}"));
        }
        if let Some(text) = task {
            body.push_str("\n\n");
            body.push_str(text);
        }
        let mut wrapper = cx
            .text_system()
            .line_wrapper(font(self.settings.body()), self.settings.ui(14.));
        let mut lines = Vec::new();
        let mut heading = 0;
        for (index, line) in body.split('\n').enumerate() {
            let mut start = 0;
            for boundary in wrapper.wrap_line(
                &[LineFragment::text(line)],
                width,
                IndentAdjustment::NoIndent,
            ) {
                lines.push(&line[start..boundary.ix]);
                start = boundary.ix;
            }
            lines.push(&line[start..]);
            if index == 0 && lines.len() < rows {
                heading = lines.len();
            }
        }
        // Repeat the action and destination beside the decision even
        // when the literal task or edits need several pages.
        let (title, content) = lines.split_at(heading);
        let rows = rows - heading;
        let last = content.len().saturating_sub(1) / rows;
        let page = t.fit_review(last);
        let visible = &content[page * rows..content.len().min((page + 1) * rows)];
        let text = [title, visible].concat().join("\n");
        let revision = t.end;
        let mut controls = div().flex().gap_2().items_center().flex_wrap();
        let button = |name: &'static str, color| {
            div()
                .id(format!("review-{}-{revision}-{name}", t.id))
                .role(gpui::Role::Button)
                .aria_label(name)
                .px_2()
                .py_1()
                .rounded_md()
                .bg(rgb(color))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(0x49657a)))
                .child(name)
        };
        if last > 0 {
            controls = controls.child(format!("Page {} of {}", page + 1, last + 1));
            for (name, forward) in [("Back", false), ("Next", true)] {
                if (forward && page < last) || (!forward && page > 0) {
                    controls = controls.child(button(name, 0x394655).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let m = &mut this.master;
                            m.chat.turn_page(forward);
                            cx.notify();
                        },
                    )));
                }
            }
        }
        let visible = uncovered && !t.pending && self.master.error.is_empty();
        let ready = visible && page == last;
        if ready {
            for (name, approve) in [("Approve", true), ("Deny", false)] {
                let id = t.id.clone();
                controls = controls.child(
                    button(name, if approve { 0x275c53 } else { 0x394655 }).on_click(cx.listener(
                        move |this, _, _, cx| {
                            if this.master.decide(&id, revision, approve) {
                                cx.notify();
                            }
                        },
                    )),
                );
            }
        }
        let reviewed = std::rc::Rc::clone(&t.painted_review);
        let painted = std::rc::Rc::clone(&t.painted_approval);
        div().flex_none().flex().justify_center().py_2().child(
            div()
                .w(width + px(32.))
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .bg(rgb(0x1a2735))
                .border_l_2()
                .border_color(rgb(0xffc673))
                .font_family(self.settings.body())
                .text_size(self.settings.ui(14.))
                .line_height(self.settings.ui(20.))
                .child(
                    div()
                        .text_color(rgb(0xffc673))
                        .font_family(self.settings.title())
                        .text_size(self.settings.heading(14.))
                        .line_height(self.settings.heading(20.))
                        .child("Master requests approval"),
                )
                .child(
                    div().relative().whitespace_nowrap().child(text).child(
                        gpui::canvas(
                            |_, _, _| (),
                            move |bounds, (), window, _| {
                                if visible
                                    && window.content_mask().bounds.intersect(&bounds) == bounds
                                {
                                    reviewed.set(Some(revision));
                                    if ready {
                                        painted.set(Some(revision));
                                    }
                                }
                                if previous != painted.get() {
                                    window.on_next_frame(|window, _| window.refresh());
                                }
                            },
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    ),
                )
                .child(controls),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_steps_from_the_page_visible_after_resize() {
        let mut t = Chat::default();
        t.review_page.set(9);
        assert_eq!(t.fit_review(2), 2);
        t.painted_approval.set(Some(7));
        t.turn_page(false);
        assert_eq!(t.painted_approval.get(), None);
        assert_eq!(t.fit_review(9), 1);
        t.turn_page(true);
        assert_eq!(t.review_page.get(), 2);
        assert_eq!(t.fit_review(0), 0);
        t.turn_page(false);
        assert_eq!(t.review_page.get(), 0);
    }

    #[test]
    fn only_current_turn_evidence_identifies_a_pane() {
        let read = Action::Read {
            machine: "desk".into(),
            pane_id: "w2:p1".parse().expect("pane"),
        };
        let mut events = vec![Event::Report {
            output: serde_json::json!({"machines":[
                {"machine":"desk","workspaces":[{"panes":[{"pane_id":"w2:p1","agent":"claude"}]}]}
            ]}),
            started: None,
        }];
        assert_eq!(observed_agent(&read, &events), Some("claude"));
        events.push(Event::Owner {
            text: "again".into(),
        });
        assert_eq!(observed_agent(&read, &events), None);
    }
}
