# TUI shell hygiene hunt

Static reading only. Paths below start in crates/shepr-client/src/ unless they start
with crates/, docs/, reference/, scripts/ or a root file name. Findings are grouped
by ownership. Confidence is high for code paths and literal comparisons unless
qualified. Failure scenarios are deductions. I did not run the program, tests,
helpers or host probes, check actual terminal behavior, or inspect live files.
I followed calls into other crates where they explain the shell. I did not audit
the connection machinery or usage figures independently.

## What the user confirmed

* shell/overlays/mod.rs opens ConfirmRestartOverlay with an endpoint, label and
  return mode. shell/overlays/confirm_restart.rs, shell/window.rs (Subject::Restart),
  shell/navigation/workspace_navigation.rs (confirm_machine_restart) and
  endpoint/hub.rs pass on an endpoint and ultimately ConnectMode::Restart.
  The recheck asks only whether the machine still offers Restart. In
  crates/shepr-remote/src/machine_ssh.rs, connect calls stop_server_of_another_build
  in server_lifecycle.rs. That reads status **after** confirmation. Its conditional
  stop does protect a replacement after that read. If incompatible boot A becomes
  incompatible boot B while the question is up, the fresh read can authorize B.
  Obtain a restart offer with a boot before asking, carry it through both views
  and the operation, require the same boot at stop, and invalidate the offer on
  change. Test replacement before confirmation, between confirmation and status,
  and between status and stop. Make a bare Restart impossible in the type.

* The same dialog's lines say agents are resumed where possible. docs/config.md
  under Machines and crates/shepr-server/src/ui/restore_card.rs give the user a
  choice for each waiting agent. The window reuses the misleading lines. Give
  the restart offer one consequence description and test the fresh shells,
  Resume or New shell, and Close pane cases against both presentations.

* Overlay::on_key in shell/overlays/mod.rs receives the committed overlay view
  but passes none of it to confirm_close.rs or confirm_restart.rs. Both accept
  Enter by code alone. handle_host_input in shell/input/mod.rs drains a batch
  before client_loop/mod.rs presents it. Opening a question and pressing Enter
  in one batch, a refused frame, or widgets::popup returning None on a tiny
  terminal can therefore confirm a question never seen. Even a drawn dialog
  can lose the subject. At six screen rows the popup has four rows, two inside.
  widgets::row clamps the buttons onto the detail row, and restart draws four
  body rows past the available interior. The mouse path checks a rectangle and
  kind but no subject. Commit a per-dialog identity and target with a view that
  actually fits the required text, allow only a fresh confirm press against that
  receipt, and keep cancellation available. Test the cases above, including
  replacement by another dialog of the same kind. Master already has a useful
  precedent in shell/master/view.rs (Painted).

* shell/restore_choice.rs says it routes against the painted card. It reads
  ClientShellState::pane_surface in shell/state.rs, which reads PaneSurfaces::
  presented in shell/presentation/surfaces.rs. shell/transitions.rs pair_surfaces
  advances this on receipt, before terminal_output.rs present_frame can fail or
  a window frame receipt can be delayed. After another viewer resumes the pane,
  the old card can still be visible while route_restore_choices takes the early
  return for no buttons and leaves Enter or paste as ordinary pane input.
  Confidence high in the split, medium in eventual delivery to the new shell.
  Carry restore state and relative button rectangles in committed PaneHit data,
  suppress ordinary input across a disagreement, and test a refused replacement
  frame and delayed window paint. The current restore_choice test composes the
  card before driving it and never replaces it.

* The restore contract also has two necessary representations. RestoreCard::new
  in crates/shepr-server/src/ui/restore_card.rs puts resume or shell first, close
  second and spells Enter and Ctrl+Del in labels. crates/shepr-protocol/src/surface.rs
  carries an anonymous pair. shell/restore_choice.rs knows the indices and
  separately matches keys. The coordinates agree today. Use named button fields,
  shared choice identifiers and a test driving both buttons and advertised keys
  against real card geometry, including the compact labels.

* shell/overlays/navigator.rs on_key rebuilds rows for Enter and
  shell/navigation/aggregate_navigation.rs navigator_selected_index falls back
  to row zero if the selected Location disappeared. OverlayCommand::OpenTarget
  in overlays/mod.rs can turn a machine row into its current action, including
  Connect. A changed index before repaint can make Enter start a server when
  the visible selection was a pane. Unlike master/pointer.rs and navigate mode,
  this selection carries no connection pin. Medium confidence in reachability
  through an unpaired or failed frame. Separate the visual fallback from
  activation, pin the drawn row and machine action, and test removal with a
  disconnected machine first and the next frame withheld.

## Input and answers

* shell/state.rs ClientShellInput and merge keep two ordered vectors. In
  shell_runtime.rs finish_client_shell_input all actions dispatch before all
  requests and detach discards both. For instance a typed pane key followed by
  a close command in one read can have the command sent first. A busy command
  lane can reverse that ordering again. Conversely shell/input/mouse.rs middle
  click emits focus then paste, but queued focus can lag the direct paste.
  Paste is pane-addressed, so this alone does not show wrong-pane delivery.
  Define ordering and cancellation explicitly in a single sequence of effects
  with batching only across adjacent compatible input. Compare split and
  combined reads with a free and blocked command lane. Decide and test what
  detach should discard.

* shell/input/mod.rs handle_key queues keys behind copy work, but RawInputEvent::
  Paste goes to route_committed_text immediately. While a motion is outstanding,
  typing the search opener then bracketed pasting the query queues the opener
  and loses the text before the prompt exists. Ctrl+V as a key follows the
  queue. Use an ordered bounded copy input enum for committed text and keys,
  charging bytes as well as entries. Test both paste routes before a delayed
  motion reply, abandonment and overflow. Keep the bound inside CopyPipeline
  in shell/copy/pipeline.rs, whose push_key and put_keys currently trust callers.

* shell/ledger.rs Ledger::open grows a HashMap for every submitted command.
  endpoint/commands.rs enqueue grows a VecDeque behind one in-flight command,
  coalescing just matching split ratios. sent_at starts in send_next. Neither
  the writer byte cap nor the 60 second in-flight timeout bounds this preceding
  backlog. A responsive transport with slow command answers and repeated focus
  or resize commands can grow both and execute stale work much later. Reserve
  bounded command count and byte credit before opening work, release through
  answer/drop, and report refusal. Test a stalled answer under continuing input.
  The opposite policy in endpoint/hub.rs window_request silently evicts the
  oldest correlation at 32 after sending. This includes Master and live probes.
  Refuse before sending or explicitly settle the displaced waiter as unknown.
  Test the 33rd request and a late answer to the first.

* shell/navigation/actions.rs request_selection_copy supplies a pane to
  PaneSelectionRead but Work::SelectionCopy in shell/ledger.rs retains none.
  Any nonempty PaneSelectionReply with the right request and boot gets copied.
  shell/input/word_selection.rs checks the returned pane for the same command,
  shell/input/mouse.rs fails a mismatched scroll, and shell/copy/keys.rs ignores
  mismatched motion/search results then replays keys. answer_request already
  cleared timeout suppression before those checks. CommandKind::accepts_reply
  in crates/shepr-protocol/src/command.rs, Work::accepts_reply and decode_reply
  check variant shape at three stages. Bind expected subject and decoded reply
  type to the submitted command and check once before success effects. Inject
  right-id wrong-pane replies for each continuation. No evidence that the
  current server intentionally emits one.

* The ordinary wire id allocator is a process static in crates/shepr-protocol/src/
  identity.rs RequestId::allocate, called by Ledger::open and the hub. The
  ledger's own Ticket and Master serial are separate local correlations with
  different lifetimes. The brokkr.toml shell-request-identity-is-the-ledgers
  rule seals only the RequestId spelling. The extra layer matters because
  Master expiry drops local interest but leaves the hub entry. Put wire ids
  and retirement in one session owner with typed continuation handles. Test
  cancellation followed by late answers across the two lanes. No practical
  counter exhaustion or current id collision found.

* TextEditor::insert in crates/shepr-termio/src/text_editor.rs normalizes text
  without a total limit. shell/copy/keys.rs insert_copy_search_text, overlays/
  rename.rs, help.rs and navigator.rs, and master/input.rs can accumulate
  successive pastes without bound. Pane input charge checks in shell/input/mod.rs
  run after editor routing. Copy search already has a 4096 byte server limit
  (crates/shepr-server/src/app/api/panes/copy.rs and limits.rs). Master checks
  only at submission, while Draft::wrap builds all lines on each edit. Add
  purpose-specific byte budgets at insertion and command construction, preserving
  existing text and reporting excess. Keep recovered unknown orders separately
  so recovery cannot silently truncate them. Test repeated and multibyte pastes.

* shell/input/word_bounds.rs text_cells maps a plain row back to columns using
  graphemes. crates/shepr-term/src/width.rs explicitly distinguishes per-codepoint
  terminal grid units. The heart plus VS16 test assumes two columns and col_of
  repeats the production measurement. A joined emoji occupying multiple cells
  in the underlying grid can shift the following word. Medium confidence, no
  real VT round trip checked. Have the terminal owner return the cell ranges
  or test word selection against actual VT row extraction for VS16, ZWJ,
  combining marks and wide characters, using grid coordinates as the oracle.

## Clipboard ownership

* launch.rs installs both a settings route and clipboard_forwarding.rs
  CLIPBOARD_ROUTE. The OnceLock keeps the first route on repeated setup.
  shell/input/mod.rs reads and shell/ledger.rs helper advice use that global,
  terminal_host.rs and ClipboardWriteWorker use launch settings. A second loop
  can read a different selection route than it writes. The one-loop production
  assumption is documented in code. The read busy flag is process-wide too.
  Hand one clipboard service to the terminal host, with a distinct native host
  implementation. Test successive loops with opposite routes in one process.
  A dependency or text rule can forbid platform clipboard calls from shell/.

* There are two writers to the same selections. terminal_host.rs HostEffect::
  Copy synchronously runs the helpers for user actions. HostEffect::Clipboard
  uses the background worker with one replaceable pending value for all
  programs. SharedHostWriter serializes terminal bytes only. An older slow
  helper can finish after a newer F7 copy or set primary between another
  writer's two helper calls. The user path can also block all events for the
  helper budget per copy. Give one writer ownership of both selections and
  helper-to-OSC fallback. Preserve explicit user operations and coalesce
  background writes within an ordered queue. Test a stalled older write,
  interleaved selections, replacement and shutdown with fake helpers.

* shell/master/input.rs announces a successful F7 copy when it queues bytes.
  shell/ledger.rs says OSC 52 was sent based on missing_helper_package before
  execution. crates/shepr-platform/src/clipboard.rs performs a synchronous
  PATH scan there, drops environment errors via ok().flatten(), and resolves
  relative entries against the client's cwd while helpers start in /. An
  installed helper that fails also falls back without that notice. F7 has no
  equivalent warning. Even successful OSC output cannot confirm receipt, as
  docs/clipboard.md explains. Return a typed helper, terminal-write or failure
  result from the writer and derive feedback from that. Test relative PATH,
  missing and failing helpers, failed terminal writes and unobservable receipt.

* shell/input/mod.rs read_clipboard_text_bounded_with waits 500 ms on the
  event loop. crates/shepr-platform/src/clipboard.rs gives the worker its own
  two seconds from worker start (both crates' limits.rs). After timeout both
  selections remain busy until that worker finishes. None collapses no data,
  unsupported OSC reads, oversized data and failed commands. recv_timeout
  disconnection is called timeout and a panicking reader skips the flag reset.
  Pass one absolute deadline and typed read result to a worker with a drop
  guard. Pin the recipient before asynchronous paste. Test delayed start,
  disconnect, busy, empty and failed reads without real sleeps.

* docs/clipboard.md says the route depends on variables being set.
  crates/shepr-platform/src/terminal_environment.rs and clipboard.rs use
  env_present in lib.rs, which tests raw nonemptiness. Empty SSH_CONNECTION,
  SSH_TTY or VSCODE_IPC_HOOK_CLI alone does not force OSC. When both display
  variables are nonempty the helper lists try Wayland then X11 independently
  for each selection. The four lists repeat backend order and flags. Use a
  backend table and table-driven route tests including empty and mixed values.
  Document that order and the 1 MiB helper read cap. The same document's
  prefix+[ is a configurable default. Its immediate highlight clearing omits
  shell/input/word_selection.rs's undragged double-click delay of 500 ms and
  the asynchronous row read. Check examples against default bindings and test
  highlight expiry using the injected clock. Prose accuracy still needs review.

* shell/state.rs derives Debug for ClientShellAction::ClipboardWrite(Vec<u8>)
  even though TypedText and ClientShellEndpointRequest redact. A debug dump
  reconstructs the whole selection. I found no production call logging those
  bytes. Use a redacting buffer type and a formatting test with a sentinel.
  shell/copy/keys.rs dispatch_copy_operation also reports an overlapping
  motion/search as clipboard.copy Busy without pane or operation. Give it a
  copy-mode event with pane and kind only. scripts/check_structured_logs.py
  checks vocabulary and macro usage, not payload privacy or event meaning.

## Master

* The message ceiling lives as 16384 in shell/master/input.rs (comparison and
  warning), crates/shepr-gui/src/master/mod.rs, crates/shepr-server/src/app/master/
  mod.rs Command::Say, crates/shepr-api/src/schema/master.rs prose and
  crates/shepr-web/src/assets/index.html. HTML maxlength counts UTF-16 units,
  Rust counts UTF-8 bytes. For example 9000 two-byte letters pass that HTML
  constraint and fail the server check. The Turns range limit of 8192 lives in
  the same server and GUI modules and shell/master/mod.rs recent. GUI chunks
  requests while the TUI silently gives up following beyond the limit. Put
  both budgets and range construction in the API crate, derive warnings and
  web byte validation from them, test exact and one-over boundaries including
  multibyte input and off-page turns. Preserve refusal to jump without evidence.
  brokkr.toml's numeric-consts and duration-and-capacity rules miss comparisons
  and arithmetic with naked literals. Add a scoped check for the old spellings.

* limits.rs and crates/shepr-gui/src/limits.rs independently use 20 seconds for
  MASTER_REPLY and two seconds for MASTER_IDLE. MASTER_STREAM already differs
  (200 ms terminal, 100 ms native). shell/master/follow.rs borrows the Master
  reply timeout for a probe to a different agent host. shell/master/mod.rs
  schedules MASTER_GLANCE ten seconds after processing the answer or timeout,
  so docs/drive.md's every ten seconds can stretch to thirty plus queue delay.
  Distinguish a shared RPC budget from per-view cadence and the probe budget,
  name aliases when intentionally equal and test slow answers using simulated
  time. I did not establish that the stream cadences should match.

* shell/master/mod.rs Chat::receive, failed and pump_master use Option<String>
  as evidence of delivery. InvalidRequest is a known refusal. Parse errors,
  other API errors, wrong result shapes, unexpected order echoes and timeout
  become the same absent reason, no diagnostic, sometimes "No reply" despite
  receiving one. A failed glance silently reverts to "checking" in sidebar/
  endpoint_sidebar.rs. Serialization failure shares send failure wording.
  Keep unknown delivery and the F8 lock, but type the cause separately, log
  changes of failure class and recovery with command kind, target and serial,
  never command bodies or replies. Test each cause and repeated glances.

* shell/master/view.rs uses schema HOST for the heading and hardcodes speilegg
  in the offline warning. That warning also suggests connecting from the list
  when the endpoint is unconfigured. shell/master/mod.rs master_status already
  distinguishes those cases and separately repeats pump_master's host search.
  Resolve one route with a reason, render advice using HOST, and test absent,
  offline and connected fixtures. Keep the host name in docs/drive.md as a
  necessary user-facing copy and check it against the schema.

* shell/master/input.rs tests a direct Master binding only after shell/input/
  mod.rs route_key_press has consumed modal Ctrl+V (also Ctrl+Shift+V).
  docs/config.md promises a direct Master shortcut closes it. If that chord
  is bound directly, opening and closing have different precedence. Medium
  confidence, I did not exercise config acceptance of this combination.
  Define precedence in one key resolver and test the binding through config
  and both modes, or reject reserved conflicts at validation. The fixed F-key
  mappings in master/input.rs, view.rs hints, transcript.rs detail labels,
  docs/drive.md and docs/clipboard.md also need a shared binding table or a
  test like overlays/help.rs's footer routing test.

* shell/master/follow.rs held advances by two positions, relying on the server
  appending a choice then Owner in crates/shepr-server/src/app/master/mod.rs.
  candidate additionally expects adjacent Running and Report events.
  shell/master/mod.rs recent uses a turn index only when Owner is off-page.
  These are cross-boundary copies of the transcript grammar. An intervening
  event can silently lose a jump. Give the order a server-issued identity
  carried into the report and checked by the submitting view, or test actual
  server pages for held, intervening receipt and page-boundary cases. I found
  no proof of a wrong jump in current fixtures. Chat::newer in master/mod.rs
  and scroll in input.rs also keep a usize per older page indefinitely during
  a history walk. One page of events is retained as advertised. A reversible
  page cursor would bound even the return stack. Test a long walk both ways.

## Terminal and loop

* terminal_setup.rs HostTerminalWriter duplicates stdout, the keyboard probe
  reads stdin, and crossterm owns raw mode and geometry. I found no admission
  check that input and output are the same interactive terminal. src/preflight.rs
  checks stdin and stderr for SSH prompting only. With redirected descriptors
  geometry may fail first or a controlling tty may still supply it while mode,
  frame and clipboard escapes go to a file or pipe. Medium confidence in the
  exact outcome, dependent on crossterm and host. Open or validate one terminal
  pair before setup through shepr-platform and test split PTYs, a pipe and a
  missing controlling terminal. This is a possible unintended write to the
  redirected stream. Terminal traffic belongs on the attached terminal.

* SharedHostWriter in clipboard_forwarding.rs holds its mutex through blocking
  write_all. ClipboardWriteWorker::drop waits without a deadline for an active
  terminal write. terminal_setup.rs write_mouse, set_keyboard_protocol and
  sync_shell_keyboard_report_all also hold the mode mutex through output. The
  stdin reader consults it in keyboard_input_mode. A suspended terminal can
  stall input, timers and shutdown before launch.rs restores raw mode or
  reaches its runtime timeout. The timer in terminal_output.rs only handles
  writes that return. Give one output owner a cancellable, bounded write
  primitive and publish input snapshots after completion. Quiesce that owner
  before restore, preserving the no-late-OSC invariant. Test blocked output,
  not just immediate io::Error, during quit and mode changes.

* TerminalGuard is armed before enable_raw_mode. restore_terminal_state always
  sends alternate-screen exit and cursor postlude, even on raw-mode failure
  before alternate-screen entry was attempted. HostModes::write_window_title
  likewise sets title_stack_pushed before attempting the push and can pop an
  outer title on a zero-byte failure. Restore assumes a visible default cursor,
  line wrap enabled and most input modes initially off. Terminals without a
  title stack keep the "shepr" reset. Track acquired and uncertain stages
  separately and test a writer failing before and partway through each step.
  Document modes whose previous state cannot portably be recovered. HostModes::
  restore tries every action but keeps only the first error without its action,
  despite the outer comment about logging each failure. Label failures per
  action and test two simultaneous failures while later cleanup still runs.

* launch.rs registers termination handling only after setup_terminal, which
  includes a keyboard query with a 250 ms budget in raw mode. If registration
  fails, the warning says restoration relies on Drop. Default signal termination
  need not unwind. Install before changing the terminal and refuse or explicitly
  degrade on failure. Test a quit during setup and registration failure via a
  fake signal owner. Separately, crates/shepr-platform/src/host.rs
  watch_terminal_resize_signal replaces process SIGWINCH handling, ignores
  sigaction failure and never returns a restoration token. terminal_geometry.rs
  resize_poll_loop still polls, but can miss same-size signals. Make signal
  lifetime and installation results explicit, test polling-only operation.

* terminal_geometry.rs current_host_geometry_with models two probes. Production
  calls crossterm::terminal::window_size().ok() and then shepr_platform::
  terminal_grid_size in crates/shepr-platform/src/host.rs, which calls the
  same ioctl again. A perfectly good grid without pixel data causes two reads
  every 100 ms. The first error is lost, second failure detaches, and a second
  reading with pixels still yields an estimate. Derive both from one Result
  and specify any retry for transient errors. Test no pixels, zero dimensions
  and a changing scripted source with call counts. launch.rs only arms the cell
  query at startup, so loss of pixel data later uses the last pitch or default.

* SharedHostGeometry publishes the new pixel extent before blocking_send of
  Resize. input.rs reads it independently and retain_geometry keeps the previous
  extent on None. terminal_setup.rs HostMouseMode publishes capture and pixel
  flags separately. shell/input/mod.rs maps coordinates with the read extent
  against committed hits, while input/mouse.rs uses the loop's host cell for
  forwarding. A full queue or transition between pixel and cell modes can
  mix observations. Medium confidence in visible misrouting. Stamp geometry
  and effective mode together and match a committed layout epoch or defer
  the gesture. Test a resize between fragmented mouse bytes and resize delivery.
  The poisoned RwLock also logs every failed publish but silently maps a failed
  read to missing pixels. Use one poison policy and test a single diagnostic.

* client_loop/window.rs Host::effect ignores Clear, leaving capture_active at
  the last endpoint's setting. dispatch and split_cursor still read it.
  terminal_host.rs clear_endpoint_host_effects resets the TUI to its preference.
  HubEffect::ClearHostEffects in client_loop/mod.rs is issued on retirement or
  loss. Reset native capture to mouse_capture too. Test mouse_capture=false
  after retiring a mouse-reporting application before the next mode arrives.

* terminal_output.rs has one mode_write_failure for all mode operations.
  terminal_host.rs after_event can log a mouse retry failure followed by
  "recovered" for a successful no-op keyboard sync. Repeated failures then
  log every event. stdin reassertion bypasses the policy, warns every time and
  never schedules retry. The retry flag can be consumed at the end of the same
  event that set it. Track each desired mode separately and record recovery
  only for its successful write. Test alternating failures with no-op success.
  Frame backoff also schedules a wake but present_pending never checks due
  before fresh dirty frames. Continuous changes still retry at event rate.
  Coalesce pending redraws until due and count attempts under a fake clock.

* terminal_geometry.rs's three query wrappers each test for Fatal, unreachable
  for HostWritePurpose::Probe in terminal_output.rs. The appearance bool is
  discarded at both call sites in launch.rs and terminal_host.rs. launch.rs
  sets color_scheme_query from the palette query, and input.rs uses that flag
  for palette replies, scheme tracking and focus rearming together. A failed
  palette write disables tracking even if appearance succeeds. Keyboard query
  errors in terminal_setup.rs are debug while these optional probes warn.
  Give each probe an availability result and a common reporting policy.
  Exercise independent success/failure combinations and fragmented replies.
  Remove the impossible fatal branch and unused bool if probes stay optional.

* shell/input/mod.rs handle_raw_event updates shell.host_theme and also emits
  updates that state.rs record_host_theme_update merges independently into
  host_theme_updates for replay through client_loop/mod.rs reconcile. Two
  representations are needed on the wire and in the renderer. Derive replay
  from the same observed slots, or property-test identical colors after
  fragmented palette replies, repeated indices and reconnection.

* shell/view/draw.rs and shell/master/view.rs discard Canvas::from_buffer
  errors with ok()?. terminal_output.rs present_pending has already consumed
  dirty state and treats this like waiting for an unpaired surface. A genuine
  invariant failure would leave a stale screen without diagnostics. Low
  confidence it is reachable with current Buffer::empty construction. Return
  a distinct composition error and exercise it with an injected refusal.
  ClientLoop::run also discards final flush errors. Today's HostTerminalWriter
  wraps an unbuffered File, so this looks redundant. Remove the flush or make
  a failing buffered test writer produce an explicit cleanup diagnostic.

* client_loop/mod.rs handle_event sets shell.now but reconcile takes a fresh
  sample without updating that field. terminal_output.rs note_refused_output
  and shell/view/mod.rs commit_frame use the stored time for retry and notice
  lifetime. A slow clipboard or output operation can consume part or all of
  the promised interval before drawing finishes. Use one explicit presentation
  timestamp for both paths and test a delayed commit. SHELL_TIMERS in
  shell/state.rs calls itself the single inventory while Master deadlines and
  service run separately in client_loop/mod.rs. Keep per-event Master pumping
  but register its wake alongside other shell deadlines and test an otherwise
  idle loop. The existing client-clock lints constrain reads, not sample age.

## Sidebar, notices and presentation

* shell/sidebar/preferences.rs load reads an entire file with read_to_string.
  A huge or nonregular file can exhaust memory or stall startup. store does
  synchronous directory creation, write and rename from input handlers in
  input/mouse.rs and navigation/actions.rs. A stalled state mount blocks the
  loop. Bound reads of this tiny record, require a regular file and serialize
  writes off the input path. Test oversized state, unavailable storage and
  stalled saves. The state directory's client-shell/ is the right owner for
  these files. No other unowned scratch or cache writes found in scope.

* In that file probe_writable uses create_new and cleans up failed writes.
  store uses fs::write and only cleans up failed renames. A partial failed
  write leaves a sibling .tmp-PID-sequence file. A stale .write-probe file
  can refuse a later launch after PID reuse. Store errors usually omit the
  destination path and persist_chrome_preferences only sets a transient banner.
  Use one exclusive sibling temporary-file guard with collision retry, cleanup
  on every failure, destination and stage in the error and a structured log.
  Keep temporaries beside the client's state for atomic rename. Test a seeded
  collision, short write, failed cleanup and a directory at the destination
  (the current probe checks only siblings).

* Atomic replacement protects complete bytes only. Two TUIs starting on the
  same socket load the same snapshot. One changes width, the other changes
  sort and stores its stale width. concurrent_stores_leave_complete_preferences
  checks only whole records. Merge changed fields under a per-file serialization
  boundary and test disjoint edits. ConfiguredChrome and without_configured
  in preferences.rs filter explicit settings on load and store while chrome.rs
  initial_chrome checks ownership again. Represent configured versus remembered
  values once and derive persistence from that provenance. docs/config.md
  describes remembered width, collapse and sort but omits sidebar_section_split.
  Test a manual split through relaunch and document its scope per local socket.

* path_for_local_endpoint hashes socket_path.to_string_lossy(). Distinct Linux
  byte paths can map to the same key before hashing. I did not establish a
  production socket selector admitting non-UTF-8. presentation/topology.rs is
  solely an FNV-1a implementation for this file name, duplicating target_file_key
  in crates/shepr-remote/src/machine/ssh_metadata.rs. The latter verifies the
  target on load. Move the byte-key function to a common lower crate, use raw
  path bytes and test fixed vectors and distinct invalid UTF-8 paths. Give
  shepr-paths ownership of the client-shell/local-*.json naming rule and extend
  the path literal lint. No other topology consumer found.

* shell/notices/mod.rs boot_seen retains every endpoint, boot and code for the
  client lifetime. reset_endpoint leaves it and boot_queue intact. Each boot
  with session warnings from client_loop/dispatch.rs can add more, especially
  while Master prevents card commits. A client watching a restart loop can
  retain stale cards and identities indefinitely. Track current boot per host
  and fold older outstanding warnings into a bounded summary preserving loss
  evidence. Test many boots without a draw and repeated snapshots of one boot.
  Notice timeout suppression is separate and already clears on success/reset.

* notices/machine_diagnostics.rs silently takes 4096 characters and cards.rs
  clips the "full" diagnostic to available screen height. There is no paging,
  title overflow indicator or omitted-tail marker. Automatic cards also lose
  text after three body rows. On a tiny frame even a border-only card starts
  its lifetime in view/mod.rs commit_frame. Keep a bounded, explicitly marked
  preview and a scrollable detail or stable route to the complete diagnostic.
  Start the timer on readable content. Test a final-line cause and tiny resize.
  ledger.rs timeout and cancellation notices also refer to "this server"
  without naming the endpoint, and cancellation omits the command. Use the
  label and command already available at settlement, test identical failures
  across two machines. Avoid including user input.

* MachineState::label and action in shell/endpoints.rs include Verify host key
  with Retry. docs/config.md's TUI table omits that entry, Connecting... and
  Restarting..., and navigate mode lists only three actionable states. Derive
  a checked table of labels and actions, retaining separate prose for what
  the operator should verify. shell/notices/machine_diagnostics.rs separately
  recommends restarting shepr for authentication. Include the explicit retry
  option after external repair from the same guidance owner.

* Layout tunables escape limits.rs. overlays/help.rs repeats +/-8 for paging
  in two modes and navigator.rs uses the same step. confirm_close.rs uses
  64 by 6 and rename.rs 56 by 7 while restart dimensions are named. Close and
  restart repeat button widths 13 and 12 and gap 2. shell/config.rs uses four
  collapsed columns, view/draw.rs shows the search footer at 50, master/view.rs
  switches hints at 21 and 29, and sidebar/endpoint_sidebar.rs subtracts a
  literal six for "Master". Name actual knobs, derive fit from measured text
  and share dialog layout. Test each transition one column or row either side.
  A scoped lint can catch literal popup and paging calls. The existing limits
  patterns alone cannot recognize arbitrary UI thresholds.

* shell/config.rs initial_surface_size and shell/state.rs surface_size repeat
  max(1) then clamped conversion. client_loop/window.rs size has its own
  conversion for the pane grid and observer supplies a synthetic 80 by 24.
  Centralize rectangle-to-surface conversion and give the observer a geometry-
  free constructor or one named placeholder with a test proving it never
  projects a size. sidebar/sidebar_tokens.rs expanded_sidebar_sections and
  sidebar_section_divider_rect repeat the content inset and split computation.
  Derive the divider from resolved sections and test empty and minimum areas.

* shell/presentation/selection_render.rs panel_background duplicates status.rs
  panel_contrast_fg's Reset fallback. Selection tint strength 0.28 lives in
  the drawing routine. color_to_rgb restates ANSI indices also used for wire
  colors in crates/shepr-termio/src/blit.rs. The input enums differ, so keep
  adapters and test all 16 names through the palette and blitter. Give the
  palette one panel fallback and named selection blend. The distinct agent
  priority and workspace attention ordering in status.rs is explicitly
  intentional. I found no independent defect in conditional sidebar token
  evaluation, scroll-lane ticket handling or the list reveal calculations.

## Review boundaries

The report uses the clipboard manual, relevant client, machine and color
sections of docs/config.md, the TUI contract in docs/drive.md, the session
shutdown reference and the project's implementation-spec conventions. I
checked adjacent docs for overlap. I did not validate native layout, speech,
mobile operation or deployment. I used the existing checks in brokkr.toml,
clippy.toml and scripts/check_structured_logs.py to distinguish mechanical
checks from behavior tests. Proposed checks are not test results. I found
no demonstrated secret in production diagnostic output, raw environment
reader in the shell, or reason to remove the retained surface pairing checks.
Reader and shell both validate patches because they hold separate baselines.
client_loop/dispatch.rs already fails a divergent connection, and
shell/presentation/surfaces.rs uses the shared decoder. Keep a replay test
feeding both owners the same full, held, patched and reset sequence.
