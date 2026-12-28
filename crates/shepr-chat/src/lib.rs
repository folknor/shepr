//! Shared Master Markdown. Keep byte ranges in the logical UTF-8 text,
//! independent of browser markup, native glyphs and clipboard controls.
pub mod usage;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use serde_json::{Value, json};
use std::ops::Range;

#[derive(Clone, Copy, Default)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
}

#[derive(Default)]
pub struct Text {
    pub body: String,
    runs: Vec<(Range<usize>, Style)>,
    pub links: Vec<(Range<usize>, String)>,
    pub strikes: Vec<(Range<usize>, &'static str)>,
}
impl Text {
    fn append(&mut self, s: &str, style: Style) {
        if s.is_empty() {
            return;
        }
        let start = self.body.len();
        self.body.push_str(s);
        self.runs.push((start..self.body.len(), style));
    }

    /// Each run lies wholly inside or outside a link.
    pub fn spans(&self) -> impl Iterator<Item = (Range<usize>, Style, Option<&str>)> {
        let mut links = self.links.iter().peekable();
        self.runs.iter().map(move |(range, style)| {
            while links.peek().is_some_and(|(r, _)| r.end <= range.start) {
                links.next();
            }
            let target = links
                .peek()
                .copied()
                .filter(|(r, _)| r.contains(&range.start))
                .map(|(_, url)| url.as_str());
            (range.clone(), *style, target)
        })
    }

    fn browser_spans(&self) -> Vec<Value> {
        self.spans()
            .map(|(range, style, target)| {
                json!({
                    "text": &self.body[range],
                    "bold": style.bold,
                    "italic": style.italic,
                    "strike": style.strike,
                    "code": style.code,
                    "href": target.filter(|url| web(url)),
                })
            })
            .collect()
    }
}

#[derive(Default)]
pub struct Block {
    pub text: Text,
    pub depth: usize,
    pub quotes: usize,
    pub heading: Option<u8>,
    pub code: bool,
    pub rule: bool,
    pub table: Vec<Vec<Text>>,
}
#[derive(Default)]
pub struct Answer {
    pub blocks: Vec<Block>,
}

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
    pub fn plain(&self) -> String {
        let mut out = String::new();
        for block in &self.blocks {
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

    pub fn preview(&self, limit: usize) -> String {
        self.blocks
            .iter()
            .flat_map(|block| std::iter::once(&block.text).chain(block.table.iter().flatten()))
            .flat_map(|text| text.body.chars().chain([' ']))
            .take(limit)
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }
}

pub fn web(s: &str) -> bool {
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

fn prose(text: &mut Text, s: &str, style: Style) {
    // Keep adjacent ordinary words in one span. A bare link starts and
    // ends at span boundaries, including when followed by punctuation.
    let mut cursor = 0;
    let mut offset = 0;
    for part in s.split_inclusive(char::is_whitespace) {
        let word = part.trim_end_matches(|c: char| c.is_whitespace() || ".,!?;:)".contains(c));
        if bare(word) {
            text.append(&s[cursor..offset], style);
            let start = text.body.len();
            text.append(word, style);
            text.links.push((start..text.body.len(), target(word)));
            cursor = offset + word.len();
        }
        offset += part.len();
    }
    text.append(&s[cursor..], style);
}

pub fn parse(text: &str) -> Answer {
    let mut answer = Answer::default();
    let mut block = Block::default();
    let mut lists = Vec::new();
    let mut style = Style::default();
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
        a.blocks.push(std::mem::replace(b, next));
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
                    block.text.append(&format!("{n}. "), Style::default());
                    *n += 1;
                } else {
                    block.text.append("- ", Style::default());
                }
            }
            Event::TaskListMarker(done) => {
                if block.text.body == "- " {
                    block.text = Text::default();
                }
                block.text.append(
                    if done { "\u{2611} " } else { "\u{2610} " },
                    Style::default(),
                );
            }
            Event::Start(Tag::BlockQuote(_)) => {
                flush(&mut block, &mut answer);
                block.quotes += 1;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                flush(&mut block, &mut answer);
                block.quotes = block.quotes.saturating_sub(1);
            }
            Event::Start(Tag::Heading { level, .. }) => block.heading = Some(level as u8),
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
                style.strike = true;
            }
            Event::End(TagEnd::Strikethrough) => {
                if let Some((start, marker)) = strike.take() {
                    block
                        .text
                        .strikes
                        .push((start..block.text.body.len(), marker));
                }
                style.strike = false;
            }
            Event::Start(Tag::Strong) => style.bold = true,
            Event::End(TagEnd::Strong) => style.bold = false,
            Event::Start(Tag::Emphasis) => style.italic = true,
            Event::End(TagEnd::Emphasis) => style.italic = false,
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
                Style {
                    code: true,
                    ..style
                },
            ),
            Event::Text(s) if !block.code && link.is_none() => prose(&mut block.text, &s, style),
            Event::Text(s) | Event::Html(s) | Event::InlineHtml(s) => block.text.append(&s, style),
            Event::SoftBreak | Event::HardBreak => block.text.append("\n", style),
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

/// The browser consumes blocks of literal text and style flags. Only
/// HTTP(S) links become navigation targets. The clipboard retains paths.
pub fn render(text: &str) -> Value {
    let answer = parse(text);
    let blocks = answer
        .blocks
        .iter()
        .map(|b| {
            let mut block = json!({
                "depth": b.depth,
                "quotes": b.quotes,
                "heading": b.heading,
                "code": b.code,
                "rule": b.rule,
            });
            block["text"] = Value::Array(b.text.browser_spans());
            block["table"] = Value::Array(
                b.table
                    .iter()
                    .map(|row| {
                        Value::Array(
                            row.iter()
                                .map(|cell| Value::Array(cell.browser_spans()))
                                .collect(),
                        )
                    })
                    .collect(),
            );
            block
        })
        .collect();
    let mut result = json!({"plain": answer.plain()});
    result["blocks"] = Value::Array(blocks);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_uses_rendered_words_and_link_labels() {
        assert_eq!(
            parse("## Answer 9\n\n**See** [guide](https://example.org) and `code`").preview(180),
            "Answer 9 See guide and code"
        );
    }

    #[test]
    fn nested_blocks_and_table_cells_are_separate() {
        let a = parse(
            "1. parent\n   - [x] nested\n2. next\n\n> outer\n>\n> > inner\n\n|a|b|\n|-|-|\n|1|2|",
        );
        assert_eq!(a.blocks[0].text.body, "1. parent");
        assert_eq!(a.blocks[1].depth, 1);
        assert_eq!(a.blocks[1].text.body, "\u{2611} nested");
        assert_eq!(a.blocks[2].text.body, "2. next");
        assert_eq!(a.blocks[3].quotes, 1);
        assert_eq!(a.blocks[4].quotes, 2);
        assert_eq!(a.blocks[5].table[1][1].body, "2");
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
        let links = &reply.blocks.last().expect("paragraph").text.links;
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
        assert_eq!(a.blocks[0].text.body, "  echo test  \n\n");
        assert_eq!(a.blocks[1].text.links.len(), 3);
    }

    #[test]
    fn browser_preserves_native_blocks_spans_and_clipboard_text() {
        let source = "## Title\n\n> [**guide**](https://example.org) and *help*\n> ~~gone~~ `inline`\n\n---\n\n| A | B |\n|---|---|\n| `c` | *d* |\n\n```\n  echo test  \n\n```";
        let view = render(source);
        let native = parse(source);
        assert_eq!(view["plain"], native.plain());
        let blocks = view["blocks"].as_array().expect("blocks");
        assert_eq!(blocks.len(), native.blocks.len());
        for (b, parsed) in blocks.iter().zip(&native.blocks) {
            let text = b["text"]
                .as_array()
                .expect("text")
                .iter()
                .map(|s| s["text"].as_str().expect("span"))
                .collect::<String>();
            assert_eq!(text, parsed.text.body);
        }
        assert_eq!(blocks[0]["heading"], 2);
        assert_eq!(blocks[1]["quotes"], 1);
        let spans = &blocks[1]["text"];
        assert_eq!(spans[0]["bold"], true);
        assert_eq!(spans[0]["href"], "https://example.org");
        assert_eq!(spans[2]["italic"], true);
        assert_eq!(spans[4]["strike"], true);
        assert_eq!(spans[6]["code"], true);
        assert_eq!(blocks[2]["rule"], true);
        assert_eq!(blocks[3]["table"][1][0][0]["code"], true);
        assert_eq!(blocks[3]["table"][1][1][0]["italic"], true);
        assert_eq!(blocks[4]["code"], true);
    }

    #[test]
    fn browser_never_activates_non_web_links() {
        let view = render(
            "[file](file:///home/demo/lib.rs#L21) [bad](javascript:alert) [web](https://example.org).",
        );
        assert_eq!(
            view["plain"],
            "file (/home/demo/lib.rs:21) bad (javascript:alert) web (https://example.org)."
        );
        let spans = view["blocks"][0]["text"].as_array().expect("text");
        let hrefs = spans
            .iter()
            .filter_map(|s| s["href"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(hrefs, ["https://example.org"]);
    }
}
