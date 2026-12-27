//! Parse once into selectable blocks. Keep code bytes independent of the
//! frame and table copy order independent of column widths.
use super::selection::{Document, Links, Runs, Selection};
use gpui::{ClipboardItem, Div, FontStyle, FontWeight, HighlightStyle, div, prelude::*, px, rgb};
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::{cell::Cell, rc::Rc, time::Instant};

#[derive(Default)]
struct Text {
    body: String,
    runs: Runs,
    links: Links,
    strikes: super::selection::Strikes,
}
impl Text {
    fn append(&mut self, s: &str, style: HighlightStyle) {
        if s.is_empty() {
            return;
        }
        let start = self.body.len();
        self.body.push_str(s);
        self.runs.push((start..self.body.len(), style));
    }
    fn render(
        &self,
        doc: &mut Document,
        event: usize,
        s: &Selection,
        accent: u32,
        sep: &'static str,
    ) -> Div {
        let mut runs = self.runs.clone();
        for (range, style) in &mut runs {
            if self
                .links
                .iter()
                .any(|(link, _)| link.contains(&range.start))
            {
                style.color = Some(rgb(accent).into());
                style.underline = Some(gpui::UnderlineStyle {
                    thickness: px(1.),
                    ..Default::default()
                });
            }
        }
        doc.text(
            event,
            self.body.clone(),
            runs,
            (self.links.clone(), self.strikes.clone()),
            sep,
            s,
        )
    }
}
#[derive(Default)]
struct Block {
    text: Text,
    depth: usize,
    quotes: usize,
    heading: Option<HeadingLevel>,
    code: bool,
    rule: bool,
    table: Vec<Vec<Text>>,
}
#[derive(Default)]
pub(super) struct Answer(Vec<Block>, Rc<Cell<Option<Instant>>>);

impl Text {
    fn plain(&self, out: &mut String) {
        let mut pos = 0;
        for (range, target) in &self.links {
            out.push_str(&self.body[pos..range.end]);
            if self.body[range.clone()] != *target {
                out.push_str(" (");
                out.push_str(target);
                out.push(')');
            }
            pos = range.end;
        }
        out.push_str(&self.body[pos..]);
    }
}

impl Answer {
    fn plain(&self) -> String {
        let mut out = String::new();
        for block in &self.0 {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            for _ in 0..block.depth {
                out.push_str("  ");
            }
            block.text.plain(&mut out);
            for (i, row) in block.table.iter().enumerate() {
                if i > 0 {
                    out.push('\n');
                }
                for (j, cell) in row.iter().enumerate() {
                    if j > 0 {
                        out.push('\t');
                    }
                    cell.plain(&mut out);
                }
            }
        }
        out
    }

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
                    ClipboardItem::new_string(answer.plain()),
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
        self.0
            .iter()
            .flat_map(|block| std::iter::once(&block.text).chain(block.table.iter().flatten()))
            .flat_map(|text| text.body.chars().chain([' ']))
            .take(crate::limits::MASTER_PREVIEW_CHARS)
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }
}

pub(super) fn web(s: &str) -> bool {
    (s.starts_with("https://") || s.starts_with("http://"))
        && !s.chars().any(|c| c.is_control() || c.is_whitespace())
}
fn target(s: &str) -> String {
    let path = s
        .strip_prefix("file://")
        .or_else(|| s.strip_prefix("file:"))
        .unwrap_or(s);
    if !web(s)
        && let Some((file, line)) = path.rsplit_once("#L")
        && !line.is_empty()
        && line.bytes().all(|b| b.is_ascii_digit())
    {
        return format!("{file}:{line}");
    }
    path.to_owned()
}

fn bare(word: &str) -> bool {
    let path = word
        .rsplit_once(':')
        .filter(|(_, line)| !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit()))
        .map_or(word, |(path, _)| path);
    web(word)
        || word.starts_with("file:")
        || (path.len() > 1
            && (path.starts_with('/')
                || path.starts_with("~/")
                || path.starts_with("./")
                || path.starts_with("../")
                || (path
                    .rsplit('/')
                    .next()
                    .is_some_and(|name| name.contains('.'))
                    && (path.contains('/') || path != word))))
}

fn prose(text: &mut Text, s: &str, style: HighlightStyle) {
    for part in s.split_inclusive(char::is_whitespace) {
        let word = part.trim_end_matches(|c: char| c.is_whitespace() || ".,!?;:)".contains(c));
        if bare(word) {
            let start = text.body.len();
            text.append(word, style);
            text.links.push((start..text.body.len(), target(word)));
            text.append(&part[word.len()..], style);
        } else {
            text.append(part, style);
        }
    }
}
pub(super) fn parse(text: &str) -> Answer {
    let mut answer = Answer::default();
    let mut block = Block::default();
    let mut lists = Vec::new();
    let mut style = HighlightStyle::default();
    let mut link = None;
    let flush = |b: &mut Block, a: &mut Answer| {
        if b.text.body.is_empty() && b.table.is_empty() && !b.rule && !b.code {
            return;
        }
        let next = Block {
            depth: b.depth,
            quotes: b.quotes,
            ..Default::default()
        };
        a.0.push(std::mem::replace(b, next));
    };
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS | Options::ENABLE_STRIKETHROUGH;
    let mut strike = None;
    for (e, source) in Parser::new_ext(text, options).into_offset_iter() {
        match e {
            Event::Start(Tag::List(n)) => {
                flush(&mut block, &mut answer);
                lists.push(n);
                block.depth = lists.len().saturating_sub(1);
            }
            Event::End(TagEnd::List(_)) => {
                flush(&mut block, &mut answer);
                lists.pop();
                block.depth = lists.len().saturating_sub(1);
            }
            Event::Start(Tag::Item) => {
                if let Some(Some(n)) = lists.last_mut() {
                    block.text.body.push_str(&format!("{n}. "));
                    *n += 1;
                } else {
                    block.text.body.push_str("- ");
                }
            }
            Event::TaskListMarker(done) => {
                if block.text.body == "- " {
                    block.text.body.clear();
                }
                block
                    .text
                    .body
                    .push_str(if done { "\u{2611} " } else { "\u{2610} " });
            }
            Event::Start(Tag::BlockQuote(_)) => {
                flush(&mut block, &mut answer);
                block.quotes += 1;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                flush(&mut block, &mut answer);
                block.quotes = block.quotes.saturating_sub(1);
            }
            Event::Start(Tag::Heading { level, .. }) => block.heading = Some(level),
            Event::Start(Tag::CodeBlock(_)) => {
                flush(&mut block, &mut answer);
                block.code = true;
            }
            Event::Start(Tag::TableHead | Tag::TableRow) => block.table.push(vec![]),
            Event::End(TagEnd::TableCell) => {
                if let Some(row) = block.table.last_mut() {
                    row.push(std::mem::take(&mut block.text));
                }
            }
            Event::Start(Tag::Strikethrough) => {
                let marker = if text[source].starts_with("~~") {
                    "~~"
                } else {
                    "~"
                };
                strike = Some((block.text.body.len(), marker));
                style.strikethrough = Some(gpui::StrikethroughStyle {
                    thickness: px(1.),
                    color: None,
                });
            }
            Event::End(TagEnd::Strikethrough) => {
                if let Some((start, marker)) = strike.take() {
                    block
                        .text
                        .strikes
                        .push((start..block.text.body.len(), marker));
                }
                style.strikethrough = None;
            }
            Event::Start(Tag::Strong) => style.font_weight = Some(FontWeight::BOLD),
            Event::End(TagEnd::Strong) => style.font_weight = None,
            Event::Start(Tag::Emphasis) => style.font_style = Some(FontStyle::Italic),
            Event::End(TagEnd::Emphasis) => style.font_style = None,
            Event::Start(Tag::Link { dest_url, .. }) => {
                link = Some((block.text.body.len(), dest_url.to_string()));
            }
            Event::End(TagEnd::Link) => {
                if let Some((start, url)) = link.take()
                    && !url.is_empty()
                    && start < block.text.body.len()
                {
                    block
                        .text
                        .links
                        .push((start..block.text.body.len(), target(&url)));
                }
            }
            Event::Code(s) => block.text.append(
                &s,
                HighlightStyle {
                    background_color: Some(rgb(0x293c51).into()),
                    ..style
                },
            ),
            Event::Text(s) if !block.code && link.is_none() => prose(&mut block.text, &s, style),
            Event::Text(s) | Event::Html(s) | Event::InlineHtml(s) => block.text.append(&s, style),
            Event::SoftBreak | Event::HardBreak => block.text.body.push('\n'),
            Event::Rule => {
                block.rule = true;
                flush(&mut block, &mut answer);
            }
            Event::End(
                TagEnd::Item
                | TagEnd::Paragraph
                | TagEnd::Heading(_)
                | TagEnd::CodeBlock
                | TagEnd::Table
                | TagEnd::HtmlBlock,
            ) => flush(&mut block, &mut answer),
            _ => {}
        }
    }
    flush(&mut block, &mut answer);
    answer
}

pub(super) fn answer(
    settings: &crate::settings::Settings,
    answer: &Answer,
    accent: u32,
    doc: &mut Document,
    event: usize,
    s: &Selection,
) -> Div {
    let mut body = div().flex().flex_col().gap_1().w_full().min_w_0();
    for (i, b) in answer.0.iter().enumerate() {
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
                                    .child(cell.render(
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
                .child(content)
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
                        HeadingLevel::H1 => 24.,
                        HeadingLevel::H2 => 21.,
                        _ => 18.,
                    };
                    d.font_weight(FontWeight::BOLD)
                        .font_family(settings.title())
                        .text_size(settings.heading(size))
                        .line_height(settings.heading(size + 4.))
                })
                .child(b.text.render(doc, event, s, accent, "\n"));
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_uses_rendered_words_and_link_labels() {
        assert_eq!(
            parse("## Answer 9\n\n**See** [guide](https://example.org) and `code`").preview(),
            "Answer 9 See guide and code"
        );
    }

    #[test]
    fn nested_blocks_and_table_cells_are_separate() {
        let a = parse(
            "1. parent\n   - [x] nested\n2. next\n\n> outer\n>\n> > inner\n\n|a|b|\n|-|-|\n|1|2|",
        );
        assert_eq!(a.0[0].text.body, "1. parent");
        assert_eq!(a.0[1].depth, 1);
        assert_eq!(a.0[1].text.body, "\u{2611} nested");
        assert_eq!(a.0[2].text.body, "2. next");
        assert_eq!(a.0[3].quotes, 1);
        assert_eq!(a.0[4].quotes, 2);
        assert_eq!(a.0[5].table[1][1].body, "2");
    }
    #[test]
    fn clipboard_text_uses_all_blocks_and_normalizes_targets() {
        let reply = parse(
            "# Report\n- **one**\n  - two\n\n| A | B |\n|---|---|\n| C | D |\n\n```rs\n  let a = 1;\n```\n\n[site](https://example.org) https://example.org/b /home/demo/lib.rs [file](file:///home/demo/main.rs:42) src/code.rs:25",
        );
        assert_eq!(
            reply.plain(),
            "Report\n- one\n  - two\nA\tB\nC\tD\n  let a = 1;\nsite (https://example.org) https://example.org/b /home/demo/lib.rs file (/home/demo/main.rs:42) src/code.rs:25"
        );
        let links = &reply.0.last().expect("paragraph").text.links;
        assert_eq!(
            links.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>(),
            [
                "https://example.org",
                "https://example.org/b",
                "/home/demo/lib.rs",
                "/home/demo/main.rs:42",
                "src/code.rs:25"
            ]
        );
    }

    #[test]
    fn preserve_code_and_only_activate_web_links() {
        let a = parse(
            "```sh\n  echo test  \n\n```\n\n[good](https://example.org) https://example.org. [local](file:///foo)",
        );
        assert_eq!(a.0[0].text.body, "  echo test  \n\n");
        assert_eq!(a.0[1].text.links.len(), 3);
    }
}
