//! Validate complete OSC bodies before vte can parse or buffer their effects.

use shepr_term::seq::parse_rgb_color;

use crate::limits::{MAX_HELD_OSC_BYTES, MAX_OSC_BYTES};

// limits-exempt: vte 0.15 stores sixteen OSC parameters, the command included.
const VTE_OSC_PARAMS: usize = 16;

/// Whether the parser may take a complete body straight from the child's
/// bytes, so that it need not be held apart from what surrounds it.
pub(super) fn passes_unchanged(body: &[u8]) -> bool {
    body.iter().all(|byte| *byte >= 0x20) && rewritten(body).is_none()
}

pub(super) fn validated(body: Vec<u8>) -> Vec<u8> {
    rewritten(&body).unwrap_or(body)
}

/// The body the parser gets instead, or None to give it this one.
fn rewritten(body: &[u8]) -> Option<Vec<u8>> {
    // The extra byte marks overflow of the separate framing allowance.
    if body.len() > MAX_HELD_OSC_BYTES {
        return Some(if body.starts_with(b"8;") {
            b"8;;".to_vec()
        } else {
            Vec::new()
        });
    }
    let mut fields = body.split(|byte| *byte == b';');
    let command = fields.next().unwrap_or_default();
    // vte keeps only its first parameters. A URI with further semicolons
    // would otherwise silently lose its suffix.
    if command == b"8"
        && (body.len() > MAX_OSC_BYTES
            || std::str::from_utf8(body).is_err()
            || fields.clone().nth(VTE_OSC_PARAMS - 1).is_some())
    {
        return Some(b"8;;".to_vec());
    }
    let palette = command == b"4";
    if !palette && !matches!(command, b"10" | b"11" | b"12") {
        return None;
    }

    // Keep indices, queries and invalid slots in place. vte 0.15 truncates
    // rgb: and shifts by an unchecked hash component length. Two hex digits
    // per channel are exact in both parsers.
    let mut output = command.to_vec();
    for (index, field) in fields.take(VTE_OSC_PARAMS - 1).enumerate() {
        output.push(b';');
        if (palette && index % 2 == 0) || field == b"?" {
            output.extend_from_slice(field);
        } else if let Some(rgb) = std::str::from_utf8(field).ok().and_then(parse_rgb_color) {
            output
                .extend_from_slice(format!("#{:02x}{:02x}{:02x}", rgb.r, rgb.g, rgb.b).as_bytes());
        } else {
            output.push(b'-');
        }
    }
    Some(output)
}
