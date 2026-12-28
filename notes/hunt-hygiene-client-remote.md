# Hygiene hunt - client-remote

Static review only. I read source, fixtures, build rules and the relevant sections of the listed
docs and references. I did not build, execute tests, inspect live settings, run OpenSSH or
shepr, contact a server, or inspect other hunt reports. I followed callers and contracts across
the crate boundaries. I did not try to audit the server implementation, every shell feature, or
external programs. Findings are grouped by ownership, without ranking.

Paths below use C for crates/shepr-client/src, E for its endpoint subdirectory, R for
crates/shepr-remote/src, L for crates/shepr-launch/src, P for crates/shepr-paths/src and G for
crates/shepr-gui/src. Other crate names refer to their src trees. Confidence is high for code
paths and literal comparisons unless marked conditional or uncertain. Failure scenarios are
deductions, not observations on the owner's hosts. Checks described below are proposals unless
identified as existing.

## Which instance a decision concerns

- **Remote restart consent has no boot identity.** Compare C/preflight.rs restart_local and
  L/restart.rs RestartResult::offer, which pass the observed boot through the decision and ask
  again after replacement, with C/shell/overlays/confirm_restart.rs,
  C/shell/navigation/workspace_navigation.rs confirm_machine_restart and G/login.rs request.
  They hold the machine identity and action. E/hub.rs dispatch sends ConnectMode::Restart, with
  no boot, through E/supervisor.rs. R/machine_ssh.rs connect re-verifies the installation and
  only then R/server_lifecycle.rs stop_server_of_another_build reads the boot to stop. A
  different-build A can be replaced by another different-build B while the question is open or
  queued. B can be stopped on A's confirmation. The conditional stop protects only the later
  interval between status and stop. The test
  a_restart_stops_the_observed_boot_of_another_build_only starts after the missing interval.
  Fetch status before asking (the raw preamble only identifies the build), issue a typed offer
  carrying target, build and boot, consume it once and require the same boot through the stop.
  Test replacement during both dialogs, during queueing and at stop. Keep the cross-build
  preamble unchanged.
- **Verification and execution are separate SSH invocations.** R/fleet.rs
  DriveReceiver::discover verifies a pair, then send runs the remembered pathname with only the
  action. src/cli/drive.rs Receive deserializes it and calls local with no caller build. A
  reinstall at that path between calls can execute a command of a compatible shape on a
  different build. R/machine_ssh.rs connect and attempt have a related gap for Start. R/host.rs
  writes its preamble and immediately calls ensure_remote_server_running. By the time the client
  rejects that preamble, a replaced installation can already be starting a daemon. Conditional
  stop independently protects a boot, not the installation. Conditional on an install race.
  Require the executing receiver to check the requested build before any effect, including
  Start, with a typed request or versioned invocation. Preserve the two raw preambles and the
  deliberately cross-build fleet status and stop. Script a fixture swap after verification.
  Never replay a drive request to recover.
- **A failed observation can become a positive absence report.** C/preflight.rs
  local_server_status logs a probe error and returns None. L/restart.rs offer treats this as
  NotNeeded initially and NoServer after BootChanged. L/guidance.rs local_notice then says the
  old server had already stopped and one starts now. A second observation could simply have
  timed out. Return a fallible observation with distinct absent, unavailable and present cases.
  Test BootChanged followed by an IO error and check the notice.
- **Stop loses the distinction between acknowledgement and a lost answer.** L/stop.rs
  send_stop_request maps a legacy ok, completed success, EmptyResponse and post-connect peer
  loss or timeout to Accepted(None). A later disappearance yields success even when the save
  result disappeared with the connection. ServerUnavailable instead becomes FinalSaveUnreported.
  The comment explicitly accepts uncertainty about delivery. That does not establish a
  successful save. The promise in reference/session-save-shutdown.md that the answer always
  reaches the client also overlooks busy retries consuming the same request deadline before
  acceptance. Preserve the legacy acknowledgement, distinguish lost answers, return the observed
  shutdown and save evidence separately, and test busy until near deadline, then late save
  failure, EOF and disappearance. Update the existing empty-response fixture to pin the intended
  uncertainty.
- **The lease checked on stop is assumed to belong to the selected socket.** L/stop.rs
  stop_active_server_with_timeout always supplies paths.data_dir_lease_path(), including for an
  explicit override. P/address.rs knows only the socket. A server started with a different state
  root can be gone while an unrelated local daemon still holds this caller's lease. The command
  then reports a lease problem on the wrong server. Conditional on different roots. Encode
  whether the lease is known for this address, and test an overridden listener with a separately
  held local lease. Preserve the ordinary runtime shutdown ordering.
- **The stop request type permits an unbound restart.** L/stop.rs server_stop_request accepts
  StopOrigin and Option<&BootId> independently. StartupRestart plus None falls through to
  ordinary server_stop(None). Current callers supply Some. Encode StartupRestart(&BootId) in the
  origin and remove the permissive arm. R/args.rs ServerStop also weakens the validated BootId
  to &str. Keep the type to serialization. Exhaustive matching and argv round trips can enforce
  both.

## SSH child lifetime and resource bounds

- **The command timer starts after a potentially blocking write.** R/ssh.rs
  sh_output_with_timeout writes the entire shell program synchronously before R/process.rs
  wait_with_output_timeout arms RunningCommand, drains either output or starts timing.
  R/fleet.rs embeds JSON, including arbitrary CLI text, in that program. src/cli/drive.rs
  serializes before the server's 4096-byte prompt check in shepr-server/app/drive.rs. Quoting
  also expands text. A pipe-sized request and a child waiting on authentication or filling
  stderr before reading stdin can stall indefinitely. Even discovery spends spawn and write time
  outside its computed remaining duration. Put child ownership, concurrent input, both drains
  and cancellation under one absolute deadline from before spawn. Bound the drive envelope on
  both sides (Receive uses from_reader without a byte bound). Test a large input with a fixture
  that fills stderr and never reads. Keep request bytes and shell diagnostics out of drive
  errors.
- **The sibling version timeout does not cover the output read.** L/local_server.rs
  read_server_version_line polls for exit first, then reads up to 512 bytes synchronously
  without a deadline. A successful wrapper that left stdout open in a descendant can hang status
  forever. A noisy child blocked on a full pipe instead gets a misleading timeout. stderr is
  discarded, so even a short loader error becomes only an exit status. Use the same bounded
  subprocess owner with concurrent capped capture, explicit overflow and bounded drain. Test
  inherited stdout, long output and nonzero exit with a short diagnostic. Also cover failure to
  spawn the reaper in reap_version_child, which currently drops the moved Child without waiting.
- **Bounded retention does not bound readers.** R/process.rs PipeCapture::spawn_tail detaches a
  blocking thread. finish returns a snapshot after PIPE_DRAIN_GRACE while read_into can keep a
  pipe, thread and buffer forever. R/bridge.rs BridgeDownload::finish explicitly detaches on the
  same condition. R/machine_ssh.rs wait_for_server skips finish entirely on success and
  cancellation. A configured helper that repeatedly leaves descriptors open accumulates
  resources across retries. The existing process test kills its own descendant after proving the
  call returned. Use pollable pipes with a cancellation wake and join the workers. Assert live
  reader and descriptor counts return to baseline before the fixture holder exits, across
  repeated attempts.
- **The other bridge direction can block the join itself.** R/bridge.rs
  copy_upload_stream_to_writer uses blocking write_all to child stdin. BridgeUploadStop wakes
  only the local stream read. If ssh stops reading, the uploader cannot observe local EOF, so
  client_closed can stay false. MachineSshConnection::ended in R/machine_ssh.rs shuts down the
  local stream, ignores errors and holds the end mutex through reported_failure and the bridge
  join. The worker can still be waiting for client_closed or child exit. Even after killing ssh,
  upload.join has no bound if another reader holds the pipe. R/process.rs kill_and_reap and the
  bridge's child.wait also wait even after kill failed. Use explicit cancellation of both pipe
  directions, a bounded diagnostic collection phase and a single completion result published
  outside the mutex. Test stalled stdin plus a failed handshake or disconnect, including a
  retained read descriptor. Keep shutdown errors as secondary evidence.
- **The server watch has no client-side completion bound.** R/machine_ssh.rs wait_for_server
  bounds only resolution, then polls until cancellation or ssh exit. R/server_wait.rs
  SERVER_WAIT_MAX starts only inside the remote helper. A shell hanging before the helper or a
  live SSH transport with a stuck command can park the supervisor indefinitely. Control
  keepalives test the connection only. Cancellation is first checked after resolution and spawn,
  so even an already cancelled watch can initiate SSH. Give the opening its own marker deadline,
  cap the whole watch by the remote lifetime plus transport allowance, and propagate
  cancellation through resolution. Test a live silent child and cancellation before spawn.
  Preserve the single long wait on an absent server.
- **The retry budget omits cleanup.** R/limits.rs plus L/limits.rs and shepr-api/limits.rs give
  10 + 5 + 2 + 2 + 1 = 20 seconds for one command and 28 for automatic attachment. C/limits.rs
  asserts 28 < 30. R/process.rs can add two sequential 500 ms drains and a 50 ms poll,
  R/bridge.rs has separate polling, 250 ms grace and drains, and synchronous metadata IO is
  outside those waits. E/supervisor.rs waits for spawn_blocking to return and the event to be
  applied. The inequality cannot prove the stated retry promise. R/server_lifecycle.rs
  stop_remote_server_with_ssh explicitly replaces the remaining attempt budget, too. Pass one
  deadline with reserved cleanup time to the worker, give drains a shared end, and distinguish
  automatic retry cadence from operator and watch lifetimes. Inject time and delays at each
  phase and assert end-to-end elapsed bounds. No test can guarantee scheduling or a responsive
  filesystem.
- **Per-machine concurrency assumes spare threads.** R/fleet.rs on_every_machine and
  R/preflight.rs check_round use infallible scoped spawn per configured row. R/process.rs,
  R/bridge.rs and R/relay.rs use thread::spawn for pipe workers. C/launch.rs
  HostHelpers::spawn_threads does likewise. The validated machine list has no count bound I
  found. Resource exhaustion panics, potentially after other fleet stops have started.
  E/supervisor.rs uses the blocking pool for long-lived watches as well as connection work.
  Enough watches can starve new attempts. Use fallible spawning with per-machine outcomes,
  bounded concurrent short operations and independently pollable watches. Test injected spawn
  failure and more waiting machines than short-operation slots. R/preflight.rs test-only
  check_concurrently duplicates the production scheduling loop, so its parallelism tests cannot
  enforce the production path. Inject the probe into one scheduler.
- **Teardown has two owners and holds a global mutex across filesystem work.** R/ssh.rs
  ManagedSshConfigDirectory::drop removes the directory before its registration drops.
  TeardownRegistry::release_all drains and removes under the pending mutex after grace, even for
  owners still alive. The same directory can be removed twice concurrently, registration can
  arrive after the drain, and grace does not bound filesystem work. C/launch.rs and G/session.rs
  independently supply one second from C/limits.rs SSH_RESOURCE_RELEASE_TIMEOUT and G/limits.rs
  SSH_CLEANUP. Make the registry session-owned, close admission, claim each cleanup once and
  release the lock before IO. Put the default grace in R/limits.rs. Test a blocked remover, late
  registration and simultaneous owner drop.
- **Askpass is invisible to stale-directory cleanup.** R/ssh_paths.rs declares a single regular
  file called config. R/ssh.rs prompt_socket puts askpass next to it. G/login.rs separately
  unlinks that socket, ignoring the result. After a crash with the socket present,
  shepr-platform/owned_runtime.rs contents_owned rejects the directory on every sweep. Give the
  login socket its own registered socket directory or describe both typed entries to the same
  owner. Test a dead owner with both entries, and retain unrelated contents. The private runtime
  tree is the right location.

## Evidence from a machine

- **One SSH invocation borrows another's evidence.** R/ssh.rs RemoteSsh.established_session is
  set by any non-255 exit before normalization and never reset by set_attempt_deadline.
  command_failed can treat a silent 255 on a fresh connection as a link loss based on an earlier
  command. R/fleet.rs DriveReceiver::send even passes true directly. R/bridge.rs and
  R/machine_ssh.rs wait_for_server deliberately require the marker on this invocation. The same
  silent failure thus means Offline on one path and unrecognized on another. Have the common
  runner return per-invocation marker evidence with the exit and captures. Test success, master
  disappearance, silent new failure and marked silent failure through all three paths. Existing
  ssh/tests.rs and bridge/tests.rs test the classifier given the boolean.
- **Timeout classification ignores positive evidence.** R/ssh.rs command_timeout and
  classify_command_timeout mark a full command timeout as possible authentication. R/process.rs
  drops captured output on timeout, including the wrapper marker printed before running status.
  R/preflight.rs can consequently offer a login after authentication already succeeded and the
  remote command hung. Track marker arrival independently of the tail buffer, preserve it on
  timeout and classify a marked timeout as command failure. Test both sides of the marker and a
  short remaining attempt.
- **Authentication refusal depends on English stderr surviving intact.** R/failure.rs
  classify_ssh_diagnostic matches substrings in a lowercased formatted message, including
  context. R/ssh.rs does not control locale. A different diagnostic or a lost prefix after 16
  KiB of stderr becomes Unrecognized, then Repair in L/failure.rs and a scheduled attention
  retry in E/supervisor.rs. A refusal expressed in an unrecognized form can be retried.
  Conditional on client, locale and output. Pin the subprocess diagnostic locale where possible,
  classify raw evidence before adding display context, and require an operator for ambiguous
  pre-session refusals. Test unfamiliar, truncated and mixed diagnostics alongside known network
  errors. Text matching cannot prove the reason for every OpenSSH exit.
- **Shell noise and control records share a stream.** R/bridge.rs
  classified_remote_bridge_failure accepts the first matching substring anywhere on a stderr
  line, even before checking the process exit class. R/host.rs puts the class before potentially
  long detail, while R/process.rs retains the tail. Noise can supply a false class or evict the
  real one. R/discovery.rs json_records silently skips malformed newer responses in favor of
  older parseable lines. parse_client_status_json even skips valid records lacking identity.
  R/server_lifecycle.rs and R/fleet.rs use last_json_record without that extra rule. Preserve
  tolerated banners, frame a single result separately from diagnostics and reject ambiguous
  records. Test two results, a truncated final result, marker-like prose and oversized detail.
  Do not change the raw preamble order.
- **A shell result is assumed to be a stop result.** R/server_lifecycle.rs
  stop_remote_server_with_ssh interprets exit 3 or 4 directly as replacement or no server.
  R/ssh.rs normalize_remote_stdout permits a missing marker on nonzero exit. An account startup
  script exiting 4 before the wrapper runs can therefore lead to a clean fleet stop row.
  Conditional on the shell. Require evidence of command execution before decoding reserved stop
  statuses, with a typed completion record for same-build peers and at least the wrapper marker
  for cross-build peers. Exercise each code with and without a marker.
- **The wrapper does not always reach its exit remapping.** R/shell_command.rs
  posix_remote_output_command appends status handling after arbitrary script text.
  R/discovery.rs candidate_command intentionally exits early with 125, and a shell with errexit
  enabled can bypass the suffix for failed commands. Native 254 and remapped 255 are
  intentionally indistinguishable. R/bridge.rs explains this while R/ssh.rs command_failed drops
  the status altogether when stderr exists. Put the payload in an explicitly status-tested
  subshell and share one decoder and bounded formatter. Test early exit, errexit, 125, 126, 127,
  254 and 255. The SSH byte boundary forces a mapping or an additional record.
- **Discovery has two orchestration policies.** R/discovery.rs DiscoveryProgress collects PATH
  and known locations, tracks rejected paths and first probe failure.
  installed_remote_shepr_candidates plus R/fleet.rs first_answering repeats the sequence and
  loses rejected-path detail. A valid executable under a home containing a space can yield a
  quoting diagnostic in the client and "no shepr is installed" in fleet status. The build
  acceptance difference is intentional. Share enumeration, rejection evidence and selection with
  a supplied acceptance predicate, leaving resumability to the caller. Test the same
  rejected-only and mixed lists in both modes.
- **Candidate parsing changes or drops names.** R/discovery.rs
  remote_executable_from_path_recording_rejection trims each line before R/machine/executable.rs
  validates it. A trailing space can turn one pathname into another. TooLong, control and
  relative rejections vanish. The known-location script tests -x alone, which admits searchable
  directories. Both the script and the PATH lookup assume /bin/sh, a compatible account command
  parser, an absolute shell-plain PATH result, and HOME, CARGO_HOME or the two usual install
  trees. An absent shell or unconventional layout can look like a missing installation. Validate
  exact records, check regular file plus execute access, preserve rejection categories and
  report searched locations. Exercise spaces, relative PATH, a directory and missing HOME in the
  generated-script fixtures.
- **The number of candidates and the command budget are hand-counted.** R/limits.rs sets
  MAX_REMOTE_EXECUTABLE_CANDIDATES to 3 and SSH_OPERATOR_MAX_RESOLUTION_COMMANDS to 1 + 2 + that
  count. R/discovery.rs emits two paths in shell and truncates the combined list. Adding another
  path can silently discard it. Existing tests pin 3, 6 and truncation. Derive script generation
  and bounds from one ordered description of searches and test all distinct successful
  emissions. Bound parsing before accumulating all lines and quadratic deduplication. The 1 MiB
  stdout tail bounds bytes, but many tiny distinct absolute paths can make the work enormous
  before truncate.
- **Cache trust and invalidation use different identities.** R/failure/evidence.rs describes
  TargetUntrusted as possibly another host. R/machine_ssh.rs observe_failure leaves a Verified
  executable intact for this evidence. A later automatic attach can execute that path without
  verification after a host key or configuration repair. The bridge preamble still checks the
  build after invocation. R/machine/ssh_metadata.rs invalidation also removes the current file
  even if another process just replaced the rejected hint. These are stale-state risks on
  trusted hosts. Demote verified paths on changed target evidence and make cache invalidation
  conditional on the rejected generation or avoid deleting disposable hints. Test replacement
  between load and failure.
- **Target ownership is split by label.** shepr-config/validated.rs machine_label_diagnostics
  validates label uniqueness only. R/preflight.rs and R/fleet.rs run by row, E/supervisor.rs
  schedules by endpoint, while R/ssh_paths.rs and R/machine/ssh_metadata.rs share by target. Two
  labels with the same target can concurrently authenticate, prompt twice, or race two fleet
  stops. C/attach.rs Prepared::connect checks only ordered labels, so a connector for the wrong
  target under the same label passes its consistency check. Derive connectors from one validated
  fleet, bind label and target together and either reject repeated exact targets or share their
  action state. Test two labels, same target, and swapped targets under unchanged labels.
  Arbitrary SSH aliases cannot be deduplicated reliably from config alone.
- **Admission does real setup twice.** src/tui.rs drops admitted_connectors immediately.
  R/machine_ssh.rs prepare_for_launch already creates configs, then R/preflight.rs builds new
  transports. Each creation can sweep the runtime tree. State can change between admission and
  the later fatal setup check, after operator prompts. Pass the admitted connectors to preflight
  or factor out a pure path validation step. Test one creation per target and no prompts on
  deterministic refusal.
- **Transport configuration is partly ambient.** R/ssh.rs ssh_command resolves ssh through
  inherited PATH with cwd /, and write_managed_ssh_config_at includes ~/.ssh/config and
  /etc/ssh/ssh_config on every invocation. This is OpenSSH's home resolution, independent of
  P/app_paths.rs HOME. A changed alias, user config or PATH can redirect a retained probe
  between steps. Unsupported options fail at use. R/ssh_paths.rs assumes a 40-byte %C expansion
  and a dot plus 16 staging bytes. The path tests simulate those same values. docs/config.md
  correctly says keepalive options are fallbacks, so the 15 by 4 loss window in R/limits.rs is
  not guaranteed. Document the required SSH dialect and path assumptions, resolve the tool once
  per session, keep external config behavior explicit, and isolate the size calculation behind
  one tested layout. A local fixture can check argv and boundary lengths. It cannot prove every
  installed SSH implementation.
- **Whitespace-only targets pass startup.** shepr-config/machine.rs SshTarget::parse rejects
  empty strings and controls but accepts spaces and padded targets. R/ssh.rs passes the exact
  argument, R/ssh_paths.rs keys the socket by it and the error appears when that machine is
  reached. The password heuristic also explicitly rejects some path-bearing URL forms. Refuse
  blank and padded values at config load and pin the supported URL subset in docs/config.md and
  parser tests. Keep opaque aliases within that subset.
- **The relay fixture repeats the process exit contract.** R/relay/tests.rs re-execs the libtest
  binary with a literal fully qualified test name and exits 1 on idle expiry. That exit byte
  duplicates src/main.rs finish_bridge and L/process_status.rs across a necessary process
  boundary. Use ProcessStatus::Failed for the child and retain the parent assertion on the
  literal contract. The subprocess is necessary for blocked stdio. R/ssh_paths/tests.rs uses a
  short synthetic runtime spelling for length checks, which is appropriate. Add boundary cases
  with the profile suffix that production passes.

## Endpoint state and time

- **The window silently forgets sent requests.** E/hub.rs window_request sends first, then
  evicts the oldest entry at a literal 32 across all machines and kinds. admit intercepts only
  successful Observed, Master, Names and Interrupt replies. Errors fall through
  E/message_policy.rs to the ordinary lane or are dropped, leaving the entry outstanding.
  requests_lost does not drain this deque. G/session.rs separately tracks oneshots by numeric
  id. A delayed valid answer can disappear behind other queries, while the caller has been told
  the request was sent. Reserve bounded space before sending, key completion by endpoint,
  generation, boot and request, retire on failure, disconnect and expiry, and return explicit
  unavailable or unknown outcomes. Put the cap in C/limits.rs and test 33 interleaved requests,
  a hidden endpoint error and a reconnect. Do not retry mutations.
- **The ordinary command queue has no admission bound.** E/commands.rs enqueue coalesces only
  matching split ratios. Each lane can hold an unlimited VecDeque plus C/shell/ledger.rs
  entries. Its 60 second deadline starts only in send_next for a single in-flight request. A
  peer that keeps answering health while withholding command results can leave a growing backlog
  of old actions. E/connection_io/writer.rs bounds only frames already admitted to the writer.
  Bound pending count, bytes and age at admission, roll back refused tickets as unsent and test
  sustained non-coalescing input with healthy pongs and no command answers. I did not measure UI
  event rates.
- **Failed admission becomes uncertain delivery.** E/connection_io/writer.rs send returns errors
  for stopped, encode failure, byte cap or channel rejection before enqueue. E/registry.rs
  send_to returns NotSent and removes the connection. E/commands.rs send_next nevertheless
  records possibly_sent. This reports interruption for work known never to have entered the
  native writer. Specify a transport result distinguishing rejected, queued and unknown, and
  reserve uncertainty for accepted work. Test a full writer and failed encoding versus a write
  failure after queueing.
- **The effective write deadline depends on the IO result.** E/connection_io/writer.rs
  write_frame checks time only after zero or WouldBlock. Partial positive writes and Interrupted
  skip the check, and zero retries until timeout. C/handshake.rs switches to blocking mode and
  writes the opening before setting a read deadline. The current hello is small and a fresh
  socket usually buffers it, so the latter is a conditional risk. Use a single deadline-aware
  write primitive, fail WriteZero promptly and inject a clock for tests with tiny progress,
  repeated interruptions and a blocked opening. C/limits.rs names a frame timeout, not just an
  inactivity interval.
- **First local health starts before connection.** C/attach.rs Prepared::connect samples
  launch_now before geometry, connect, handshake and terminal setup in C/launch.rs. activate
  passes it into E/registry.rs new_at, where E/health.rs starts its ten-second initial snapshot
  window. The reader only starts at activate. A slow setup can leave no time for the first
  snapshot. Later connections use supervisor event time. Sample at activation for both, with an
  injected time in a test that advances past the heartbeat timeout between prepare and activate.
- **Probe response ordering is not structural.** E/registry.rs tick_health queues HealthPing and
  then reads Instant::now(). The writer and reader can run before that second sample.
  E/health.rs requires strictly later activity, so an immediate response stamped in between, or
  at equal clock resolution, can be ignored until a quiet healthy peer expires. Conditional
  race. E/connection_io/writer.rs EndpointReadActivity already publishes one atomic observation.
  Use a monotonically increasing arrival sequence sampled at probe admission, or correlate pong
  IDs, and test an inline response before send returns. The existing pre-probe frame test should
  continue to pass.
- **Failure delivery assumes event-loop order.** E/registry.rs record_failure removes a
  connection, prefers any stored writer error over the incoming cause, and coalesces failures by
  endpoint alone. E/hub.rs endpoint_lost checks generation for supervisor updates but still
  calls requests_lost by endpoint. reconcile explains why replacement cannot currently precede
  draining. Make failure consumption generation-specific, including lane cancellation, or
  require consumption before insertion through a disconnected state. Test a queued old failure
  followed by a new generation, and retain the typed shutdown or SSH cause alongside a secondary
  broken pipe.
- **Connection state is spread over independent flags.** E/supervisor.rs ReconnectState combines
  optional connector, generation, requested, requested_in_flight, watch_cancel, in_flight,
  attempt_started and online_since. Both spawn paths return connector None on JoinError and
  spawn_due skips that machine forever. The comment relies on C/fatal_panic ending the process,
  installed in C/launch.rs for the TUI. G/session.rs constructs WindowSession with its own
  runtime. I did not establish an equivalent fatal hook for every embedding. Use an enum with
  ownership per phase, and explicit lost-worker handling that terminates or recreates an
  attach-only connector without replaying an operator action. Test failed watch and failed
  connect joins in a nonfatal host.
- **Shutdown can race an authorized operation.** E/supervisor.rs checks shutdown before
  scheduling blocking work and before publishing its result. connect_once gets no cancellation
  flag. After the client closes, an already queued Restart can continue through resolution to
  stop and Start while runtime shutdown and SSH directory cleanup are underway. Conditional on
  scheduling and process lifetime. Check cancellation before each side effect, explicitly define
  what happens after stop acceptance and retain the resources needed to complete that policy.
  Test shutdown between verification, stop and bridge spawn.
- **Request allocation is ambient even inside pure move state.** E/choice/focus_lane.rs request,
  E/view.rs start_move, E/registry.rs release_unwanted_views and E/hub.rs window_request each
  call shepr-protocol/identity.rs RequestId::allocate. It is one global atomic, so I found no
  collision. The shell ledger rule in brokkr.toml covers only the shell. Supply one allocator at
  the session boundary, pass the ID into pure state transitions and lint other allocation sites.
  Keep a common namespace across the lanes. E/choice/preparing.rs otherwise checks endpoint,
  boot, generation and paired revisions before E/view.rs commits. I found no independent
  presentation bypass in the ordinary move or host-effect gate.

## Paths, configuration and host assumptions

- **A foreign profile's ignored selector can still refuse launch.** P/app_paths.rs
  resolve_paths_from_env_with_marker reads SHEPR_SOCKET_PATH and accumulates errors before
  discarding the value for another profile. shepr-core/env.rs SelectorPath rejects an empty,
  relative, padded or non-UTF-8 value. The other-profile test covers a valid path. Decide
  applicability from PaneMarker first and test the same invalid inputs for own, foreign and
  missing markers. Collapse resolve_paths_from_env and resolve_paths_with_config_from_env, which
  duplicate the marker read and differ only by a boolean.
- **The stop-all guard reads the environment again and loses errors.** P/profile.rs
  in_own_profile_pane returns false when marker parsing reports problems. Its comment relies on
  path resolution reporting them. The ordinary config path in P/app_paths.rs reads only the
  profile, never SHEPR_ENV. Thus a padded or non-UTF-8 SHEPR_ENV can fail resolve_for_client but
  pass src/cli/stop.rs run_stop_command's guard. A well-formed value other than "1" is also
  treated as outside by both. Carry a fallible, once-resolved pane owner into the guard, test
  malformed text before any fleet work and keep valid cross-profile use. P/profile.rs marker,
  from_marker and the error message independently spell release and dev. Derive decoding from
  marker and test the actual marker round trip as well as cargo profile mapping.
- **Runtime root policy is scattered.** P/app_paths.rs requires an absolute HOME even with
  explicit XDG bases, and uses /run/user/<effective uid> only if XDG_RUNTIME_DIR is unset,
  requiring a private 0700 nonsymlink fallback. R/ssh.rs ensure_ssh_runtime_dir additionally
  checks an explicit base and can reject the whole client at admission. A minimal SSH session
  without HOME or logind can fail even for an existing overridden socket.
  shepr-voice/pulse/discover.rs, shepr-usage/agy/desktop.rs and shepr-web/deploy.rs also
  construct /run/user paths. The desktop session bus and Pulse search policies have distinct
  purposes. Give shepr-platform the uid-root spelling, and P the resolved bases and requirements
  per operation. Document these prerequisites and test missing HOME, explicit bases, no logind
  and unsafe roots. A text rule can restrict direct root literals outside fixtures. The refusal
  message's 0700 can use PRIVATE_DIRECTORY_MODE like R/ssh_paths.rs.
- **Startup directory loss is silent.** P/app_paths.rs resolve_current_dir turns every
  current_dir error into None and fallback_cwd chooses /. L/local_server.rs
  server_daemon_working_dir instead selects HOME and build_server_daemon_command removes the
  handoff. The daemon then sees its own home as current, so a deleted launch directory can
  silently change relative terminal settings. Preserve the reason, report the chosen fallback
  once and test injected NotFound and PermissionDenied. Production path resolution always
  supplies home, while P/app_paths.rs rooted_at permits None, making the slash branch for a
  missing home in server_daemon_working_dir fixture-only under current constructors.
- **Address identity has hidden filesystem inputs.** P/address.rs same_socket_path tries full
  canonicalization and then parent canonicalization on every error. Permission, IO and symlink
  errors become the same as absence or inequality. The result changes whether a client may
  launch and whether guidance includes the selector. Restrict the missing-leaf fallback to
  absence, propagate other errors with both paths, and test looping links and missing parents
  alongside the existing symlink test. The override test using /x/a.sock and /run/user/1/shepr
  can actually issue canonicalization calls against the host. Use ScratchDir and socket routes
  for both sides, including L/guidance.rs overridden_address tests.
- **The wait watches the wrong parent for an override.** R/server_wait.rs wait_for_server
  combines paths.runtime_dir() with the selected socket's file_name. src/main.rs
  resolve_bridge_paths uses AppPaths::resolve, which can honor an override in the remote
  environment. Creation elsewhere then waits for SERVER_WAIT_RECHECK (30 seconds) or wakes on an
  unrelated namesake. Derive the directory and name together from ServerAddress and test a
  second parent. Also input_closed treats all non-interrupted read errors as a clean client
  departure, and src/main.rs returns success for it. Preserve unexpected IO errors and test a
  bad descriptor separately from EOF.
- **Profile layout still has copies outside the filename rule.** P/app_paths.rs builds the
  client directory with a formatted suffix and adds gui. P/layout.rs owns other leaves.
  C/launch.rs passes the shared state root to C/shell/sidebar/preferences.rs
  path_for_local_endpoint which adds client-shell and a socket-derived name. P/profile.rs
  describes shared preferences but distinct runtime socket spellings in fact select distinct
  files. scripts/window/mocks.py and scripts/window/settings.py repeat shepr-dev,
  shepr-dev-client/gui, session.json and usage-sources.json. Python needs an independent way to
  stage an isolated tree. Generate a layout fixture or check its expected relative paths against
  both production profiles, and extend the brokkr.toml profile path rule beyond literal Rust
  join calls. Preserve the intended shared vs per-socket distinction explicitly.
- **Cache naming repeats an algorithm and has no retirement.** R/machine/ssh_metadata.rs
  target_file_key and C/shell/presentation/topology.rs fnv1a64 repeat the same offset and prime
  for byte keys. The latter also names sidebar files. R/ssh_paths.rs takes a separate digest
  prefix for control paths with a different external format. Keep formats explicit, share the
  identical byte fold in core and test known names. Each distinct SSH target can leave a
  permanent JSON file containing the target and executable. MAX_METADATA_BYTES bounds a read,
  not accumulated files. Limit or prune only owned stale hints in the profile's ssh-metadata
  directory, tested with repeated config churn and unrelated files.
- **The runtime lock assumes a stable directory inode.** L/local_server.rs
  acquire_launch_lock_with takes a file lock under the runtime directory and then holds it
  through transition waits, spawn and readiness. Recreating a removed runtime directory permits
  another launcher to lock a different inode of the same name. The separate data-dir lease still
  arbitrates servers. The boot log handle and pathname can then describe different files.
  Conditional on runtime replacement during startup. Use the stable profile state directory for
  launch serialization or revalidate identity at phase changes. Test directory replacement and
  concurrent launches without claiming two active servers.

## Diagnostics, limits and smaller ownership issues

- **Restart text already disagrees with restore.** L/guidance.rs local_offer and
  C/shell/overlays/confirm_restart.rs lines both say agents are resumed where possible.
  docs/config.md Machines and the actual restore contract require a choice. C/preflight.rs test
  the_local_offer_says_what_a_restart_ends_and_what_is_restored pins the misleading words.
  G/login.rs has a third version. G/session.rs strips a literal "[y/N] " from the local prompt
  and uses rendered text as the decision token. Share the consequences and typed offer identity,
  let each renderer add controls, and assert the choice and boot in all presentations.
- **Operator commands depend on the calling executable.** L/guidance.rs operator_entrypoint uses
  launch_executable for dev, which shepr-platform/host.rs derives from current_exe. G/session.rs
  calls ensure_local, so a dev GUI mismatch can suggest running shepr-gui stop.
  server_ready_entrypoint_with already locates a sibling CLI for the daemon. The fallback
  "brokkr run --" also assumes a checkout and omits the explicit debug selection in the
  development instructions. Release assumes shepr on PATH. Resolve the CLI once from the
  installation and profile, test CLI, GUI, daemon and missing siblings. executable_file silently
  collapses metadata errors and shepr-platform/executable.rs has_execute_access loses errno,
  unlike sibling_server_executable's detailed metadata errors. Return a diagnostic with the
  fallback.
- **Build displays duplicate the ID.** L/guidance.rs running_build_mismatch and
  remote_sibling_mismatch print build_version() followed by a separate BUILD_ID.
  shepr-protocol/lib.rs and build.rs already format version+id. C/handshake.rs
  local_build_mismatch separately flattens guidance and R/machine_ssh.rs attempt writes another
  install instruction. Use a common structured pair and assert one occurrence per displayed
  identity. L/invocation.rs parse_server_version_line also accepts a missing separator after
  shepr-server because strip_prefix is followed by trim. Require the emitted delimiter and test
  fused words and trailing garbage.
- **Some status fields lose usable names.** R/server_lifecycle.rs remote_display_value and
  L/guidance.rs remote_sibling_mismatch duplicate the printable ASCII predicate. A legitimate
  non-ASCII socket path becomes "unknown", while binary and other fields pass through L/text.rs
  RemoteText, which permits printable Unicode and newlines. Define separate single-line and
  multiline renderers once, test Unicode, control bytes and tabs. R/discovery.rs
  client_build_mismatch also has unknown-identity fallbacks unreachable through
  parse_client_status_json's identity filter. Represent a validated status with mandatory
  identity or give missing identity its own error before selection.
- **Logging raw detail can retain private text.** R/machine/ssh_metadata.rs store logs target
  and full executable path at debug. R/machine_ssh.rs prepare_for_launch logs the raw target at
  warn. R/ssh.rs command_failed and R/bridge.rs ssh_bridge_exit_error_with_session include up to
  16 KiB of stderr. E/hub.rs attempt_failed logs the resulting text. L/local_server.rs
  launch_with_outcome copies up to 4096 bytes of boot stderr into a structured warning, and
  L/guidance.rs appends it to failure messages. Usernames, home paths, banners and configuration
  fragments can cross into persistent client logs. Terminal control filtering is not redaction.
  I found no evidence of a password or dictation payload actually logged. R/fleet.rs
  deliberately suppresses post-send drive diagnostics and the relay avoids input buffers. Keep
  those properties. Log endpoint label, stage, class, bounded safe detail and identifiers, leave
  private output at its owner, and test sentinel exclusion and length.
  scripts/check_structured_logs.py checks event shape but cannot infer sensitivity.
- **Boot-log cap and notice are unreliable.** L/limits.rs says success empties the log.
  L/local_server.rs launch_with_outcome returns on same-build readiness before testing
  BOOT_LOG_MAX_BYTES, intentionally retains output and reads a tail. ready_boot_notice stats and
  reads it again by pathname. Both metadata checks use is_ok_and, silently ignoring errors. The
  size check between probes cannot prevent a fast writer filling tmpfs. shepr-daemon/main.rs
  deliberately keeps stderr when logging fails. R/host.rs ensure_remote_server_running drops the
  returned boot_notice, so the remote client misses that warning. Use one bounded capture at the
  writer boundary, one typed result with metadata errors and an explicit retention policy.
  Surface a nonfatal warning over an appropriate status channel, never inject it into the
  preamble. Test oversized output coincident with ready, stat failure, and unavailable server
  logging.
- **Log fields and levels vary for the same lifecycle.** L/local_server.rs launch.server_start
  Pending and Retry lack socket, Ended lacks PID and socket, server_spawn has PID only.
  C/attach.rs logs an initial failure as WARN then can log endpoint.attempt again, whereas
  E/hub.rs uses INFO for ordinary attempt failures. E/supervisor.rs record_failure logs "refused
  authentication" even for a window HostKey result. R/machine_ssh.rs watch captures omit the
  child context that R/process.rs supplies for commands. Give each operation one final log with
  applicable target, generation, boot, PID, phase and cause, and require those fields per event
  in structured log checks. Test distinct host-key and refused-login messages.
- **Deploy notice errors have opposite effects.** src/cli/stop.rs deploy_notice ignores read_dir
  failure, flattens failed entries and uses unwrap_or(false) on P/lib.rs deploy_running lock
  errors. Unknown becomes no warning. A failure writing the warning to stderr instead prevents
  the requested stop via ?, even after remote stops in stop_everywhere. A successful remote
  stop's stderr warning is discarded in R/server_lifecycle.rs. Return typed active, inactive or
  unknown evidence alongside the stop, preserve a warning delivery error independently of
  attempting the stop, and test unreadable locks, broken output and remote success. Do not
  expose private deploy output. Move master directory and running suffix construction alongside
  P/lib.rs deploy_record.
- **Several local wait budgets start over or use stale time.** L/status.rs
  read_server_presence_at converts a deadline to a duration, then read_runtime_status_at does a
  stat before rebuilding a deadline. L/stop.rs wait_for_lease_release_or_new_boot computes
  remaining before probe_boot and sleeps against that old value. L/local_server.rs
  acquire_launch_lock_with and read_server_version_line sleep a full poll and check success
  before expiry. A late result can win and advertised worst cases can slip. Pass absolute
  deadlines through each phase, recompute after blocking operations and use the existing
  injected now/sleep pattern from launch_with_outcome for stop and probe loops. L/status.rs uses
  checked_add but ensure_running's timeout and R/fleet.rs send's wait can overflow Instant or
  Duration if called directly with extreme values. Current CLI wait is capped. Use a checked
  deadline constructor and boundary tests.
- **The tunable inventory stops at crate boundaries.** C/limits.rs owns queueing, health and
  retries, L/limits.rs lifecycle and heartbeat, R/limits.rs SSH, shepr-api/limits.rs requests
  and shepr-platform/limits.rs connects and boot tail. This layering is sound. The cross-layer
  sums and checks omit drains, and a few values live in unrelated places. L/limits.rs
  DRIVE_POLL, DRIVE_WAIT_SECONDS and DRIVE_PROJECT_* belong with drive callers. R/limits.rs uses
  separate 50 ms child polls and separate 16 KiB relay buffers on both ends. These can be
  independent if they have distinct tuning goals. SSH_WAIT_STDOUT_CAPTURE_LIMIT explicitly
  follows the stderr cap in prose but repeats its expression. Alias coupled defaults, list the
  operation budgets and inputs together in a build-checked table, and extend the numeric limit
  rule to inline comparisons such as E/hub.rs's 32. Existing clock text rules allow marked real
  IO, which does not make it injectable. R/process.rs
  a_stderr_pipe_held_by_a_background_process_does_not_block_the_result has to wait the real
  drain grace. Supply a private timing policy to runner and bridge tests.
- **Exit and grammar leftovers.** L/daemon_exit.rs FAILED_EXIT_CODE has no use beyond its
  definition in the Rust tree I searched. DaemonExit::code is used by its own round-trip test
  while production emits process_status().code(). L/stop.rs ServerStopExit repeats the mapping
  in discriminants, process_status and from_code, although numeric values already come from
  L/process_status.rs. Use one projection with round-trip tests and remove unused public
  aliases. The hidden top-level client command in src/cli/spec.rs, src/cli.rs and src/main.rs is
  the distinct route to C/startup.rs run_client without normal preflight. I found parser tests
  but no in-tree operator or script invocation of that bare command in my search. Candidate for
  deletion only, with lower confidence because external use is unknown. Keep status client and
  the bridge commands. A build check can inventory hidden commands and their producer or
  documented purpose.

## Boundaries worth preserving

The preamble order in R/host.rs, R/machine_ssh.rs and C/handshake.rs is a necessary two-party
contract. The bridge writes its own identity, then supplies or relays the server identity. Both
use shepr-protocol's preamble implementation. Preserve independent literal fixtures for
different builds and the existing bridge ordering tests. L/invocation.rs, R/args.rs and the CLI
grammar necessarily encode producer and parser shapes separately. Shared command words and
parse-back tests are the right enforcement. Keep the deliberate fleet-stop versus restart
distinction for a stopping server described in R/server_lifecycle.rs. I found no reason to
remove the legacy ping flags or bare ok stop handling.

I found no further issue in the simple P/layout.rs filename helpers, P/error.rs aggregation,
E/local_failure.rs lifetime decision or R/relay/watchdog.rs positive-byte boot-clock accounting.
I found no production write into a build directory, sibling checkout or another tool's cache in
the reviewed paths. The concrete cleanup issue is within shepr's own runtime tree. External SSH
configuration and helper behavior, distribution-specific diagnostics, actual device limits and
filesystem stalls remain unverified.
