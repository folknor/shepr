use std::time::Duration;

use roest::audio::SAMPLE_RATE;

pub(super) const MIN_SAMPLES: usize = SAMPLE_RATE / 4;
pub(super) const MAX_SAMPLES: usize = 120 * SAMPLE_RATE;
pub(super) const STALL: Duration = Duration::from_secs(3);
pub(super) const POLL_MS: u32 = 20;
pub(super) const BLOCK: usize = SAMPLE_RATE * POLL_MS as usize / 1000;
pub(crate) const SERVER_LIMIT: Duration = Duration::from_secs(5);
pub(crate) const MAX_PENDING_MESSAGES: usize = 256;
pub(crate) const MAX_FRAME: usize = 16 * 1024 * 1024;
pub(crate) const READ_BYTES: usize = 16 * 1024;
pub(crate) const MACHINE_ID_LIMIT: usize = 1024;
