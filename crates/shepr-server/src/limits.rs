//! Timeouts, intervals, retry schedules and capacity bounds of the server.

use std::time::Duration;

/// Leave time in the five second usage read for file IO and cleanup.
pub(crate) const CLAUDE_HELPER_TIMEOUT: Duration = Duration::from_secs(4);
/// Reject noisy helpers and follow hrafnar's minimum token length.
pub(crate) const CLAUDE_TOKEN_BYTES: usize = 4096;
pub(crate) const CLAUDE_TOKEN_MIN: usize = 32;

// ---------------------------------------------------------------------------
// Session saves and checkpoints
// ---------------------------------------------------------------------------

/// Coalesce ordinary session writes to avoid saving on every event.
pub(crate) const SESSION_SAVE_DEBOUNCE: Duration = Duration::from_secs(5);

/// Limit debounce postponement while layout mutations continue.
pub(crate) const SESSION_SAVE_MAX_AGE: Duration = Duration::from_secs(30);

/// How often every pane running Claude or Codex is scanned for the config
/// directory its agent uses, while a client is attached. A change of a
/// pane's agent triggers a scan at once.
pub(crate) const USAGE_DISCOVERY_INTERVAL: Duration = Duration::from_secs(60);

/// Most discovery scans alive at once, stuck ones included: a `/proc` read
/// has no time bound, so a scan that hangs keeps its slot until it ends.
pub(crate) const MAX_USAGE_DISCOVERY_SCANS: usize = 2;

/// How long one discovery scan may take before its result is no longer
/// accepted. Its thread keeps its slot until it really ends.
pub(crate) const USAGE_DISCOVERY_SCAN_DEADLINE: Duration = Duration::from_secs(5);

/// First delay before a pane whose scan was uncertain is scanned again; it
/// doubles per uncertain scan up to the discovery interval.
pub(crate) const USAGE_DISCOVERY_RETRY_START: Duration = Duration::from_secs(5);

/// How soon the loop looks again while discovery scans are running, so
/// their results are taken without an event to carry them.
pub(crate) const USAGE_DISCOVERY_POLL: Duration = Duration::from_secs(1);

/// How often the server reads the usage worker's latest snapshot.
pub(crate) const USAGE_SNAPSHOT_READ_INTERVAL: Duration = Duration::from_secs(10);
/// First session-save retry: prompt recovery without a busy loop.
pub(crate) const SESSION_SAVE_RETRY_MIN: Duration = Duration::from_millis(250);
/// Longest session-save retry, limiting failing-disk pressure.
pub(crate) const SESSION_SAVE_RETRY_MAX: Duration = Duration::from_secs(30);
/// First retry of a failed pane-exit or host-shutdown checkpoint, independent
/// of ordinary autosaves. Each later retry doubles it, and
/// `CHECKPOINT_MAX_FAILURES` alone bounds the schedule, so there is no cap.
/// The attempts themselves are unbounded filesystem IO, so the schedule's sum
/// is not a bound on how long a checkpoint holds logind's shutdown delay.
pub(crate) const CHECKPOINT_RETRY_MIN: Duration = Duration::from_millis(250);
/// Repeated failed critical checkpoints release shutdown delay or exited panes;
/// persistence must not stall either indefinitely.
pub(crate) const CHECKPOINT_MAX_FAILURES: u8 = 3;

// ---------------------------------------------------------------------------
// Event loop channels and per-pass fairness
// ---------------------------------------------------------------------------

/// Buffer app events while rendering, enough for bursts without an
/// unbounded queue of stale state transitions.
pub(crate) const APP_EVENT_CHANNEL_CAPACITY: usize = 256;
/// Bounded queue capacity for events forwarded from client threads.
pub(crate) const SERVER_EVENT_CHANNEL_CAPACITY: usize = 64;
/// Bound queued API requests to the number of app-bound API requests in
/// flight. Each has at most one request in the queue at a time, and timed-out
/// connection workers keep their app slots until the request is resolved or
/// dropped. A full queue is refused as `endpoint_busy`, matching app-slot
/// admission. A refused agent hook report is dropped, as it is when the server
/// is down.
pub(crate) const API_REQUEST_CHANNEL_CAPACITY: usize = shepr_api::MAX_APP_REQUESTS_IN_FLIGHT;

// The three drain limits below share one purpose: each source of loop work
// gets a bounded share of a pass, so no source starves the others.

/// Limit app events per loop pass so clients still get service.
pub(crate) const APP_EVENT_DRAIN_LIMIT: usize = 64;
/// Limit server events per loop pass so API and scheduled work still get service.
pub(crate) const SERVER_EVENT_DRAIN_LIMIT: usize = 64;
/// Limit API requests per loop pass so client and scheduled work still get service.
pub(crate) const API_REQUEST_DRAIN_LIMIT: usize = 64;

// ---------------------------------------------------------------------------
// Loop cadence
// ---------------------------------------------------------------------------

/// Minimum spacing between renders, matching a typical display refresh
/// cadence: rendering faster only produces frames no screen can show, while
/// output bursts coalesce into the next frame.
pub(crate) const MIN_RENDER_INTERVAL: Duration = Duration::from_millis(16);
/// Refresh shell cwd projections periodically when no OSC 7 report arrives.
pub(crate) const SHELL_CWD_REFRESH_INTERVAL: Duration = Duration::from_secs(1);
/// Refresh Git ahead/behind status periodically while any shell connection is
/// attached, presenting a surface or not, keeping it fresh without probing on
/// every render.
pub(crate) const GIT_REMOTE_STATUS_REFRESH_INTERVAL: Duration = Duration::from_millis(1500);
/// Check an in-flight refresh for lost completion or stalled progress.
pub(crate) const GIT_LOST_REFRESH_CHECK_INTERVAL: Duration = Duration::from_millis(1500);
/// Rediscover repository roots periodically so external cwd changes settle.
pub(crate) const GIT_REPO_DISCOVERY_REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// First retry after automatic workspace creation fails, such as when the
/// configured shell stops resolving after server launch.
pub(crate) const DEFAULT_WORKSPACE_RETRY_MIN: Duration = Duration::from_millis(250);
/// Cap on the doubling retry delay of automatic workspace creation, so it
/// still recovers soon after the shell or working directory becomes usable.
pub(crate) const DEFAULT_WORKSPACE_RETRY_MAX: Duration = Duration::from_secs(30);

// ---------------------------------------------------------------------------
// Client connections
// ---------------------------------------------------------------------------

/// Total time a client gets to deliver its complete handshake frame.
///
/// This is a single deadline across every read of the hello, not a per-read idle
/// timeout: `shepr_platform::ipc::LocalStreamDeadlineReader` polls for readiness with only
/// the time left before each read, so a peer trickling bytes cannot
/// hold the handshake thread open. The deadline stays below
/// `HANDSHAKE_CLOSE_BOUND`, leaving room for OS timer slack, thread scheduling,
/// and cleanup overhead.
pub(crate) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(4);
/// How soon after its accept a connection that has not completed its handshake
/// is closed.
const HANDSHAKE_CLOSE_BOUND: Duration = Duration::from_secs(5);

const _: () = assert!(HANDSHAKE_TIMEOUT.as_millis() < HANDSHAKE_CLOSE_BOUND.as_millis());
/// Maximum time a client stream writer may make no progress before disconnecting it.
pub(crate) const CLIENT_WRITE_STALL_TIMEOUT: Duration = Duration::from_secs(5);

/// Bound each client's outstanding control messages, including the message
/// currently being written to its socket. Control messages do not coalesce, and
/// a healthy client can see bursts of them (a snapshot per changed projection
/// while a pane animates its title, a run of clipboard writes, mode updates on
/// reconnect), so the count sits well above a burst; the byte bound below is
/// what holds memory.
pub(crate) const CLIENT_CONTROL_QUEUE_MAX_ITEMS: usize = 1024;
/// Bound control memory per client even when a peer reads slowly but continues
/// to make enough progress to stay inside the socket stall timeout. The
/// endpoint response and held reply bounds below derive from it.
pub(crate) const CLIENT_CONTROL_QUEUE_MAX_BYTES: usize = 16 * 1024 * 1024;
/// Frames needed to carry a full control queue of endpoint response bytes.
const MAX_ENDPOINT_RESPONSE_FRAME_COUNT: usize =
    CLIENT_CONTROL_QUEUE_MAX_BYTES.div_ceil(shepr_protocol::MAX_FRAME_SIZE);
/// Encoded size cap of one endpoint response, leaving room for frame prefixes.
pub(crate) const MAX_ENDPOINT_RESPONSE_ENCODED_BYTES: usize =
    CLIENT_CONTROL_QUEUE_MAX_BYTES - std::mem::size_of::<u32>() * MAX_ENDPOINT_RESPONSE_FRAME_COUNT;
/// Most endpoint replies held for one client until their release. A
/// same-build client has one command in flight per endpoint, so a legitimate
/// backlog is one or two entries; a client past this is dropped, not
/// buffered for.
pub(crate) const MAX_HELD_ENDPOINT_REPLIES: usize = 64;
/// Most framed reply bytes held for one client. A held reply
/// drains into the control lane, whose own byte budget is this size.
pub(crate) const MAX_HELD_ENDPOINT_REPLY_BYTES: usize = CLIENT_CONTROL_QUEUE_MAX_BYTES;

// ---------------------------------------------------------------------------
// Copy mode
// ---------------------------------------------------------------------------

/// Refuse oversized copy-mode queries to bound search work per request.
pub(crate) const MAX_QUERY_BYTES: usize = shepr_protocol::MAX_SEARCH_TEXT_BYTES;
/// Limit copy-mode matches to bound each response.
pub(crate) const MAX_RETURNED_MATCHES: usize = 1024;

// ---------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------

/// How long a workspace's geometry must hold before its panes' terminal grids
/// and PTYs follow a resize that may be one step of a gesture (a split border
/// or host window being dragged, ratio commands replayed from a slow link).
/// Every PTY resize sends its child a SIGWINCH, and a shell redraws its prompt
/// on each one; the terminal reflows wrapped lines in between, so a burst of
/// them leaves stacked prompt fragments behind. Long enough to span the gaps
/// between a drag's steps (the client's drag send throttle is several times
/// shorter), short enough that the pane settles about when the pointer stops.
/// Layout and drawing follow at once; only the resize waits.
pub(crate) const PANE_RESIZE_SETTLE: Duration = Duration::from_millis(120);

/// The fraction of a split one keyboard resize step moves its edge by.
pub(crate) const PANE_RESIZE_STEP: shepr_core::layout::RatioDelta =
    shepr_core::layout::RatioDelta::new(0.05);

// ---------------------------------------------------------------------------
// Startup and shutdown
// ---------------------------------------------------------------------------

/// Give Tokio tasks a short time to stop after a failed startup; teardown continues
/// even if a task is stuck.
pub(crate) const TOKIO_RUNTIME_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(100);
/// How long server exit waits for pane teardowns, including the mux's
/// scan allowance derived from its signal sequence. Session scans remain
/// unbounded, so unfinished panes are reported when this allowance expires.
pub(crate) const PANE_TEARDOWN_WAIT: Duration = shepr_mux::pane::PaneTeardownTracker::SHUTDOWN_WAIT;
/// Upper bound on the wait for client writers to flush their shutdown frames.
pub(crate) const SHUTDOWN_FLUSH_TIMEOUT: Duration = Duration::from_secs(1);
/// Upper bound on the wait, before the socket goes, for accepted stop
/// requests to write the answer that carries the final save result. An answer
/// is one short line to a local peer; the bound only matters for a peer that
/// stopped reading.
pub(crate) const STOP_ANSWER_WAIT: Duration = Duration::from_secs(1);
/// How long shutdown waits for a write of the remembered usage sources before
/// it releases the data directory's lease.
pub(crate) const USAGE_WRITER_WAIT: Duration = Duration::from_secs(1);
/// How long a transport thread waits for a client it could not register to
/// receive its shutdown frame.
pub(crate) const UNREGISTERED_SHUTDOWN_FLUSH_TIMEOUT: Duration = Duration::from_secs(1);
/// Poll spacing while that transport thread waits for the flush.
pub(crate) const UNREGISTERED_SHUTDOWN_FLUSH_POLL_INTERVAL: Duration = Duration::from_millis(5);
/// Initial delay after the logind shutdown signal stream is lost. The delay
/// retries promptly while avoiding a reconnect spin.
pub(crate) const SHUTDOWN_RECONNECT_INITIAL_DELAY: Duration = Duration::from_secs(1);
/// Maximum delay while reconnecting after the logind shutdown signal stream is
/// lost. The cap bounds recovery latency while keeping repeated failures
/// inexpensive.
pub(crate) const SHUTDOWN_RECONNECT_MAX_DELAY: Duration = Duration::from_secs(60);
/// A watch must stay connected this long before its reconnect failure streak resets.
pub(crate) const SHUTDOWN_RECONNECT_STABLE_TIME: Duration = Duration::from_secs(60);

/// Leave space for Claude's notification framing and hook output limits.
pub(crate) const DRIVE_PROMPT_BYTES: usize = 4096;
/// Bound unresponsive hook connections and writes.
pub(crate) const DRIVE_IO: Duration = Duration::from_secs(3);

/// Mark cached usage stale after two missed polling cycles.
pub(crate) const USAGE_STALE_SECONDS: u64 = 12 * 60;
/// Accounts whose limits, as read from Claude's replies, are kept. A changed
/// login counts as another account until its last figures reset.
pub(crate) const REPLY_LIMIT_ACCOUNTS: usize = 8;

// Master sessions. Limit a single model or drive call and the chain of
// automatic observations it may trigger before returning to the owner.
pub(crate) const MASTER_CALL: Duration = Duration::from_secs(180);
pub(crate) const MASTER_PREVIEW: Duration = Duration::from_secs(5);
pub(crate) const MASTER_STEPS: usize = 12;
/// Most sends in one batch. Each costs two steps, itself and its receipt wait,
/// and the first needs at least one lookup in the same turn.
pub(crate) const MASTER_BATCH: usize = (MASTER_STEPS - 1) / 2;
/// Longest part of a failed bz call's own words that is reported.
pub(crate) const BZ_REASON_CHARS: usize = 240;
/// A longer word in those words can be a token, so it is left out.
pub(crate) const BZ_REASON_WORD: usize = 32;
/// Linux refuses an argument of twice this. Bodies go over stdin instead.
pub(crate) const BZ_ARGUMENT_BYTES: usize = 65_535;
pub(crate) const MASTER_CONTEXT: usize = 256 * 1024;
/// Largest new journal record, newline included, with room for JSON escaping and
/// nested reports. Complete older records above it are still read.
pub(crate) const MASTER_RECORD: usize = 64 * 1024 * 1024;
/// Pipe read size.
pub(crate) const DEPLOY_CHUNK: usize = 8192;
pub(crate) const DEPLOY_POLL: Duration = Duration::from_millis(500);
/// How long a deploy record may stay unreadable before its outcome is settled
/// as unknown and Master is free again.
pub(crate) const DEPLOY_UNREADABLE: Duration = Duration::from_secs(60);
/// A signed process status and a newline, with room to spare.
pub(crate) const DEPLOY_EXIT_BYTES: usize = 16;
pub(crate) const MASTER_OUTPUT: usize = shepr_api::MASTER_REPORT_BYTES;
pub(crate) const MASTER_STREAM_LINE: u64 = 2 * 1024 * 1024;

/// Short fallback after a refused native resume.
pub(crate) const MASTER_RECAP_CHARS: usize = 400;
pub(crate) const MASTER_RECAP_MESSAGES: usize = 6;

/// Read-only names work never holds up pane commands or shutdown.
pub(crate) const NAME_LOOKUP_TIMEOUT: Duration = Duration::from_secs(3);
/// Profile resolution has its own deadline before any launch can begin.
pub(crate) const PROFILE_LOOKUP_TIMEOUT: Duration = Duration::from_secs(3);
pub(crate) const NAME_INDEX_AGE: Duration = Duration::from_secs(15);
/// A match accepts an older index than a refresh does.
pub(crate) const NAME_MATCH_AGE: Duration = Duration::from_secs(600);
/// Admitted background requests of one kind (`BackgroundWork`) whose result has
/// not run yet. The kinds are counted apart, so a stuck filesystem read or a
/// stalled Master history cannot refuse the others.
pub(crate) const COMPLETIONS_PER_KIND: usize = 32;
/// Reports already have an API app slot. Allow every one to be a report.
pub(crate) const REPORT_COMPLETIONS: usize = shepr_api::MAX_APP_REQUESTS_IN_FLIGHT;
/// A channel this long takes every admitted result without waiting.
pub(crate) const COMPLETION_SLOTS: usize = 3 * COMPLETIONS_PER_KIND + REPORT_COMPLETIONS;
/// Total spelling bytes and records per cached index, including path prefixes.
/// These and the alias limits leave the largest checkout of the owner's hosts
/// several times its size. A project past one keeps a partial index.
pub(crate) const NAME_INDEX_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const NAME_ENTRIES: usize = 100_000;
pub(crate) const NAME_DEPTH: usize = 64;
/// Suffixes and stems, counting source bytes before Unicode folding.
pub(crate) const NAME_ALIASES: usize = 400_000;
pub(crate) const NAME_ALIAS_BYTES: usize = 16 * 1024 * 1024;
/// Alias visits and comparison steps actually taken across one utterance. A
/// long dictation in a large checkout needs tens of millions. At about a
/// nanosecond each this ends inside the second that a client waits.
pub(crate) const NAME_WORK: usize = 256_000_000;
/// Consecutive spoken words that can together name one thing.
pub(crate) const NAME_WORDS: usize = 16;
/// Longest folded spelling that is compared by edit distance.
pub(crate) const NAME_DISTANCE_BYTES: usize = 64;
/// Name indexes kept.
pub(crate) const NAME_CACHE_KEYS: usize = 8;
/// Live keys per independent pool of refreshes, cached matches and starts.
pub(crate) const NAME_LOOKUP_LANES: usize = 8;
/// Largest vocabulary returned for recognition.
pub(crate) const NAME_VOCABULARY_BYTES: u32 = 4096;

/// How long a conversation file that could not be opened is left alone.
pub(crate) const MASTER_REOPEN: Duration = Duration::from_secs(10);
pub(crate) const MASTER_INTERRUPT_GRACE: Duration = Duration::from_secs(2);

/// Pause before following the brokkr lock again after its stream ended.
pub(crate) const BUILD_RETRY: Duration = Duration::from_secs(5);
/// Longest line read from that stream, a whole invocation included.
pub(crate) const BUILD_LINE_BYTES: u64 = 1024 * 1024;
/// Waiting commands sent to a client, and the characters kept of each text.
pub(crate) const BUILD_ROWS: usize = 64;
pub(crate) const BUILD_TEXT_CHARS: usize = 300;

pub(crate) const INTERRUPT_HINT_LINES: usize = 12;

/// Unreleased keys and buttons remembered for one client, across all panes.
/// Nobody holds this many: reaching it means the host terminal loses releases.
/// A new press then takes the oldest one's place (`route_shell_input`).
pub(crate) const MAX_HELD_INPUTS: usize = 256;
