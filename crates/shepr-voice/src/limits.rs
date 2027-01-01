use std::time::Duration;

pub use roest::audio::SAMPLE_RATE;
use roest::vad::FRAME_SAMPLES;

pub(super) const MIN_SAMPLES: usize = SAMPLE_RATE / 4;
pub const MAX_SAMPLES: usize = 120 * SAMPLE_RATE;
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

// Calibrated for roest's 32 ms frames. Durations must convert exactly.
// Keep sample-level fades independent of the frame grid.

const fn samples(ms: usize) -> usize {
    assert!((ms * SAMPLE_RATE).is_multiple_of(1000));
    ms * SAMPLE_RATE / 1000
}

const fn frames(ms: usize) -> usize {
    assert!(samples(ms).is_multiple_of(FRAME_SAMPLES));
    samples(ms) / FRAME_SAMPLES
}

pub(super) const MAX_REPETITIONS: usize = 4;
pub(super) const HISTORY: usize = frames(4160);
pub(super) const MIN_SPEECH: usize = frames(96);
pub(super) const PAUSE: usize = frames(384);
pub(super) const PRE: usize = frames(256);

// Estimate the quieter of recent and long-term room noise, excluding
// the last second (rounded up to a frame). Power includes the current frame.
pub(super) const ROOM_HISTORY: usize = frames(60000);
pub(super) const ROOM_SKIP: usize = frames(1024);
pub(super) const ROOM_RECENT: usize = frames(3968);
pub(super) const ROOM_PERCENTILE: (usize, usize) = (9, 10);
pub(super) const ROOM_GAIN: f32 = 2.5;
pub(super) const POWER_RADIUS: usize = frames(96);
pub(super) const MIN_LOUD: usize = frames(128);
pub(super) const QUIET_TAIL: usize = frames(128);

// The peak is at a fixed offset in the inspection window. Only the
// last LEAD frames before it enter the isolated decode.
pub(super) const LEAD: usize = frames(288);
pub(super) const PEAK: usize = frames(672);
pub(super) const AFTER_PEAK: usize = frames(320);
pub(super) const SPAN: usize = PEAK + 1 + AFTER_PEAK;
pub(super) const RADIUS: usize = frames(128);
pub(super) const SURROUNDINGS: usize = SPAN - (2 * RADIUS + 1);
pub(super) const PEAK_FLOOR: f32 = 0.001;
pub(super) const MAX_ROOM_MULTIPLE: f32 = 50.;
pub(super) const BACKGROUND_RATIO: f32 = 10.;
pub(super) const NEIGHBOR_RATIO: f32 = 2.5;
pub(super) const SHOULDER_RATIO: f32 = 8.;
pub(super) const SHOULDER: usize = frames(96);
pub(super) const VOWEL_RADIUS: usize = frames(64);
pub(super) const FULL_BAND: usize = samples(60);
pub(super) const CROSSFADE: usize = samples(25);
pub(super) const FADE_END: usize = samples(160);
pub(super) const FADE_LENGTH: usize = samples(50);
pub(super) const RECENTER: usize = samples(80);
pub(super) const FIRST_ORDER: usize = 3;
pub(super) const RETRY_ORDER: usize = 4;

const _: () = {
    assert!(MAX_REPETITIONS > 0 && MIN_SPEECH > 0 && PAUSE > 0);
    assert!(PRE + MIN_SPEECH + PAUSE <= HISTORY);
    assert!(ROOM_RECENT > 0 && ROOM_SKIP + ROOM_RECENT <= ROOM_HISTORY);
    assert!(ROOM_PERCENTILE.0 < ROOM_PERCENTILE.1);
    assert!(MIN_LOUD + QUIET_TAIL <= HISTORY && QUIET_TAIL <= PAUSE);
    assert!(SPAN <= HISTORY && LEAD <= PEAK && POWER_RADIUS <= AFTER_PEAK);
    assert!(RADIUS < PEAK && RADIUS < AFTER_PEAK);
    assert!(SHOULDER > 0 && VOWEL_RADIUS + SHOULDER <= LEAD);
    assert!(VOWEL_RADIUS + SHOULDER <= AFTER_PEAK);
    assert!(RECENTER > FRAME_SAMPLES / 2 && RECENTER <= LEAD * FRAME_SAMPLES);
    assert!(CROSSFADE > 0 && FADE_LENGTH > 0 && FADE_LENGTH <= FADE_END);
    assert!(FULL_BAND + CROSSFADE <= FADE_END - FADE_LENGTH);
    assert!(RECENTER + FADE_END <= AFTER_PEAK * FRAME_SAMPLES);
};

pub(super) const CHECK_TIMEOUT: Duration = Duration::from_secs(2);
pub const MAX_RECORDINGS: usize = 3;
/// Phrase checks of recordings that may wait behind the running one. Each
/// holds up to `HISTORY` frames, and a final waits for its own checks.
pub(super) const WAITING_CHECKS: usize = 4;
