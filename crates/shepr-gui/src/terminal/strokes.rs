//! Stroke ends lie on common cell edges. Font bearings and line spacing
//! would otherwise leave gaps in borders and full-screen applications.
use super::{Flags, Hsla, Tile, Window};
use shepr_protocol::WireStyle;
use shepr_term::UnderlineStyle;

// U+2500..U+257F, one nibble per arm in left, right, up, down order.
// 0 absent, 1 light, 2 heavy, 3 double. Diagonals use the font.
const ARMS: [u16; 128] = [
    0x1100, 0x2200, 0x0011, 0x0022, 0x1100, 0x2200, 0x0011, 0x0022, 0x1100, 0x2200, 0x0011, 0x0022,
    0x0101, 0x0201, 0x0102, 0x0202, 0x1001, 0x2001, 0x1002, 0x2002, 0x0110, 0x0210, 0x0120, 0x0220,
    0x1010, 0x2010, 0x1020, 0x2020, 0x0111, 0x0211, 0x0121, 0x0112, 0x0122, 0x0221, 0x0212, 0x0222,
    0x1011, 0x2011, 0x1021, 0x1012, 0x1022, 0x2021, 0x2012, 0x2022, 0x1101, 0x2101, 0x1201, 0x2201,
    0x1102, 0x2102, 0x1202, 0x2202, 0x1110, 0x2110, 0x1210, 0x2210, 0x1120, 0x2120, 0x1220, 0x2220,
    0x1111, 0x2111, 0x1211, 0x2211, 0x1121, 0x1112, 0x1122, 0x2121, 0x1221, 0x2112, 0x1212, 0x2221,
    0x2212, 0x2122, 0x1222, 0x2222, 0x1100, 0x2200, 0x0011, 0x0022, 0x3300, 0x0033, 0x0301, 0x0103,
    0x0303, 0x3001, 0x1003, 0x3003, 0x0310, 0x0130, 0x0330, 0x3010, 0x1030, 0x3030, 0x0311, 0x0133,
    0x0333, 0x3011, 0x1033, 0x3033, 0x3301, 0x1103, 0x3303, 0x3310, 0x1130, 0x3330, 0x3311, 0x1133,
    0x3333, 0x0101, 0x1001, 0x1010, 0x0110, 0x0000, 0x0000, 0x0000, 0x1000, 0x0010, 0x0100, 0x0001,
    0x2000, 0x0020, 0x0200, 0x0002, 0x1200, 0x0012, 0x2100, 0x0021,
];

impl Tile<'_> {
    pub(super) fn decorate(&self, style: WireStyle, ink: Hsla, window: &mut Window) {
        let t = self.scale.round().max(1.);
        let y = self.h - 2. * t;
        if style.flags.contains(Flags::CROSSED_OUT) {
            self.rect(window, ink, 0., (self.h / 2.).floor(), self.w, t);
        }
        match style.underline {
            UnderlineStyle::None => {}
            UnderlineStyle::Single => self.rect(window, ink, 0., y, self.w, t),
            UnderlineStyle::Double => {
                self.rect(window, ink, 0., y - t, self.w, t);
                self.rect(window, ink, 0., y + t, self.w, t);
            }
            kind => {
                let mut x = 0.;
                while x < self.w {
                    let (w, dy) = match kind {
                        UnderlineStyle::Curly => (t, ((x / t) % 4. - 2.).abs() - 1.),
                        UnderlineStyle::Dotted => (t, 0.),
                        _ => (3. * t, 0.),
                    };
                    self.rect(window, ink, x, y + dy * t, w.min(self.w - x), t);
                    x += w + if kind == UnderlineStyle::Curly { 0. } else { t };
                }
            }
        }
    }

    pub(super) fn stroke(&self, text: &str, ink: Hsla, focused: bool, window: &mut Window) -> bool {
        if text.len() != 3 {
            return false;
        }
        let Some(ch) = text.chars().next() else {
            return false;
        };
        let code = u32::from(ch);
        if (0x2800..=0x28ff).contains(&code) {
            // Braille spinners and plots need the same dot lattice in
            // every cell. Unicode adds the bottom two dots after the
            // original six, which are numbered down each column.
            let dot = (2. * self.scale).round().max(1.);
            for (bits, left) in [([1, 2, 4, 64], 0.25), ([8, 16, 32, 128], 0.75)] {
                let x = (left * self.w - dot / 2.).round();
                for (bit, top) in bits.into_iter().zip([0.125, 0.375, 0.625, 0.875]) {
                    if code & bit != 0 {
                        let y = (top * self.h - dot / 2.).round();
                        self.rect(window, ink, x, y, dot, dot);
                    }
                }
            }
            return true;
        }
        if (0x2580..=0x2595).contains(&code) {
            self.block(code, ink, window);
            return true;
        }
        let Some(&arms) = ARMS.get(code.wrapping_sub(0x2500) as usize) else {
            return false;
        };
        if arms == 0 {
            return false;
        }
        let t = (self.scale * if focused { 2. } else { 1. }).round().max(1.);
        let mid = |extent: f32| ((extent - t) * 0.5).floor();
        let (cx, cy) = (mid(self.w), mid(self.h));
        if (0x256d..=0x2570).contains(&code) {
            // Clip a rounded outline to one quadrant. The two straight
            // edges share the exact centres of adjacent box strokes.
            let left = matches!(code, 0x256d | 0x2570);
            let top = matches!(code, 0x256d | 0x256e);
            let x = if left { cx } else { cx + t - self.w * 2. };
            let y = if top { cy } else { cy + t - self.h * 2. };
            let bounds = self.bounds(x, y, self.w * 2., self.h * 2.);
            let mask = gpui::ContentMask {
                bounds: self.bounds(0., 0., self.w, self.h),
            };
            window.with_content_mask(Some(mask), |window| {
                window.paint_quad(gpui::quad(
                    bounds,
                    gpui::px(self.w * 0.5 / self.scale),
                    gpui::transparent_black(),
                    gpui::px(t / self.scale),
                    ink,
                    gpui::BorderStyle::Solid,
                ));
            });
            return true;
        }
        let count: u16 = match code {
            0x2504..=0x2507 => 3,
            0x2508..=0x250b => 4,
            0x254c..=0x254f => 2,
            _ => 1,
        };
        if count > 1 {
            let horizontal = arms > 0xff;
            let thickness = if code % 2 == 1 { 2. * t } else { t };
            let extent = if horizontal { self.w } else { self.h };
            let step = extent / f32::from(count);
            for i in 0..count {
                let start = (step * f32::from(i)).round();
                let len = (step - t).round().max(1.);
                if horizontal {
                    self.rect(window, ink, start, cy, len, thickness);
                } else {
                    self.rect(window, ink, cx, start, thickness, len);
                }
            }
            return true;
        }
        let weights = [arms >> 12, (arms >> 8) & 15, (arms >> 4) & 15, arms & 15];
        for (i, &weight) in weights.iter().enumerate() {
            if weight == 0 {
                continue;
            }
            let offsets: &[f32] = match weight {
                3 => &[-2., 2.],
                2 => &[0., 1.],
                _ => &[0.],
            };
            let across = if i < 2 { &weights[2..] } else { &weights[..2] };
            for &lane in offsets {
                // At a double corner the outer rail extends to the far
                // edge of the turn and the inner one stops short.
                let turn = match across {
                    [3, 0] if weight == 3 => lane,
                    [0, 3] if weight == 3 => -lane,
                    [3, 0] | [0, 3] => 2.,
                    [3, 3] if weight == 3 => -2.,
                    _ => 0.,
                } * t;
                let offset = lane * t;
                match i {
                    0 => self.rect(window, ink, 0., cy + offset, cx + t + turn, t),
                    1 => self.rect(window, ink, cx - turn, cy + offset, self.w - cx + turn, t),
                    2 => self.rect(window, ink, cx + offset, 0., t, cy + t + turn),
                    _ => self.rect(window, ink, cx + offset, cy - turn, t, self.h - cy + turn),
                }
            }
        }
        true
    }

    fn block(&self, code: u32, mut ink: Hsla, window: &mut Window) {
        let fraction = |n: u32, extent: f32| {
            (extent * f32::from(u16::try_from(n).unwrap_or_default()) / 8.).round()
        };
        let (w, h) = (self.w, self.h);
        match code {
            0x2580 => self.rect(window, ink, 0., 0., w, (h / 2.).round()),
            0x2581..=0x2588 => {
                let y = fraction(0x2588 - code, h);
                self.rect(window, ink, 0., y, w, h - y);
            }
            0x2589..=0x258f => self.rect(window, ink, 0., 0., fraction(0x2590 - code, w), h),
            0x2590 | 0x2595 => {
                let x = fraction(if code == 0x2590 { 4 } else { 7 }, w);
                self.rect(window, ink, x, 0., w - x, h);
            }
            0x2594 => self.rect(window, ink, 0., 0., w, fraction(1, h)),
            _ => {
                ink.a *= match code {
                    0x2591 => 0.25,
                    0x2592 => 0.5,
                    _ => 0.75,
                };
                self.rect(window, ink, 0., 0., w, h);
            }
        }
    }
}
