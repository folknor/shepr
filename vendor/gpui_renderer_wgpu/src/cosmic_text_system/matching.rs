use gpui::FontStyle;

/// CSS Fonts 3, section 5.2, for GPUI's normal-width requests. Smaller
/// keys win. Keep the first face on ties, as in zed-font-kit 0.3.
pub(super) fn rank(
    style: FontStyle,
    weight: f32,
    width: u16,
    face_style: FontStyle,
    face_weight: u16,
) -> (bool, u16, u8, u8, u16) {
    use FontStyle::{Italic, Normal, Oblique};

    // OpenType width class 5 is normal. Try narrower before wider.
    let slope = match (style, face_style) {
        (a, b) if a == b => 0,
        (Normal | Italic, Oblique) | (Oblique, Italic) => 1,
        _ => 2,
    };
    let relative = f32::from(face_weight).total_cmp(&weight);
    // font-kit splits the 400..500 interval at 450. After the special
    // fallback, search lighter first through 500, heavier first above it.
    let group = if relative.is_eq() {
        0
    } else if ((400.0..450.0).contains(&weight) && face_weight == 500)
        || ((450.0..=500.0).contains(&weight) && face_weight == 400)
    {
        1
    } else if relative.is_lt() == (weight <= 500.0) {
        2
    } else {
        3
    };
    let order = if relative.is_lt() {
        u16::MAX - face_weight
    } else {
        face_weight
    };
    (width > 5, width.abs_diff(5), slope, group, order)
}

#[cfg(test)]
mod tests {
    use super::{FontStyle::*, rank};

    #[test]
    fn width_then_slope_then_weight() {
        let key = |width, style, weight| rank(Italic, 700.0, width, style, weight);
        assert!(key(5, Normal, 400) < key(4, Italic, 700));
        assert!(key(4, Normal, 400) < key(3, Italic, 700));
        assert!(key(1, Normal, 400) < key(6, Italic, 700));
        assert!(key(6, Normal, 400) < key(7, Italic, 700));
        assert!(key(5, Italic, 400) < key(5, Oblique, 700));
        assert!(key(5, Oblique, 400) < key(5, Normal, 700));
        for (style, second, last) in [(Normal, Oblique, Italic), (Oblique, Italic, Normal)] {
            let key = |s| rank(style, 400.0, 5, s, 400);
            assert!(key(style) < key(second) && key(second) < key(last));
        }
    }

    #[test]
    fn weight_preferences() {
        for (requested, first, second) in [
            (350.0, 200, 360),
            (400.0, 400, 500),
            (400.0, 500, 399),
            (449.5, 500, 400),
            (450.0, 400, 500),
            (475.0, 475, 400),
            (500.0, 400, 499),
            (500.0, 300, 501),
            (500.5, 700, 500),
            (650.0, 700, 800),
            (650.0, 600, 500),
        ] {
            let key = |w| rank(Normal, requested, 5, Normal, w);
            assert!(key(first) < key(second), "{requested}");
        }
    }
}
