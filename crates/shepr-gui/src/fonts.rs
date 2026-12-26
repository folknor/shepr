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
