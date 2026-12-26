//! The desktop is a dark terminal host. Report exactly the colours we paint.
use shepr_protocol::{ChromeRole, WireColor};

// limits-exempt: default terminal background in packed RGB format.
pub(crate) const BACKGROUND: u32 = 0x11161d;
// limits-exempt: default terminal foreground in packed RGB format.
pub(crate) const FOREGROUND: u32 = 0xd6dee8;
const ANSI: [u32; 16] = [
    0x202832, 0xf18486, 0x8bce9d, 0xe7be7e, 0x80b8ff, 0xbfa2ef, 0x68caca, 0xc1cbd6, 0x818fa1,
    0xffa49e, 0xb0e7b5, 0xffdc9a, 0xa4ceff, 0xd9baff, 0x91e2df, 0xf1f5fa,
];

fn unpack(value: u32) -> shepr_term::RgbColor {
    let [_, r, g, b] = value.to_be_bytes();
    shepr_term::RgbColor { r, g, b }
}

pub(crate) fn theme() -> [shepr_protocol::ClientHostThemeUpdate; 4] {
    use shepr_protocol::ClientHostThemeUpdate as Update;
    use shepr_term::host::DefaultColorKind;
    let background = unpack(BACKGROUND);
    [
        Update::DefaultColor {
            kind: DefaultColorKind::Background,
            color: background,
        },
        Update::DefaultColor {
            kind: DefaultColorKind::Foreground,
            color: unpack(FOREGROUND),
        },
        Update::PaletteColors((0..=u8::MAX).map(|i| (i, unpack(indexed(i)))).collect()),
        Update::Appearance(background.appearance()),
    ]
}

fn indexed(index: u8) -> u32 {
    if let Some(&value) = ANSI.get(usize::from(index)) {
        return value;
    }
    let shepr_term::RgbColor { r, g, b } = shepr_term::default_palette_color(index);
    u32::from_be_bytes([0, r, g, b])
}

pub(super) fn color(value: WireColor, default: u32) -> u32 {
    use WireColor::*;
    match value {
        Reset => default,
        Black => ANSI[0],
        Red => ANSI[1],
        Green => ANSI[2],
        Yellow => ANSI[3],
        Blue => ANSI[4],
        Magenta => ANSI[5],
        Cyan => ANSI[6],
        Gray => ANSI[7],
        DarkGray => ANSI[8],
        LightRed => ANSI[9],
        LightGreen => ANSI[10],
        LightYellow => ANSI[11],
        LightBlue => ANSI[12],
        LightMagenta => ANSI[13],
        LightCyan => ANSI[14],
        White => ANSI[15],
        Indexed(i) => indexed(i),
        Rgb(r, g, b) => u32::from_be_bytes([0, r, g, b]),
        Chrome(role) => match role {
            ChromeRole::BorderFocused | ChromeRole::ScrollThumbFocused => 0x78d5bd,
            ChromeRole::Border | ChromeRole::ScrollThumb => 0x394654,
            ChromeRole::ScrollTrack => 0x232b35,
            ChromeRole::ScrollTrackFocused => 0x304353,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn xterm_cube_and_grey_ramp() {
        assert_eq!(indexed(16), 0);
        assert_eq!(indexed(67), 0x5f87af);
        assert_eq!(indexed(231), 0xffffff);
        assert_eq!(indexed(232), 0x080808);
        assert_eq!(indexed(255), 0xeeeeee);
    }
}
