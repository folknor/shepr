//! Shared Master Markdown. Keep byte ranges in the logical UTF-8 text,
//! independent of browser markup, native glyphs and clipboard controls.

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

/// Where a link leads. Decide here whether it can be opened: the text to copy
/// is normalized, so a client cannot tell from it.
#[derive(Clone)]
pub struct Link {
    pub target: String,
    /// An HTTP(S) address. Every other target is only text to copy.
    pub web: bool,
}

impl Link {
    fn new(destination: &str) -> Self {
        let web = web(destination);
        Self {
            target: if web {
                destination.to_owned()
            } else {
                target(destination)
            },
            web,
        }
    }
}

/// The label's byte range in [`Text::body`], with where it leads.
pub type LinkRun = (Range<usize>, Link);

#[derive(Default)]
pub struct Text {
    pub body: String,
    runs: Vec<(Range<usize>, Style)>,
    pub links: Vec<LinkRun>,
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
    pub fn spans(&self) -> impl Iterator<Item = (Range<usize>, Style, Option<&Link>)> {
        self.linked_runs()
            .map(|(range, style, link)| (range, style, link.map(|(_, target)| target)))
    }

    fn linked_runs(&self) -> impl Iterator<Item = (Range<usize>, Style, Option<&LinkRun>)> {
        let mut links = self.links.iter().peekable();
        self.runs.iter().map(move |(range, style)| {
            while links.peek().is_some_and(|(r, _)| r.end <= range.start) {
                links.next();
            }
            let target = links
                .peek()
                .copied()
                .filter(|(r, _)| r.contains(&range.start));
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
                    "href": target.filter(|link| link.web).map(|link| &link.target),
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
    /// Whole-reply copy and terminal display include destinations once,
    /// after the last styled run. Native range selection uses strikes to
    /// restore delimiters around fully selected struck text.
    pub fn expanded(&self) -> impl Iterator<Item = (&str, Style, bool, Option<String>)> {
        self.linked_runs().map(move |(range, style, target)| {
            let suffix = target
                .filter(|(label, link)| {
                    label.end == range.end && self.body[label.clone()] != link.target
                })
                .map(|(_, link)| format!(" ({})", link.target));
            (&self.body[range], style, target.is_some(), suffix)
        })
    }

    fn plain(&self, out: &mut String) {
        for (text, _, _, suffix) in self.expanded() {
            out.push_str(text);
            if let Some(suffix) = suffix {
                out.push_str(&suffix);
            }
        }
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

// Enough to tell an address from words that only look like one. The browser
// judges the rest, so this needs no URL parser: a malformed host opens an error
// page and nothing else.
fn web(s: &str) -> bool {
    let Some((scheme, rest)) = s.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        && !host.is_empty()
        && !host.starts_with(':')
        && !s.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn decimal(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn target(s: &str) -> String {
    let path = s
        .strip_prefix("file://")
        .or_else(|| s.strip_prefix("file:"))
        .unwrap_or(s);
    // Without its scheme this file would read as a web address when copied.
    if path.contains("://") {
        return s.to_owned();
    }
    if let Some((file, line)) = path.rsplit_once("#L")
        && decimal(line)
    {
        return format!("{file}:{line}");
    }
    path.to_owned()
}

fn bare(word: &str) -> bool {
    if word.starts_with("file:") {
        return true;
    }
    if word.contains("://") {
        return web(word);
    }
    let path = word
        .rsplit_once(':')
        .filter(|(_, line)| decimal(line))
        .map_or(word, |(path, _)| path);
    path.len() > 1
        && (path.starts_with('/')
            || path.starts_with("~/")
            || path.starts_with("./")
            || path.starts_with("../")
            || (path
                .rsplit('/')
                .next()
                .is_some_and(|name| name.contains('.'))
                && (path.contains('/') || path != word)))
}

fn prose(text: &mut Text, s: &str, style: Style) {
    // Keep adjacent ordinary words in one span. A bare link starts and
    // ends at span boundaries, including when followed by punctuation.
    let mut cursor = 0;
    let mut offset = 0;
    for part in s.split_inclusive(char::is_whitespace) {
        let candidate = part.trim_start_matches(['(', '[', '{']);
        let mut word = candidate.trim_end();
        let mut balance = [0isize; 3];
        let pairs = [('(', ')'), ('[', ']'), ('{', '}')];
        for c in word.chars() {
            for (depth, (open, close)) in balance.iter_mut().zip(pairs) {
                *depth += isize::from(c == open) - isize::from(c == close);
            }
        }
        word = word.trim_end_matches(|c: char| {
            if let Some(i) = pairs.iter().position(|&(_, close)| c == close)
                && balance[i] < 0
            {
                balance[i] += 1;
                return true;
            }
            ".,!?;:".contains(c)
        });
        if bare(word) {
            let begin = offset + part.len() - candidate.len();
            text.append(&s[cursor..begin], style);
            let start = text.body.len();
            text.append(word, style);
            text.links.push((start..text.body.len(), Link::new(word)));
            cursor = begin + word.len();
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
    let mut strikes = Vec::new();
    let mut bold = 0usize;
    let mut italic = 0usize;
    // Entities and escapes can split one destination across text events.
    let mut pending = String::new();
    for (e, source) in Parser::new_ext(text, options).into_offset_iter() {
        if let Event::Text(s) = &e
            && !block.code
            && link.is_none()
        {
            pending.push_str(s);
            continue;
        }
        if !pending.is_empty() {
            prose(&mut block.text, &pending, style);
            pending.clear();
        }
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
                strikes.push((block.text.body.len(), marker));
                style.strike = true;
            }
            Event::End(TagEnd::Strikethrough) => {
                if let Some((start, marker)) = strikes.pop() {
                    block
                        .text
                        .strikes
                        .push((start..block.text.body.len(), marker));
                }
                style.strike = !strikes.is_empty();
            }
            Event::Start(Tag::Strong) => {
                bold += 1;
                style.bold = true;
            }
            Event::End(TagEnd::Strong) => {
                bold -= 1;
                style.bold = bold > 0;
            }
            Event::Start(Tag::Emphasis) => {
                italic += 1;
                style.italic = true;
            }
            Event::End(TagEnd::Emphasis) => {
                italic -= 1;
                style.italic = italic > 0;
            }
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
                        .push((start..block.text.body.len(), Link::new(&url)));
                }
            }
            Event::Code(s) => block.text.append(
                &s,
                Style {
                    code: true,
                    ..style
                },
            ),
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
    prose(&mut block.text, &pending, style);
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
    fn nested_styles_resume_after_inner_end() {
        for (source, flag) in [
            ("**outer __inner__ tail**", "bold"),
            ("*outer _inner_ tail*", "italic"),
            ("~~outer ~inner~ tail~~", "strike"),
        ] {
            let view = render(source);
            let spans = view["blocks"][0]["text"].as_array().expect("spans");
            assert_eq!(view["plain"], "outer inner tail");
            assert!(spans.iter().all(|span| span[flag] == true));
        }
    }

    #[test]
    fn destinations_preserve_balanced_groups_and_decoded_entities() {
        let source = "(HTTPS://example.org/Foo_(bar)), https://example.org/?a=1&amp;b=2#L9 (src/ø.rs:7) [**file**](file:https://example.org) https://";
        let answer = parse(source);
        let text = &answer.blocks[0].text;
        assert_eq!(text.links.len(), 4);
        assert_eq!(
            &text.body[text.links[0].0.clone()],
            "HTTPS://example.org/Foo_(bar)"
        );
        assert_eq!(text.links[2].1.target, "src/ø.rs:7");
        assert_eq!(text.links[3].1.target, "file:https://example.org");
        assert_eq!(
            text.links.iter().map(|l| l.1.web).collect::<Vec<_>>(),
            [true, true, false, false]
        );
        let hrefs = text
            .spans()
            .filter_map(|(_, _, link)| link.filter(|l| l.web).map(|l| l.target.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            hrefs,
            [
                "HTTPS://example.org/Foo_(bar)",
                "https://example.org/?a=1&b=2#L9"
            ]
        );
        assert_eq!(
            render(source)["blocks"][0]["text"],
            Value::Array(text.browser_spans())
        );
    }
    #[test]
    fn a_web_address_needs_a_host() {
        for s in ["http://a", "https://u@a:8/x", "HTTPS://[::1]:8080/"] {
            assert!(web(s), "{s}");
        }
        for s in [
            "https://",
            "https:///a",
            "https://?a",
            "https://:80",
            "https://u@/",
            "https:\\\\a",
            "https://a b",
            "ftp://a",
            "file:https://a",
        ] {
            assert!(!web(s), "{s}");
        }
    }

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
            links
                .iter()
                .map(|(_, link)| link.target.as_str())
                .collect::<Vec<_>>(),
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
        assert!(
            native
                .plain()
                .contains("guide (https://example.org) and help\ngone inline")
        );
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
    fn styled_table_link_expands_once_after_the_label() {
        let answer = parse("| A | B |\n|---|---|\n| [a**b**](https://example.org) | c |");
        assert_eq!(answer.plain(), "A\tB\nab (https://example.org)\tc");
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
