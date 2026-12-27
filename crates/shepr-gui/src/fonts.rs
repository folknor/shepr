//! Shipped terminal faces. Distribute both notices in fonts/ with the binary.
pub(super) fn install(cx: &gpui::App) {
    let fonts: &[&'static [u8]] = &[
        include_bytes!("fonts/JetBrainsMono-Regular.ttf"),
        include_bytes!("fonts/JetBrainsMono-Bold.ttf"),
        include_bytes!("fonts/JetBrainsMono-Italic.ttf"),
        include_bytes!("fonts/JetBrainsMono-BoldItalic.ttf"),
        include_bytes!("fonts/Twemoji.ttf"),
    ];
    cx.text_system()
        .add_fonts(
            fonts
                .iter()
                .copied()
                .map(std::borrow::Cow::Borrowed)
                .collect(),
        )
        .expect("bundled terminal fonts");
}

// Cosmic's automatic fallback can miss installed symbol faces, especially
// on styled runs. Prefer fixed-width symbols before general-purpose faces.
pub(super) fn symbols() -> gpui::FontFallbacks {
    static FONTS: std::sync::OnceLock<gpui::FontFallbacks> = std::sync::OnceLock::new();
    FONTS
        .get_or_init(|| {
            gpui::FontFallbacks::from_fonts(
                [
                    "Iosevka Term",
                    "IosevkaTerm Nerd Font",
                    "Noto Sans Symbols 2",
                    "Noto Sans Symbols",
                    "DejaVu Sans Mono",
                    "DejaVu Sans",
                    "shepr Emoji Set",
                ]
                .map(String::from)
                .into(),
            )
        })
        .clone()
}

// Minimal installations may have no symbol fonts. Only substitute at
// paint time, after trying the real character. These shapes are in the
// bundled JetBrains Mono face, including the play triangle for Claude.
pub(super) fn substitute(text: &str) -> &'static str {
    match text {
        "\u{23f5}" => "\u{25b6}",
        "\u{23f4}" => "\u{25c0}",
        "\u{23f8}" => "II",
        "\u{23fa}" => "\u{25cf}",
        "\u{23bf}" => "\u{2514}",
        "\u{25a0}" | "\u{25fc}" => "\u{25aa}",
        "\u{25fb}" => "\u{25ab}",
        "\u{2714}" => "\u{2713}",
        "\u{21c6}" => "\u{2194}",
        "\u{2733}" | "\u{273b}" | "\u{273d}" | "\u{2722}" => "\u{2736}",
        _ => "\u{fffd}",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn claude_footer_fits_the_original_cells() {
        for ch in ["\u{23f5}", "\u{23bf}", "\u{23fa}"] {
            let replacement = super::substitute(ch);
            assert_ne!(replacement, "\u{fffd}");
            assert_eq!(shepr_term::width::text_width(replacement), 1);
        }
    }
}

// Exercise the vendored matcher in workspace tests.
#[cfg(test)]
#[path = "../../../vendor/gpui_renderer_wgpu/src/cosmic_text_system/matching.rs"]
mod matching;
