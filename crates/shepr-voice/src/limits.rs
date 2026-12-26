use std::time::Duration;

use roest::audio::SAMPLE_RATE;

pub(super) const MIN_SAMPLES: usize = SAMPLE_RATE / 4;
pub(super) const MAX_SAMPLES: usize = 120 * SAMPLE_RATE;
pub(super) const STALL: Duration = Duration::from_secs(3);
pub(super) const POLL_MS: u32 = 20;
pub(super) const BLOCK: usize = SAMPLE_RATE * POLL_MS as usize / 1000;
pub(super) const PERIOD_US: u32 = POLL_MS * 1000;
pub(super) const BUFFER_US: u32 = 10 * PERIOD_US;
