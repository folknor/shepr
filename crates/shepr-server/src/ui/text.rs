use ratatui::style::Style;
use ratatui::text::Span;

pub(crate) fn truncate_end(text: &str, max_width: usize) -> String {
    let span = Span::raw(text);
    shepr_term::width::truncate_end(
        span.styled_graphemes(Style::default()).map(|g| g.symbol),
        max_width,
    )
}

#[cfg(test)]
pub(crate) fn display_width(text: &str) -> usize {
    let span = Span::raw(text);
    shepr_term::width::rendered_text_width(
        span.styled_graphemes(Style::default()).map(|g| g.symbol),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_titles_keep_whole_graphemes() {
        let joined = "\u{1f469}\u{200d}\u{1f4bb}";
        let heart = "\u{2764}\u{fe0f}";
        let accent = "e\u{301}";
        for glyph in [joined, heart, "\u{754c}", accent] {
            let label = format!("{glyph}ab");
            let width = if glyph == accent { 1 } else { 2 };
            assert_eq!(super::truncate_end(&label, 0), "");
            for limit in 1..=width {
                assert_eq!(super::truncate_end(&label, limit), "\u{2026}");
            }
            assert_eq!(
                super::truncate_end(&label, width + 1),
                format!("{glyph}\u{2026}")
            );
            assert_eq!(super::truncate_end(&label, width + 2), label);
        }
    }

    #[test]
    fn truncate_end_uses_display_width() {
        let text = truncate_end("提交 shepr 的反馈", 16);

        assert_eq!(text, "提交 shepr 的反\u{2026}");
        assert!(display_width(&text) <= 16);
    }
}
