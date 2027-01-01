//! Timing and capacity bounds for the Linux platform plumbing.

use std::time::Duration;

/// POSIX permission bits of a directory only its owner can enter or list: the
/// directories shepr creates for sockets and SSH state, and the mode it
/// requires of a directory before trusting it with either. A permission
/// format, not a tunable.
pub(super) const PRIVATE_DIRECTORY_MODE: u32 = 0o700;

/// Permission mode for files shepr creates with owner-only access.
pub(super) const PRIVATE_FILE_MODE: u32 = 0o600;

/// How long a connect to a local server socket waits for a listener whose
/// backlog is full before it gives up. A healthy server accepts at once, so
/// this only bounds a wedged one.
pub(super) const LOCAL_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Pause between connect attempts while a listener's backlog is full.
pub(super) const LOCAL_CONNECT_RETRY_INTERVAL: Duration = Duration::from_millis(10);

/// Attempts before random-name staging fails in socket and SSH config paths.
/// The retry cap makes collision handling finite while keeping exhaustion unlikely.
pub(super) const RANDOM_NAME_ATTEMPTS: u32 = 16;

/// Bytes of a server boot log quoted in a failed-launch message. The tail is
/// where a boot failure ends up, and the cap keeps a runaway log out of an
/// error line.
pub(super) const BOOT_LOG_TAIL_BYTES: u64 = 4096;

/// Room for several hundred severe event summaries if the server log
/// cannot open. Raw panic reports have a separate allowance.
pub(super) const SERVER_FALLBACK_BYTES: usize = 64 * 1024;

/// Characters of an event's name or outcome kept in such a summary. Every
/// real one is shorter.
pub(super) const SERVER_FALLBACK_FIELD_CHARS: usize = 96;

/// How long an exiting server waits for its last summaries to reach stderr.
/// Writing them takes no time unless the terminal behind stderr is stalled,
/// and that must not hold up a stop.
pub(super) const SERVER_FALLBACK_DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

/// Largest owner marker the runtime artifact sweep reads.
/// An owner identity tag is well under this, so anything larger is not a
/// marker and is left alone unread.
pub(super) const RUNTIME_OWNER_MAX_BYTES: u64 = 128;

/// Polling interval while waiting for clipboard helper children.
/// The interval keeps exit detection responsive without a busy loop.
pub(super) const HELPER_PROCESS_POLL_INTERVAL: Duration = Duration::from_millis(5);

/// Polling interval while a supervised child runs: how soon its exit, its
/// deadline or a terminating overflow is noticed, without a busy loop.
pub(super) const SUPERVISED_POLL_INTERVAL: Duration = Duration::from_millis(5);

/// Longest single wait of a supervised child's stream reader or stdin writer,
/// so cancellation is noticed within it even while the pipe stays idle.
pub(super) const SUPERVISED_CANCEL_SLICE: Duration = Duration::from_millis(50);

/// How long a killed supervised child is waited for before it goes to the
/// background reaper. A child in an uninterruptible wait ignores SIGKILL
/// until the kernel call returns, so the caller must not wait for it.
pub(super) const SUPERVISED_KILL_REAP_GRACE: Duration = Duration::from_millis(250);

/// How long past a supervised run's deadline its caller waits for the report:
/// enough for the kill, one cancel slice and the reap grace on a healthy
/// host. Past it the caller gets a bare timeout and the supervisor thread
/// finishes cleanup on its own.
pub(super) const SUPERVISED_RESULT_GRACE: Duration = Duration::from_secs(1);

/// How often the background reaper checks the killed children it holds.
pub(super) const SUPERVISED_REAPER_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Bytes read from a supervised child's stream per read call.
pub(super) const SUPERVISED_READ_CHUNK_BYTES: usize = 8192;

/// Poll interval used to bound cancellation latency on client streams.
/// The interval limits shutdown delay without continuously polling.
pub(super) const CLIENT_STREAM_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Space for both selections and overlapping replacements. At the limit the
/// helpers of superseded copies are ended, so only one stuck in the kernel
/// keeps its place, without consuming a finite helper or daemon slot.
pub(super) const MAX_SELECTION_CHILDREN: usize = 8;

/// The newest selection helpers, never ended to make room: one for the
/// clipboard and one for the primary selection of the last copy.
pub(super) const CURRENT_SELECTION_CHILDREN: usize = 2;

/// Polls at [`HELPER_PROCESS_POLL_INTERVAL`] for a slot after superseded
/// helpers were killed. A killed process is normally gone by the first.
pub(super) const SUPERSEDED_HELPER_POLLS: usize = 20;

/// Leave room for concurrent launches and failed launches still being reaped.
pub(super) const MAX_DAEMON_CHILDREN: usize = 8;

/// How often to collect exited selection helpers and daemons.
pub(super) const DETACHED_REAP_INTERVAL: Duration = Duration::from_millis(100);

/// Window for observing early helper failure before leaving it running.
pub(super) const CLIPBOARD_OWNER_STARTUP_WAIT: Duration = Duration::from_millis(100);

/// One batch of whole inotify events per check of input and timeout.
pub(super) const DIRECTORY_WATCH_READ_BYTES: usize = 4 * 1024;

/// Smallest positive timeout passed to poll for a deadline that has not elapsed.
/// A positive minimum prevents sub-millisecond deadlines from turning into
/// busy polls.
pub(super) const MIN_POLL_TIMEOUT_MILLISECONDS: u128 = 1;

/// Byte capacity for the fixed buffer used to read the Linux host name. It
/// leaves margin over Linux's host-name limit and its terminating NUL.
pub(super) const HOSTNAME_BUFFER_BYTES: usize = 256;

/// Bound concurrent finite clipboard operations, including stuck cleanup.
pub(super) const MAX_CLIPBOARD_HELPERS: usize = 8;

/// Total deadline shared by every clipboard helper tried for one read or write.
/// It bounds hung desktop helpers without holding a paste request
/// indefinitely.
pub(super) const CLIPBOARD_HELPER_TIMEOUT: Duration = Duration::from_secs(2);

/// Maximum bytes read from a host clipboard helper for a paste. The cap
/// accommodates large paste buffers while preventing unbounded host
/// input. Terminal-originated storage has its own limit.
pub(super) const MAX_CLIPBOARD_TEXT_BYTES: usize = 1024 * 1024;

/// Maximum size of one rotating process log file. The cap retains useful
/// diagnostics while bounding disk use per process.
pub(super) const DEFAULT_MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

/// Number of rotated log generations kept beside the current log.
/// A prior generation preserves recent context without unbounded disk growth.
pub(super) const DEFAULT_RETAINED_LOG_FILES: usize = 1;

/// Private marker file mode.
pub(super) const RUNTIME_MARKER_MODE: u32 = PRIVATE_FILE_MODE;

/// Permission bits including special bits.
pub(super) const PERMISSION_BITS: u32 = 0o7777;

/// Hex digits in a random runtime entry token.
pub(super) const RUNTIME_TOKEN_HEX_BYTES: usize = 16;

/// Minimum spacing between warnings about rejected socket peers. A connect
/// flood from a foreign uid would otherwise write one log line per attempt.
pub(super) const PEER_REJECTION_WARNING_INTERVAL: Duration = Duration::from_secs(30);

/// Writes between re-stats of the log path. The recheck notices a deleted or
/// replaced log file without a stat on every write.
pub(super) const PATH_RECHECK_AFTER_WRITES: u8 = 16;

/// Upper bound on the number of processes visited while resolving a pane's
/// foreground process-group tree. Foreground-job detection reads `/proc/<pid>/stat`
/// and task/children files for every visited process on a repeated cadence,
/// so an unbounded walk lets accumulated descendants or unreaped zombies
/// under the pane shell grow the server's read-syscall rate and CPU without limit
/// at a constant pane count; the walk runs per pane per tick, so its cost
/// multiplies by the number of panes. The foreground-group leader's subtree and
/// the pane shell's descendants advance round-robin under a shared candidate
/// ceiling, with independent per-root work budgets, so a pathologically large
/// accumulation on either side cannot starve the other. Discovery is best effort
/// once a budget is exhausted.
pub(super) const FOREGROUND_TREE_SCAN_LIMIT: usize = 512;

/// Number of `/proc/<pid>/task` entries a root's subtree may consume, bounding how
/// far one process's thread count can multiply the walk's work.
pub(super) const FOREGROUND_TASK_ENTRY_LIMIT: usize = 2_048;

/// Number of `/proc/<pid>/task/<tid>/children` bytes a root's subtree may read,
/// stopping a parent that accumulates unreaped children from growing read work
/// without limit.
pub(super) const FOREGROUND_CHILD_BYTE_LIMIT: usize = 128 * 1024;

/// Aggregate number of child pids a root's subtree may parse and enqueue, bounding
/// the walk's pending queues and allocations.
pub(super) const FOREGROUND_CHILD_PID_LIMIT: usize = 2_048;

/// Bytes read from one `/proc/.../children` file per syscall. A fixed chunk
/// amortizes reads without allocating in proportion to the entire child list.
pub(super) const PROC_CHILDREN_READ_BUFFER_BYTES: usize = 4096;

/// Bytes of one `/proc/<pid>/environ` read for agent configuration evidence.
/// Linux caps argv plus environment near 2 MiB, so a real environment fits;
/// a larger one is refused rather than searched as a prefix, since the
/// variable sought could lie past the cut.
pub(super) const PROCESS_ENVIRON_BYTE_LIMIT: usize = 4 * 1024 * 1024;

/// Bytes of one `/proc/<pid>/cmdline` available to recognition. A single
/// overflow byte distinguishes complete argv from a bounded prefix. Only
/// whole arguments inside the limit survive in that prefix.
pub(super) const PROCESS_CMDLINE_BYTE_LIMIT: usize = 16 * 1024;

pub(super) const METER_CONNECT: Duration = Duration::from_millis(100);
pub(super) const NVML_PROCESSES: usize = 256;
pub(super) const NVML_SAMPLES: usize = 1024;
