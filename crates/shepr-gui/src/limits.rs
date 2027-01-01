//! Terminal sizing and cadence.
use std::time::Duration;

pub(crate) const BLINK_STEP: Duration = Duration::from_millis(250);
/// Actions waiting for the session worker, and the text they hold. Window
/// state, frame receipts and Close are always admitted.
pub(crate) const WINDOW_ACTIONS: usize = 256;
pub(crate) const WINDOW_ACTION_BYTES: usize = 8 * 1024 * 1024;
/// One question from OpenSSH or one answer, without the reply's newline.
pub(crate) const SSH_PROMPT_BYTES: usize = 4096;
/// Moves a question or answer that is already there. Never the time to answer.
pub(crate) const SSH_PROMPT_TRANSFER: Duration = Duration::from_secs(5);
pub(crate) const WORKER_SHUTDOWN: Duration = Duration::from_millis(100);
pub(crate) const LAYOUT_SETTLE: Duration = Duration::from_millis(60);
pub(crate) const LAYOUT_POLL: Duration = Duration::from_millis(160);
pub(crate) const LAYOUT_ACK: Duration = Duration::from_secs(2);
pub(crate) const LAYOUT_RETRY: Duration = Duration::from_millis(50);
/// Layout scripts kept to undo to, previous.lua and the older undo files.
/// More than one. Undo removes the last step when no older slot follows it.
pub(crate) const LAYOUT_HISTORY: usize = 8;
pub(crate) const MASTER_REPLY: Duration = Duration::from_secs(20);
pub(crate) const MASTER_STREAM: Duration = Duration::from_millis(100);
pub(crate) const MASTER_IDLE: Duration = Duration::from_secs(2);
pub(crate) const TYPING_PAUSE: Duration = Duration::from_secs(1);
pub(crate) const DRAFT_HISTORY_STEPS: usize = 100;
pub(crate) const DRAFT_HISTORY_BYTES: usize = 4 * 1024 * 1024;
/// Includes the lists of phrases and name triggers.
pub(crate) const PREFERENCE_BYTES: usize = 1024 * 1024;
/// How long a closed window waits for its last preference saves. Far more than
/// a working disk needs for them all.
pub(crate) const PREFERENCE_DRAIN: Duration = Duration::from_secs(5);
pub(crate) const FONT_QUERY: usize = 128;
pub(crate) const FONT_PROBES: usize = 7;
pub(crate) const COMMAND_QUERY: usize = 48;
pub(crate) const OPEN_PANE_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) const FRAME_EDGE: f32 = 6.;
pub(crate) const TITLE_HEIGHT: f32 = 28.;
/// What a sidebar keeps free at its edges, and how much further in its text,
/// dots and values stand.
pub(crate) const SIDEBAR_INSET: f32 = 8.;
pub(crate) const SIDEBAR_PAD: f32 = 10.;
/// How much of a list fades where it goes on.
pub(crate) const LIST_FADE: f32 = 10.;

pub(crate) const SHOT_TIMEOUT: Duration = Duration::from_secs(15);
pub(crate) const SHOT_NOTICE: Duration = Duration::from_secs(4);
pub(crate) const SHOT_PATH_BYTES: u64 = 4096;

/// Tail shown on explicit request in a Master conversation.
pub(crate) const PRIVATE_OUTPUT_BYTES: usize = 32 * 1024;

pub(crate) const MASTER_ROW_HEIGHT: f32 = 80.;
pub(crate) const MASTER_CACHE_PAGES: usize = 12;
pub(crate) const MASTER_PREVIEW_CHARS: usize = 180;
pub(crate) const MASTER_BAR_VISIBLE: Duration = Duration::from_millis(750);
pub(crate) const MASTER_COPY_NOTICE: Duration = Duration::from_millis(1400);

/// Only a slow link or a first lookup comes near this.
pub(crate) const NAME_WAIT: Duration = Duration::from_millis(400);
pub(crate) const VOICE_REPLY_WAIT: Duration = Duration::from_secs(3);
pub(crate) const VOCABULARY_BYTES: u32 = 160;
pub(crate) const PROMPTS: usize = 8;
/// Speech setup can load two models in a row, the one from the last session and
/// the chosen one. Each is hashed whole first, up to about 1 GB, which a cold
/// slow disk takes tens of seconds to read. Off cancels the wait at any time.
pub(crate) const SPEECH_SETUP: Duration = Duration::from_secs(120);
/// How soon a cancelled setup notices.
pub(crate) const SPEECH_SETUP_POLL: Duration = Duration::from_millis(100);
/// Saved words and diagnostics at which no new dictation starts. Results of
/// recordings already underway are always kept.
pub(crate) const REVIEW_BYTES: usize = 1024 * 1024;
/// Commands waiting for the listener. It takes them all with each microphone
/// block, so only a stalled one lets them pile up.
pub(crate) const LISTENER_COMMANDS: usize = 32;
pub(crate) const SPEECH_HOLD: Duration = Duration::from_millis(200);
pub(crate) const SPEECH_TAP: Duration = Duration::from_millis(350);

pub(crate) const SPEECH_CHORD_SETTLE: Duration = Duration::from_millis(35);

/// How often the build queue's clocks advance while it shows any.
pub(crate) const BUILD_TICK: Duration = Duration::from_secs(1);

pub(crate) const METER_INTERVAL: Duration = Duration::from_secs(1);
pub(crate) const METER_HISTORY: Duration = Duration::from_secs(5);

/// The scale of the whole window in percent, on top of the desktop's own.
pub(crate) const SCALE: std::ops::RangeInclusive<u16> = 50..=200;
pub(crate) const SCALE_DEFAULT: u16 = 100;
pub(crate) const SCALE_STEP: i16 = 10;

/// How long until a lost hrafnar watch is started again.
pub(crate) const RUN_RETRY: Duration = Duration::from_secs(10);
/// The longest line a watch may send. The first holds a whole conversation.
pub(crate) const RUN_LINE_BYTES: u64 = 64 * 1024 * 1024;
pub(crate) const RUN_ERROR_BYTES: u64 = 16 * 1024;
pub(crate) const RUN_QUEUE: usize = 8;
/// What one message, call or result shows before it is cut.
pub(crate) const RUN_TEXT_CHARS: usize = 20_000;
pub(crate) const RUN_SUMMARY_CHARS: usize = 160;
/// How many calls in a row are shown as one.
pub(crate) const RUN_FOLD_CALLS: usize = 5;
