//! Provisional desktop defaults until the window has theme settings.
use shepr_protocol::{ChromeRole, WireColor};

// limits-exempt: default terminal background in packed RGB format.
pub(crate) const BACKGROUND: u32 = 0x14181e;
// limits-exempt: default terminal foreground in packed RGB format.
pub(super) const FOREGROUND: u32 = 0xe5ecf3;
const ANSI: [u32; 16] = [
    0x101218, 0xea7885, 0x98ce8b, 0xe4be74, 0x7faefa, 0xc097ef, 0x68c8d6, 0xc5ceda, 0x717e92,
    0xff929e, 0xb7eea9, 0xffdd92, 0xa4c7ff, 0xdebcff, 0x98ecf6, 0xffffff,
];

fn indexed(index: u8) -> u32 {
    let i = u32::from(index);
    match index {
        0..=15 => ANSI[usize::from(index)],
        16..=231 => {
            let channel = |v| if v == 0 { 0 } else { 55 + 40 * v };
            let n = i - 16;
            channel(n / 36) << 16 | channel(n / 6 % 6) << 8 | channel(n % 6)
        }
        _ => (8 + 10 * (i - 232)) * 0x010101,
    }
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
            ChromeRole::Border | ChromeRole::ScrollThumb => 0x687987,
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
