//! CommonMark text runs. Links show their destination, never open it.
use gpui::{Div, FontStyle, FontWeight, HighlightStyle, div, prelude::*, px, rgb};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};

pub(super) type Answer = Vec<Event<'static>>;
pub(super) fn parse(text: &str) -> Answer {
    Parser::new(text).map(Event::into_static).collect()
}
pub(super) fn answer(
    events: &[Event<'_>],
    accent: u32,
    doc: &mut super::selection::Document,
    event_id: usize,
    selection: &super::selection::Selection,
) -> Div {
    let mut body = div().flex().flex_col().gap_1().w_full();
    let mut line = String::new();
    let mut runs = vec![];
    let mut style = HighlightStyle::default();
    let mut lists = vec![];
    let mut heading = false;
    let mut code = false;
    let mut quote = false;
    let mut link = None;
    for event in events
        .iter()
        .cloned()
        .chain(std::iter::once(Event::End(TagEnd::Paragraph)))
    {
        match event {
            Event::Start(Tag::List(n)) => lists.push(n),
            Event::End(TagEnd::List(_)) => {
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                if let Some(Some(n)) = lists.last_mut() {
                    line.push_str(&format!("{n}. "));
                    *n += 1;
                } else {
                    line.push_str("- ");
                }
            }
            Event::Start(Tag::Heading { .. }) => heading = true,
            Event::Start(Tag::CodeBlock(_)) => code = true,
            Event::Start(Tag::BlockQuote(_)) => quote = true,
            Event::End(TagEnd::BlockQuote(_)) => quote = false,
            Event::Start(Tag::Strong) => style.font_weight = Some(FontWeight::BOLD),
            Event::End(TagEnd::Strong) => style.font_weight = None,
            Event::Start(Tag::Emphasis) => style.font_style = Some(FontStyle::Italic),
            Event::End(TagEnd::Emphasis) => style.font_style = None,
            Event::Start(Tag::Link { dest_url, .. }) => {
                link = Some(dest_url);
                style.color = Some(rgb(accent).into());
            }
            Event::End(TagEnd::Link) => {
                if let Some(url) = link.take()
                    && !line.ends_with(url.as_ref())
                {
                    line.push_str(&format!(" ({url})"));
                }
                style.color = None;
            }
            Event::Code(s) => {
                let start = line.len();
                line.push_str(&s);
                runs.push((
                    start..line.len(),
                    HighlightStyle {
                        color: Some(rgb(accent).into()),
                        background_color: Some(rgb(0x243447).into()),
                        ..style
                    },
                ));
            }
            Event::Text(s) | Event::Html(s) | Event::InlineHtml(s) => {
                let start = line.len();
                line.push_str(&s);
                runs.push((start..line.len(), style));
            }
            Event::SoftBreak | Event::HardBreak => line.push('\n'),
            Event::Rule => body = body.child(div().h(px(1.)).bg(rgb(0x34404e))),
            Event::End(
                TagEnd::Paragraph | TagEnd::Item | TagEnd::Heading(_) | TagEnd::CodeBlock,
            ) => {
                if !line.is_empty() {
                    let text = doc.text(
                        event_id,
                        std::mem::take(&mut line),
                        std::mem::take(&mut runs),
                        vec![],
                        "\n",
                        selection,
                    );
                    body = body.child(
                        div()
                            .flex_none()
                            .w_full()
                            .when(heading, |d| {
                                d.font_weight(FontWeight::BOLD).text_size(px(18.))
                            })
                            .when(code, |d| d.bg(rgb(0x10161e)).p_2().rounded_md())
                            .when(quote, |d| d.pl_2().border_l_2().border_color(rgb(accent)))
                            .when(!lists.is_empty(), gpui::Div::pl_3)
                            .child(text),
                    );
                }
                heading = false;
                code = false;
            }
            _ => {}
        }
    }
    body
}
