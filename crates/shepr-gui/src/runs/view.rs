use gpui::{
    ClipboardItem, Context, Div, FollowMode, FontWeight, SharedString, div, list, prelude::*, px,
    rgb,
};
use shepr_layout::Style;
use shepr_protocol::AgentStatus;

use super::{Entry, Fold, Kind, Open, Run};
use crate::{
    Desktop,
    limits::RUN_TEXT_CHARS,
    master::{
        markdown,
        selection::{Document, Selection},
    },
    sidebar::{Hint, dot, line, muted, title},
    terminal,
};

fn state(run: &Run) -> AgentStatus {
    if run.working {
        AgentStatus::Working
    } else {
        AgentStatus::Idle
    }
}

/// Shaping a whole build log would stall the window. Its end tells how it went,
/// so the middle is what is left out.
fn cut(text: &str) -> String {
    let left = text.chars().count().saturating_sub(RUN_TEXT_CHARS);
    if left == 0 {
        return text.to_owned();
    }
    let at = |n: usize| text.char_indices().nth(n).map_or(text.len(), |(i, _)| i);
    let head = RUN_TEXT_CHARS / 2;
    format!(
        "{}\n[{left} characters left out]\n{}",
        &text[..at(head)],
        &text[at(head + left)..]
    )
}

impl Desktop {
    /// The runs, below the agents of the sidebar. Nothing without any.
    pub(crate) fn run_rows(&self, style: Style, cx: &Context<'_, Self>) -> Vec<gpui::AnyElement> {
        let runs = &self.runs.list;
        if runs.is_empty() {
            return Vec::new();
        }
        let heading = muted(style)
            .flex_none()
            .mt(px(9.))
            .mx(px(10.))
            .pt(px(8.))
            .pb(px(4.))
            .border_t_1()
            .border_color(rgb(0x34404e))
            .font_weight(FontWeight::BOLD)
            .child(format!("RUNS    {}", runs.len()));
        let mut rows = vec![heading.into_any_element()];
        for run in runs {
            let selected = self
                .runs
                .open
                .as_ref()
                .is_some_and(|o| o.run.launch == run.launch);
            let label = format!("{} {}", run.heading(), state(run).label());
            let hint = format!("{label}\n{}", run.detail);
            let target = run.clone();
            rows.push(
                div()
                    .id(SharedString::from(format!("run-{}", run.launch)))
                    .role(gpui::Role::ListBoxOption)
                    .aria_label(format!("Run {label}"))
                    .aria_selected(selected)
                    .flex_none()
                    .px(px(10.))
                    .py(px(style.padding.into()))
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(style.hover)))
                    .when(selected, |d| d.bg(rgb(style.selected)))
                    .when(!self.popup_open(), |d| {
                        d.tooltip(move |_, cx| cx.new(|_| Hint(hint.clone())).into())
                    })
                    .child(
                        line()
                            .child(dot(style, state(run)))
                            .child(title(run.heading())),
                    )
                    .when(!run.detail.is_empty(), |d| {
                        d.child(
                            line().pl(px(16.)).child(
                                muted(style)
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(run.detail.clone()),
                            ),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&this.focus, cx);
                        this.open_run(target.clone(), cx);
                    }))
                    .into_any_element(),
            );
        }
        rows
    }

    pub(crate) fn conversation(&self, cx: &Context<'_, Self>) -> Div {
        let style = self.layout.style;
        let root = self.keys(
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
        let Some(open) = &self.runs.open else {
            return root;
        };
        let word = if !open.listed {
            "Ended"
        } else if open.run.working {
            "Working"
        } else {
            "Between turns"
        };
        let header = line()
            .flex_none()
            .px_4()
            .py_2()
            .bg(rgb(style.chrome))
            .child(dot(style, state(&open.run)))
            .child(
                div()
                    .flex_none()
                    .font_family(self.settings.title())
                    .font_weight(FontWeight::BOLD)
                    .child(open.run.heading()),
            )
            .child(
                muted(style)
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(open.run.detail.clone()),
            )
            .child(muted(style).flex_none().child(word))
            .child(
                muted(style)
                    .id("close-run")
                    .role(gpui::Role::Button)
                    .aria_label("Close conversation")
                    .flex_none()
                    .cursor_pointer()
                    .hover(|d| d.text_color(rgb(style.text)))
                    .child("Close")
                    .on_click(cx.listener(|this, _, _, cx| this.show_master(false, cx))),
            );
        let note = |text: String, color: u32| {
            div()
                .flex_none()
                .px_4()
                .py_1()
                .text_color(rgb(color))
                .child(text)
        };
        root.child(header)
            .when(!open.notice.is_empty(), |d| {
                d.child(note(open.notice.clone(), style.muted))
            })
            .when(!open.error.is_empty(), |d| {
                d.child(note(open.error.clone(), style.blocked))
            })
            .child(self.run_transcript(open, cx))
            .child(
                muted(style)
                    .flex_none()
                    .px_4()
                    .py_2()
                    .child("Reading only    Esc for panes"),
            )
    }

    fn run_transcript(&self, open: &Open, cx: &Context<'_, Self>) -> Div {
        let style = self.layout.style;
        let body = div().relative().flex_1().min_h_0().w_full();
        if open.transcript.entries.is_empty() {
            let text = if open.run.session.is_none() {
                "Waiting for the session to start."
            } else if open.loaded {
                "Nothing said yet."
            } else {
                "Reading the conversation..."
            };
            return body.child(muted(style).p_4().child(text));
        }
        let view = cx.entity();
        let weak = cx.weak_entity();
        open.list.set_scroll_handler(move |_, _, cx| {
            let _gone = weak.update(cx, |_, cx| cx.notify());
        });
        let rows = list(open.list.clone(), move |n, _, cx| {
            view.update(cx, |d, cx| d.run_row(n, cx)).into_any_element()
        })
        .size_full();
        body.child(rows).when(!open.list.is_following_tail(), |d| {
            d.child(
                div()
                    .id("run-latest")
                    .role(gpui::Role::Button)
                    .aria_label("Back to latest")
                    .absolute()
                    .bottom(px(8.))
                    .right(px(24.))
                    .rounded_lg()
                    .px_3()
                    .py_1()
                    .bg(rgb(0x294461))
                    .cursor_pointer()
                    .child("Latest")
                    .on_click(cx.listener(|d, _, _, cx| {
                        if let Some(open) = &d.runs.open {
                            open.list.set_follow_mode(FollowMode::Tail);
                        }
                        cx.notify();
                    })),
            )
        })
    }

    fn run_row(&self, n: usize, cx: &Context<'_, Self>) -> Div {
        let style = self.layout.style;
        let Some(open) = &self.runs.open else {
            return div();
        };
        // The row of its call shows a result.
        let Some(entry) = open.transcript.get(n) else {
            return div();
        };
        if open.transcript.call_of(n).is_some() || entry.silent() {
            return div();
        }
        let fold = open.transcript.fold_of(n);
        let heading = fold.filter(|fold| fold.first == n);
        let unfolded = fold.is_none_or(|fold| {
            open.unfolded.contains(&fold.first) || fold.latest && fold.last == n
        });
        if !unfolded && heading.is_none() {
            return div();
        }
        let heading = heading.map(|fold| self.fold_heading(fold, unfolded, cx));
        let problem = (!entry.problem.is_empty()).then(|| {
            div()
                .text_color(rgb(style.blocked))
                .child(entry.problem.clone())
        });
        let body = match entry.kind {
            Kind::User | Kind::Unconfirmed => div().flex().justify_end().w_full().child(
                div()
                    .max_w(gpui::relative(0.9))
                    .rounded_lg()
                    .px_3()
                    .py_2()
                    .bg(rgb(0x273d55))
                    .when(entry.kind == Kind::Unconfirmed, |d| d.opacity(0.7))
                    .child(cut(&entry.text)),
            ),
            Kind::Assistant if entry.text.is_empty() => div(),
            Kind::Assistant => {
                let copy = entry.text.clone();
                div()
                    .child(markdown::answer(
                        &self.settings,
                        open.answers
                            .borrow_mut()
                            .entry(n)
                            .or_insert_with(|| markdown::parse(&entry.text)),
                        self.accent(),
                        &mut Document::default(),
                        n,
                        &Selection::default(),
                    ))
                    .child(
                        div().flex().child(
                            muted(style)
                                .id(("copy-run", n))
                                .role(gpui::Role::Button)
                                .aria_label("Copy message")
                                .cursor_pointer()
                                .hover(|d| d.text_color(rgb(style.text)))
                                .text_size(self.settings.ui(11.))
                                .line_height(self.settings.ui(15.))
                                .child("Copy")
                                .on_click(move |_, _, cx| {
                                    cx.write_clipboard(
                                        gpui::ClipboardKind::Standard,
                                        ClipboardItem::new_string(copy.clone()),
                                    );
                                }),
                        ),
                    )
            }
            Kind::Context | Kind::Reasoning | Kind::Call | Kind::Result => {
                self.folded(open, n, entry, cx)
            }
        };
        div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .px_5()
            .pt_3()
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .max_w(px(840.))
                    .children(heading)
                    .when(unfolded, |d| d.child(body).children(problem)),
            )
    }

    /// The one row of a stretch of calls. Opened, it stands above the first.
    fn fold_heading(&self, fold: Fold, unfolded: bool, cx: &Context<'_, Self>) -> Div {
        let style = self.layout.style;
        let label = format!("{} tool calls", fold.calls);
        div().when(unfolded, Styled::pb_3).child(
            line()
                .id(("run-fold", fold.first))
                .role(gpui::Role::Button)
                .aria_label(label.clone())
                .cursor_pointer()
                .text_color(rgb(style.muted))
                .hover(|d| d.text_color(rgb(style.text)))
                .child(if unfolded { "-" } else { "+" })
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(open) = &mut this.runs.open {
                        open.toggle_fold(fold);
                    }
                    cx.notify();
                })),
        )
    }

    /// One line that opens to the whole.
    fn folded(&self, open: &Open, n: usize, entry: &Entry, cx: &Context<'_, Self>) -> Div {
        let style = self.layout.style;
        let expanded = open.expanded.contains(&n);
        let result = open.transcript.result_of(entry);
        let (name, detail) = (&entry.summary.label, entry.summary.detail.clone());
        let waiting = entry.kind == Kind::Call && result.is_none() && open.run.working;
        let block = |text: &str| {
            div()
                .mt_1()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(rgb(0x17212c))
                .font_family(self.settings.terminal().family.clone())
                .text_size(self.settings.ui(13.))
                .line_height(self.settings.ui(18.))
                .child(cut(text))
        };
        div()
            .child(
                line()
                    .id(("run-entry", n))
                    .role(gpui::Role::Button)
                    .aria_label(format!("{name} {detail}").trim_end().to_owned())
                    .cursor_pointer()
                    .text_color(rgb(style.muted))
                    .hover(|d| d.text_color(rgb(style.text)))
                    .child(div().flex_none().child(if expanded { "-" } else { "+" }))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::BOLD)
                            .child(name.clone()),
                    )
                    .child(title(detail))
                    .when(waiting, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_color(rgb(style.working))
                                .child("Running"),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(open) = &mut this.runs.open {
                            open.toggle(n);
                        }
                        cx.notify();
                    })),
            )
            .when(expanded, |d| {
                d.child(block(&entry.text))
                    .children(result.map(|r| block(&r.text)))
            })
            .children(result.filter(|r| !r.problem.is_empty()).map(|r| {
                div()
                    .text_color(rgb(style.blocked))
                    .child(r.problem.clone())
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_text_keeps_its_start_and_end() {
        let whole = "å".repeat(RUN_TEXT_CHARS);
        assert_eq!(cut(&whole), whole);
        let shown = cut(&format!("first{whole}last"));
        assert!(shown.starts_with("first") && shown.ends_with("last"));
        assert!(shown.contains("[9 characters left out]"));
    }
}
