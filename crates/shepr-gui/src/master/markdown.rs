//! Adapt the shared reply blocks to the native selectable document.
use super::selection::{Document, Selection};
use gpui::{ClipboardItem, Div, FontStyle, FontWeight, HighlightStyle, div, prelude::*, px, rgb};
use std::{cell::Cell, rc::Rc, time::Instant};

fn render_text(
    text: &shepr_chat::Text,
    doc: &mut Document,
    event: usize,
    s: &Selection,
    accent: u32,
    sep: &'static str,
) -> Div {
    let runs = text
        .spans()
        .map(|(range, style, link)| {
            let mut highlight = HighlightStyle {
                font_weight: style.bold.then_some(FontWeight::BOLD),
                font_style: style.italic.then_some(FontStyle::Italic),
                background_color: style.code.then(|| rgb(0x293c51).into()),
                strikethrough: style.strike.then(|| gpui::StrikethroughStyle {
                    thickness: px(1.),
                    color: None,
                }),
                ..Default::default()
            };
            if link.is_some() {
                highlight.color = Some(rgb(accent).into());
                highlight.underline = Some(gpui::UnderlineStyle {
                    thickness: px(1.),
                    ..Default::default()
                });
            }
            (range, highlight)
        })
        .collect();
    doc.text(
        event,
        text.body.clone(),
        runs,
        (text.links.clone(), text.strikes.clone()),
        sep,
        s,
    )
}

pub(crate) struct Answer(shepr_chat::Answer, Rc<Cell<Option<Instant>>>);

pub(crate) fn parse(text: &str) -> Answer {
    Answer(shepr_chat::parse(text), Rc::default())
}

impl Answer {
    pub(super) fn copy_button(
        &self,
        settings: &crate::settings::Settings,
        i: usize,
        style: shepr_layout::Style,
        cx: &gpui::Context<'_, crate::Desktop>,
    ) -> impl IntoElement + use<> {
        let copied = Rc::clone(&self.1);
        let active = copied.get().is_some_and(|until| Instant::now() < until);
        crate::sidebar::muted(style)
            .id(("copy-reply", i))
            .role(gpui::Role::Button)
            .aria_label("Copy reply")
            .cursor_pointer()
            .hover(move |d| d.text_color(rgb(style.text)))
            .text_size(settings.ui(11.))
            .line_height(settings.ui(15.))
            .child(if active { "Copied" } else { "Copy" })
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                let answers = this.master.chat.answers.borrow();
                let Some(answer) = answers.get(&i).filter(|a| Rc::ptr_eq(&a.1, &copied)) else {
                    return;
                };
                cx.write_clipboard(
                    gpui::ClipboardKind::Standard,
                    ClipboardItem::new_string(answer.0.plain()),
                );
                let delay = crate::limits::MASTER_COPY_NOTICE;
                copied.set(Some(Instant::now() + delay));
                cx.notify();
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(delay).await;
                    let _result = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
            }))
    }

    pub(super) fn preview(&self) -> String {
        self.0.preview(crate::limits::MASTER_PREVIEW_CHARS)
    }
}

pub(crate) fn answer(
    settings: &crate::settings::Settings,
    answer: &Answer,
    accent: u32,
    doc: &mut Document,
    event: usize,
    s: &Selection,
) -> Div {
    let mut body = div().flex().flex_col().gap_1().w_full().min_w_0();
    for (i, b) in answer.0.blocks.iter().enumerate() {
        let mut row = div().flex_none().w_full().min_w_0();
        if b.rule {
            row = row.h(px(1.)).bg(rgb(0x34404e));
        } else if !b.table.is_empty() {
            let mut table = div()
                .flex()
                .flex_col()
                .min_w_full()
                .border_t_1()
                .border_l_1()
                .border_color(rgb(0x415164));
            let long = b.table.len() > 32;
            if long {
                let columns = b.table[0].len();
                let longest = b
                    .table
                    .iter()
                    .flatten()
                    .map(|cell| cell.body.chars().count())
                    .max()
                    .unwrap_or_default();
                table = table
                    .min_w(settings.ui(columns as f32 * (24. + 13. * longest as f32).max(78.)));
            }
            for (start, chunk) in b.table.chunks(8).enumerate() {
                let build = |doc: &mut Document| {
                    let mut rows = div().w_full().flex().flex_col().when(long, |d| {
                        d.line_height(settings.ui(21.)).whitespace_nowrap()
                    });
                    for (r, cells) in chunk.iter().enumerate() {
                        let mut tr = div()
                            .flex()
                            .w_full()
                            .flex_none()
                            .when(start == 0 && r == 0, |d| {
                                d.bg(rgb(0x223142)).font_weight(FontWeight::BOLD)
                            });
                        for (c, cell) in cells.iter().enumerate() {
                            tr = tr.child(
                                div()
                                    .flex_1()
                                    .min_w(px(78.))
                                    .border_r_1()
                                    .border_b_1()
                                    .border_color(rgb(0x415164))
                                    .px_2()
                                    .py_1()
                                    .child(render_text(
                                        cell,
                                        doc,
                                        event,
                                        s,
                                        accent,
                                        if c == 0 { "\n" } else { "\t" },
                                    )),
                            );
                        }
                        rows = rows.child(tr);
                    }

                    rows
                };
                table = table.child(if long {
                    doc.fixed_lines((settings.ui(21.) + px(9.)) * chunk.len() as f32, build)
                } else {
                    build(doc)
                });
            }
            row = row.child(
                div()
                    .id(format!("table-{event}-{i}"))
                    .w_full()
                    .overflow_x_scroll()
                    .child(table),
            );
        } else if b.code {
            let code = b.text.body.clone();
            let lines: Vec<_> = code.lines().collect();
            let content = if lines.len() > 32 {
                let width = lines
                    .iter()
                    .map(|l| l.chars().count())
                    .max()
                    .unwrap_or_default();
                let mut content = div()
                    .w_full()
                    .min_w(settings.ui(12.) * width as f32)
                    .flex()
                    .flex_col();
                for chunk in lines.chunks(16) {
                    content = content.child(doc.fixed_lines(
                        settings.ui(21.) * chunk.len() as f32,
                        |doc| {
                            doc.plain(event, chunk.join("\n"), s)
                                .line_height(settings.ui(21.))
                                .whitespace_nowrap()
                        },
                    ));
                }
                div().child(
                    div()
                        .id(("code-scroll", i))
                        .w_full()
                        .overflow_x_scroll()
                        .child(content),
                )
            } else {
                doc.code(event, &code, s)
            };
            row = row
                .group("code")
                .relative()
                .rounded_md()
                .border_1()
                .border_color(rgb(0x455970))
                .bg(rgb(0x17212c))
                .px_3()
                .py_2()
                // Code is read in columns, whatever the interface font is.
                .child(content.font_family(settings.terminal().family.clone()))
                .child(
                    div()
                        .id(format!("copy-{event}-{i}"))
                        .role(gpui::Role::Button)
                        .aria_label("Copy")
                        .absolute()
                        .top_1()
                        .right_1()
                        .cursor_pointer()
                        .opacity(0.)
                        .group_hover("code", |d| d.opacity(1.))
                        .bg(rgb(0x334960))
                        .rounded_sm()
                        .px_2()
                        .text_size(settings.ui(12.))
                        .child("Copy")
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.write_clipboard(
                                gpui::ClipboardKind::Standard,
                                ClipboardItem::new_string(code.clone()),
                            );
                        }),
                );
        } else {
            row = row
                .when_some(b.heading, |d, level| {
                    let size = match level {
                        1 => 24.,
                        2 => 21.,
                        _ => 18.,
                    };
                    d.font_weight(FontWeight::BOLD)
                        .font_family(settings.title())
                        .text_size(settings.heading(size))
                        .line_height(settings.heading(size + 4.))
                })
                .child(render_text(&b.text, doc, event, s, accent, "\n"));
        }
        for _ in 0..b.quotes.min(6) {
            row = div()
                .border_l_2()
                .border_color(rgb(accent))
                .pl_2()
                .child(row);
        }
        for _ in 0..b.depth.min(5) {
            row = div().pl_4().child(row);
        }
        body = body.child(row);
    }
    body
}
