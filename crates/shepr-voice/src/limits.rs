use std::time::Duration;

use roest::audio::SAMPLE_RATE;

pub(super) const MIN_SAMPLES: usize = SAMPLE_RATE / 4;
pub(super) const MAX_SAMPLES: usize = 120 * SAMPLE_RATE;
/// How long a final decode may take. Whisper encodes at least one 30 second
/// window however short the recording is, so a busy or slow host needs a floor.
/// Past that, allow decoding at half real time. Giving up loses the words, so
/// this only has to catch a decoder that has stopped.
pub(super) fn final_wait(samples: usize) -> Duration {
    Duration::from_secs(60) + Duration::from_secs((2 * samples / SAMPLE_RATE) as u64)
}
pub(super) const STALL: Duration = Duration::from_secs(3);
pub(super) const POLL_MS: u32 = 20;
pub(super) const BLOCK: usize = SAMPLE_RATE * POLL_MS as usize / 1000;
pub(crate) const SERVER_LIMIT: Duration = Duration::from_secs(5);
pub(crate) const MAX_PENDING_MESSAGES: usize = 256;
pub(crate) const MAX_FRAME: usize = 16 * 1024 * 1024;
pub(crate) const READ_BYTES: usize = 16 * 1024;
pub(crate) const MACHINE_ID_LIMIT: usize = 1024;
pub(super) const HISTORY: usize = 130;
pub(super) const LEAD: usize = 9;
pub(super) const PAUSE: usize = 12;
pub(super) const PRE: usize = 8;
pub(super) const SPAN: usize = 32;
pub(super) const PEAK: usize = 21;
pub(super) const RADIUS: usize = 4;
pub(super) const SURROUNDINGS: usize = SPAN - (2 * RADIUS + 1);
pub(super) const CHECK_TIMEOUT: Duration = Duration::from_secs(2);
pub(super) const MAX_RECORDINGS: usize = 3;
/// Phrase checks of recordings that may wait behind the running one. Each
/// holds up to `HISTORY` frames, and a final waits for its own checks.
pub(super) const WAITING_CHECKS: usize = 4;
