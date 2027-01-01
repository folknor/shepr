//! Host input framing limits.

use std::time::Duration;

/// A single shell's held keys. Beyond this many simultaneous chords,
/// assume missing releases and end outstanding presses before the next.
pub(crate) const MAX_HELD_KEYS: usize = 128;

/// Idle time before an incomplete raw terminal key sequence is flushed.
///
/// A short delay keeps lone Escape responsive while allowing bytes from one
/// terminal write to arrive together.
pub const RAW_INPUT_IDLE_FLUSH_TIMEOUT: Duration = Duration::from_millis(10);

/// Wait this long before flushing a possible mouse sequence when host mouse
/// reporting is active; the interval accommodates fragmented reports.
pub const MOUSE_ACTIVE_ESCAPE_SEQUENCE_FLUSH_TIMEOUT: Duration = Duration::from_millis(150);

/// Wait this long before flushing a lone `ESC [` when host mouse reporting is
/// active: long enough for a mouse report split right after its introducer
/// (seen 33 ms apart), short enough that a legacy Alt+[ is not glued to the
/// next key.
pub const MOUSE_ACTIVE_CSI_INTRODUCER_FLUSH_TIMEOUT: Duration = Duration::from_millis(50);

/// How long a mouse report prefix is kept after it outlived keyboard timing
/// while the host sends Escape disambiguated (`CSI 27u`), so its tail can still
/// arrive (seen 350 ms late). Any other input ends the wait early.
pub const DISAMBIGUATED_MOUSE_TAIL_FLUSH_TIMEOUT: Duration = Duration::from_millis(500);

/// Largest accepted bracketed paste body in bytes, excluding both markers.
/// Reject the entire paste on overflow, including in a single complete read.
pub(crate) const MAX_PENDING_PASTE_BYTES: usize = 16 * 1024 * 1024;

/// How long an unfinished paste may go without a byte before the next read,
/// unless it ends the paste, rejects it. Terminals write a paste in one go, so
/// a stall this long means the terminator is probably lost. It is also the
/// spacing of the notice while input is still dropped.
pub(crate) const PASTE_STALL_TIMEOUT: Duration = Duration::from_secs(3);

/// Quiet time before Ctrl+C ends the wait for a rejected paste. It is above the
/// gaps inside a paste that still streams over a link, whose remaining lines
/// would otherwise be typed, and below the time it takes to read the notice.
pub(crate) const PASTE_RESUME_QUIET: Duration = Duration::from_millis(250);

/// How long an OSC host reply that an idle flush found unfinished, or an
/// overlong control sequence, may go without a byte before the framer stops
/// discarding its remainder. Far above
/// the tens of milliseconds seen between fragments over SSH and tmux, yet short
/// enough that a reply the link cut off cannot swallow what the user types next.
/// The check runs when input next arrives: that input is framed normally.
pub(crate) const HOST_COLOR_REPLY_IDLE_LIMIT: Duration = Duration::from_secs(1);

/// Number of color-query replies expected from the full host theme query.
///
/// The count includes every indexed palette entry plus foreground and
/// background replies.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the palette size plus two replies fits in u16"
)]
pub(crate) const MAX_HOST_COLOR_QUERY_REPLIES: u16 =
    shepr_core::limits::PALETTE_COLOR_COUNT as u16 + 2;

/// Maximum length of an orphaned SGR mouse tail accepted by the parser.
///
/// The bound covers decimal coordinates in a complete supported mouse report;
/// longer tails are not retained as plausible reports.
pub(crate) const MAX_ORPHANED_SGR_MOUSE_TAIL_BYTES: usize = 32;

/// Maximum bytes retained while discarding an incomplete terminal control tail.
///
/// The ceiling allows supported host replies to finish while bounding
/// malformed or unterminated control input.
pub(crate) const MAX_DISCARDED_CONTROL_TAIL_BYTES: usize = 128;

/// Maximum bytes retained for an incomplete CSI sequence.
///
/// A key report carries its text as decimal code points, so an input method
/// that commits a paragraph at once takes several thousand bytes. A CSI still
/// incomplete at this length is discarded through its final byte even when
/// that byte is already available in the same read, so reads split anywhere
/// give the same result.
pub(crate) const MAX_INCOMPLETE_CSI_BYTES: usize = 16 * 1024;

/// Scratch space shared by the startup and palette preview probes.
pub(crate) const PROBE_READ_BYTES: usize = 4096;
