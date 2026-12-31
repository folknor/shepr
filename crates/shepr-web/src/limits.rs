use std::time::Duration;

/// The serving declaration holds three short fields.
pub(crate) const DECLARATION_BYTES: u64 = 16 * 1024;
pub(crate) const DEPLOY: Duration = Duration::from_secs(30);
pub(crate) const PROBE: Duration = Duration::from_secs(2);
pub(crate) const RETRY: Duration = Duration::from_millis(250);
pub(crate) const REPLY: u64 = 4096;
pub(crate) const MESSAGE: usize = 128 * 1024;
pub(crate) const OUTBOX: usize = 32;
pub(crate) const WRITE: Duration = Duration::from_secs(10);
pub(crate) const IDLE: Duration = Duration::from_secs(45);
pub(crate) const AUDIO: usize = 64;
// One 50 ms mono packet, or a shorter final packet.
pub(crate) const PCM_SAMPLES: usize = shepr_voice::SAMPLE_RATE / 20;
/// Recordings admitted at once. The second lets the owner record again while a
/// cancelled one is still stuck in the model.
pub(crate) const RECORDINGS: usize = 2;

/// At most one outstanding read. Leave command slots for reads and name
/// corrections even during a sustained stream of keypresses.
pub(crate) const PANE_REFRESH: Duration = Duration::from_millis(250);
pub(crate) const PANE_INPUTS: usize = 20;
/// How long one pane read may go unanswered. The page in fleet.js gives an open,
/// a takeover and an input the same time, each on its own clock, since the
/// socket itself can be what stopped answering.
pub(crate) const READ: Duration = Duration::from_secs(10);

// Leave room for takeover and close even with delayed pane input.
pub(crate) const CONTROL_RESERVE: usize = 4;
pub(crate) const FLEET_REQUESTS: usize = PANE_INPUTS + CONTROL_RESERVE + 2;
pub(crate) const MASTER_REQUESTS: usize = 1;
