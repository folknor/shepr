use shepr_term::ColorQueryTarget;
use shepr_term::host::{DefaultColorKind, RgbColor};
use shepr_term::seq::{ColorQuerySequence, ReplyForm, color_response_parts, parse_rgb_color};

pub const HOST_COLOR_SCHEME_QUERY_SEQUENCE: &str = shepr_term::seq::COLOR_SCHEME_QUERY;
pub const HOST_COLOR_SCHEME_REPORT_ENABLE_SEQUENCE: shepr_term::seq::DecModeSequence =
    shepr_term::seq::HOST_COLOR_SCHEME_REPORT_ENABLE_SEQUENCE;
pub const HOST_COLOR_SCHEME_REPORT_DISABLE_SEQUENCE: shepr_term::seq::DecModeSequence =
    shepr_term::seq::HOST_COLOR_SCHEME_REPORT_DISABLE_SEQUENCE;

pub fn host_terminal_theme_query_sequence() -> String {
    use std::fmt::Write as _;

    let mut sequence = String::new();
    let defaults = [ColorQueryTarget::Foreground, ColorQueryTarget::Background];
    let palette = (0..=u8::MAX).map(ColorQueryTarget::Palette);
    for target in defaults.into_iter().chain(palette) {
        // fmt::Write for String never returns an error.
        write!(sequence, "{}", ColorQuerySequence(target, ReplyForm::St)).ok();
    }
    sequence
}

pub fn parse_default_color_response(sequence: &str) -> Option<(DefaultColorKind, RgbColor)> {
    let (target, value) = color_response_parts(sequence)?;
    let kind = match target {
        ColorQueryTarget::Foreground => DefaultColorKind::Foreground,
        ColorQueryTarget::Background => DefaultColorKind::Background,
        _ => return None,
    };
    Some((kind, parse_rgb_color(value)?))
}

pub fn parse_palette_color_response(sequence: &str) -> Option<(u8, RgbColor)> {
    let (ColorQueryTarget::Palette(index), value) = color_response_parts(sequence)? else {
        return None;
    };
    Some((index, parse_rgb_color(value)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_core::limits::PALETTE_COLOR_COUNT;
    use shepr_term::seq::parse_hex_component;

    #[test]
    fn parses_st_terminated_rgb_response() {
        let parsed = parse_default_color_response("\x1b]10;rgb:cccc/dddd/eeee\x1b\\");
        assert_eq!(
            parsed,
            Some((
                DefaultColorKind::Foreground,
                RgbColor {
                    r: 0xcc,
                    g: 0xdd,
                    b: 0xee,
                },
            ))
        );
    }

    #[test]
    fn parses_bel_terminated_hash_response() {
        let parsed = parse_default_color_response("\x1b]11;#123456\u{7}");
        assert_eq!(
            parsed,
            Some((
                DefaultColorKind::Background,
                RgbColor {
                    r: 0x12,
                    g: 0x34,
                    b: 0x56,
                },
            ))
        );
    }

    #[test]
    fn parses_palette_responses_and_builds_full_query() {
        assert_eq!(
            parse_palette_color_response("\x1b]4;255;rgb:1111/2222/3333\x1b\\"),
            Some((
                255,
                RgbColor {
                    r: 0x11,
                    g: 0x22,
                    b: 0x33,
                }
            ))
        );

        let query = host_terminal_theme_query_sequence();
        assert!(query.starts_with("\x1b]10;?\x1b\\\x1b]11;?\x1b\\"));
        assert!(query.contains("\x1b]4;0;?\x1b\\"));
        assert!(query.ends_with("\x1b]4;255;?\x1b\\"));
        assert_eq!(query.matches("\x1b]4;").count(), PALETTE_COLOR_COUNT);
    }

    #[test]
    fn scales_short_hex_components() {
        assert_eq!(parse_hex_component("f"), Some(255));
        assert_eq!(parse_hex_component("80"), Some(128));
        assert_eq!(parse_hex_component("800"), Some(128));
        assert_eq!(parse_hex_component("8000"), Some(128));
    }

    /// Terminals answer OSC 10/11/4 with 16 bits per channel; each channel is
    /// scaled to 8 bits with rounding, not cut to its first two digits.
    #[test]
    fn scales_sixteen_bit_components_instead_of_truncating() {
        assert_eq!(parse_hex_component("ffff"), Some(255));
        assert_eq!(parse_hex_component("0000"), Some(0));
        // 0x00ff is 0.992 on the 8-bit scale; keeping the first two digits
        // would give 0.
        assert_eq!(parse_hex_component("00ff"), Some(1));
        assert_eq!(
            parse_default_color_response("\x1b]11;rgb:1e1e/1e1e/2e2e\x1b\\"),
            Some((
                DefaultColorKind::Background,
                RgbColor {
                    r: 0x1e,
                    g: 0x1e,
                    b: 0x2e,
                },
            ))
        );
    }
}
