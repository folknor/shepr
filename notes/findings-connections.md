# Findings: machines, SSH, launch, stop and the endpoint loop

1. An entry is removed entirely when completely resolved. No historical record
   stays here.
2. Stable IDs never change and are never reused; removal leaves a gap.
3. An entry adjudicated against, verified incorrect, or whose outcome is that no
   action is taken owes comments at the code sites it names - and, where the
   claim touches a documented contract, the relevant `reference/` or `docs/`
   page - before the entry is removed, so the finding is not hunted again.
4. Once all findings are resolved, the file gets deleted.
5. Finding IDs are never written into the code or other documents. They are
   stable only until this document is drained; the next hunt writes new ones,
   and they are never deduplicated through git history. Carry the context
   inline instead.

Entries with a defect hunt account come first. The order carries no other
meaning, and nothing here has been verified. Accounts are the hunters' own
words; where several describe one mechanism, each is kept. Every report has its
own path shorthand, listed at the end.

## NET-001 - Remote Restart can stop a replacement the owner never saw

**Defect hunt, client-remote.**

*Remote Restart can stop a replacement that the owner never saw*

High impact, high confidence. AGENTS.md requires confirmation tied to the observed boot so a replacement survives. The remote stop protects only the interval after a second observation made *after* consent.

- In shepr-remote/src/host.rs, run_remote_client_bridge_with_answer has a RuntimeStatus, but for another build it writes just the build preamble and returns. The client handshake turns that into DifferentBuild. There is no boot in the offer.
- In shepr-client/src/shell/navigation/workspace_navigation.rs, confirm_machine_restart checks only that the entry still offers Restart. The GUI question in shepr-gui/src/login.rs also carries only the machine and action. The hub and supervisor pass ConnectMode::Restart without an identity.
- In shepr-remote/src/machine_ssh.rs, MachineSshConnector::connect verifies the installation, then server_lifecycle.rs calls remote_server_status and uses whichever foreign boot answers now as the expected boot for stop.

Let A cause the question. While it is open, another client stops A and starts B, also of a different build from this client. Even if A and B have the same build as each other, B has fresh panes. Confirm before the next automatic refresh. The conditional stop names B and succeeds. The existing BootChanged handling only protects a further replacement after this lookup.

Resolve the foreign boot before asking, carry that identity through the confirmation and supervisor, and invalidate the offer if the occupant changes. The local RestartResult::offer already demonstrates the right ordering. Test a same-build, different-boot replacement both during the question and during install verification. Keep the raw preamble unchanged.

**Hygiene hunt, client-remote.**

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

**Hygiene hunt, tui-shell.**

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

**Design hunt, client-remote.**

*Remote Restart can stop a replacement the operator never saw*

High confidence. R/host.rs run_remote_client_bridge_with_answer knows the boot from status. On a mismatch it sends a second preamble containing only the server build. C/handshake.rs HandshakeError::class reduces that to DifferentBuild with the build in prose. C/shell/endpoints.rs MachineState::after_failure and action offer Restart.

The TUI stores an endpoint and label in C/shell/overlays/confirm_restart.rs. C/shell/navigation/workspace_navigation.rs confirm_machine_restart checks only that Restart is still offered. The window checks the action in shepr-gui/src/session.rs drive, asks by label in login.rs request and rechecks the action in C/shell/window.rs window_action. E/hub.rs dispatch and E/supervisor.rs request queue a bare ConnectMode::Restart. Only then does R/machine_ssh.rs connect reverify the installation and R/server_lifecycle.rs stop_server_of_another_build read the boot it will pass to stop_for_restart.

Suppose A led to the question. B of another build replaces A while the dialog is open or the request is queued. Even if B runs exactly A's build, these checks pass and B gets stopped. The existing conditional stop protects the interval from the later status read to the stop. It cannot cover the earlier interval. By comparison L/restart.rs RestartResult::offer keeps the observed value across decide and stop, L/guidance.rs local_offer names the boot, and C/preflight.rs restart_local passes that boot. R/fleet.rs stop_machine also keeps the observed boot.

Have the connector prepare a RestartOffer containing machine identity, observed BuildIdentity and BootId, via the already available status server operation before prompting. This can be a separate operator-initiated probe when Restart is selected. Keep both raw preambles unchanged. Share the rule for which observed occupant is eligible in L/restart.rs. Local waits out Starting, whereas R/server_lifecycle.rs parse_remote_server_status_json folds Starting into Running and R/host.rs attached_server_status also admits Starting to the mismatch path. Make that difference explicit. Render the offer in both clients. Carry the confirmed offer through the queue, reverify the installed pair and only stop the named boot. A newly observed mismatch needs fresh consent. Keep the server's conditional check. Test A to B before confirmation, after confirmation and after the last probe, including two boots of the same obsolete build, a current replacement, disappearance and final-save failure.

Two related type gaps in the same path

- R/args.rs RemoteCliCommand::ServerStop accepts &str even though stop_remote_server_with_ssh has &BootId and src/cli/stop.rs parses BootId. Keep the type until args renders it.
- L/stop.rs passes StopOrigin and Option<&BootId> separately. server_stop_request explicitly maps the impossible StartupRestart plus None to an unconditional operator stop. Replace the pair with Operator, Conditional(&BootId) and StartupRestart(&BootId) variants. Derive both the request and wait target from the same value. There is no current public caller of the impossible combination.

## NET-002 - The launch timeout can kill a server in its final save

**Defect hunt, client-remote.**

*The launch timeout can kill a server in its final save*

High impact, high confidence in the interleaving. reference/session-save-shutdown.md promises an unbounded final save and retirement, with no automatic forced stop. The stop client itself respects this. A concurrent launcher can still kill the daemon.

In shepr-server/src/server/headless/bootstrap.rs the socket accepts stops before restore finishes. shepr-api/src/server/api_service.rs accepts a matching stop even while starting. A ping then reports stopping, which wins over starting in shepr-launch/src/status.rs. In shepr-launch/src/local_server.rs, launch_with_outcome disarms SpawnedDaemon only when it sees Running with this build. Stopping has no such branch, and probe_server_at has erased the stopping boot identity. At the 15 second readiness deadline the function returns boot_timeout. The armed guard in shepr-platform/src/daemon.rs kills the process group and child on drop.

For example, stop a freshly bound daemon before the launcher's first running poll. Let it finish restore and enter shutdown, then hold the final write past the remaining launch window. The launcher never sees Running. It kills the daemon while the stop caller is waiting. A slow retirement after the save has the same exposure. This does not require a permanently hung restore.

Retain identity through the transition states and separate launch cancellation from ownership of a daemon already serving or shutting down. Test a child that reports Starting then Stopping, with shutdown held beyond a shortened readiness deadline. Verify it survives the launcher's return. I did not test filesystem recovery after an interrupted save.

## NET-003 - A prompt HealthPong can time out a healthy connection

**Defect hunt, client-remote.**

*A prompt HealthPong can time out a healthy connection*

High confidence. In shepr-client/src/endpoint/registry.rs, tick_health synchronizes reader stamps, calls send_to(HealthPing), then obtains a fresh Instant for ping_sent. The native writer in connection_io/writer.rs can consume the queued frame immediately. The server reader in shepr-server/src/server/client_transport.rs answers independently of the app loop.

If the client loop is descheduled after enqueue, the writer, server and reader can finish the round trip before ping_sent runs. EndpointHealth::sync_reader_activity in health.rs records the newer last_received but clears a pending ping only for a stamp strictly later than ping_sent_at. The real pong is now too early. Dispatch in client_loop/dispatch.rs does nothing else with HealthPong. On a quiet, already initialized connection, the client sends no further probe and expires it ten seconds later. With no configured machines that can exit the entire local client.

Mark the probe before publishing it to the writer, or correlate the reply with a probe sequence. Test with a transport that records the pong inside send before returning success, then advance past the timeout. The existing test for a frame received before the probe covers the opposite order.

**Hygiene hunt, client-remote.**

- **Probe response ordering is not structural.** E/registry.rs tick_health queues HealthPing and
  then reads Instant::now(). The writer and reader can run before that second sample.
  E/health.rs requires strictly later activity, so an immediate response stamped in between, or
  at equal clock resolution, can be ignored until a quiet healthy peer expires. Conditional
  race. E/connection_io/writer.rs EndpointReadActivity already publishes one atomic observation.
  Use a monotonically increasing arrival sequence sampled at probe admission, or correlate pong
  IDs, and test an inline response before send returns. The existing pre-probe frame test should
  continue to pass.

## NET-004 - SSH command timeouts start after a blocking pipe write

**Defect hunt, client-remote.**

*SSH command timeouts start after a potentially blocking pipe write*

High confidence. In shepr-remote/src/ssh.rs, RemoteSsh::sh_output_with_timeout spawns ssh and synchronously writes the whole script to stdin. Only afterwards does process.rs, wait_with_output_timeout, start draining stdout and stderr, arm cleanup and start its timer. This defeats the command and attempt budgets in limits.rs.

DriveReceiver::send embeds the JSON in shell-quoted text. A valid 4096-byte prompt consisting of apostrophes expands to over 16 KiB through shepr-core/src/shell_quote.rs. That exceeds an 8 KiB Linux pipe. The CLI also forwards larger arguments before server validation. If ssh waits for user presence or stalls before consuming stdin, the parent can block outside the timeout. A child filling stderr before reading the script can deadlock both sides. Even a write that eventually completes gets the entire original wait again.

Start supervision and both drains before feeding stdin. Use one absolute deadline and cancellable input. A stand-in child that fills stderr before reading a larger-than-pipe script should time out and be reaped. I did not measure this host's pipe capacity.

**Hygiene hunt, client-remote.**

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

**Design hunt, client-remote.**

*SSH command budgets exclude the write that can block them*

High confidence on the ordering, workload-dependent risk. R/ssh.rs sh_output_with_timeout writes the entire script synchronously to child stdin before R/process.rs wait_with_output_timeout installs RunningCommand, starts either output drain or starts its clock. R/fleet.rs DriveReceiver::send puts serialized request data inside that script. A child blocked before consuming a pipe-sized input can keep the caller outside the timeout indefinitely. A child writing enough startup output before reading can also block both sides. Even an eventual successful write starts a fresh full wait. I did not establish a minimum real prompt size that reproduces this.

Make one child runner own the absolute deadline, child guard and all three pipes from spawn. Drain both outputs immediately and feed stdin with cancellation or bounded nonblocking writes. Reap on timeout. Preserve finish_ssh_command's preference for a real SSH failure over a simultaneous broken stdin. Test using a stand-in that fills stderr before reading and another that never reads. Do not replay an uncertain drive submission.

## NET-005 - The bridge's bounded join has an unbounded upload half

**Defect hunt, client-remote.**

*The bridge's bounded join has an unbounded upload half*

High confidence in the blocking operation, medium confidence in incidence with real SSH configurations. shepr-remote/src/machine_ssh.rs documents MachineSshConnection::ended as bounded. In bridge.rs, copy_upload_stream_to_writer uses blocking write_all on ChildStdin. BridgeUploadStop wakes a wait for local socket input only. bridge_connection calls upload.join() without a deadline before the bounded download and stderr drains.

If a second process holds the read end of the stdin pipe open without draining it, a large paste can fill the pipe. Killing or reaping the direct ssh child then does not release the write. Even after the download ends, the bridge worker retains download_shutdown and cannot complete the join. Explicit close can leave detached workers behind. The analogous inherited output descriptors already have special handling in BridgeDownload::finish and PipeCapture. I did not verify which installed SSH helpers retain stdin. An isolated child that forks a nonreading holder and exits can exercise this without SSH.

Make pipe writes nonblocking and wait for writability or cancellation. Test cancellation while the holder is still alive, including the reader's diagnostic join.

**Hygiene hunt, client-remote.**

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

## NET-006 - The sibling version check can wait forever after the child exits

**Defect hunt, client-remote.**

*The five second sibling version check can wait forever after child exit*

High confidence. shepr-launch/src/local_server.rs, read_server_version_line checks the deadline only while polling try_wait. After a successful exit it calls take(512).read_to_end on stdout with no deadline. A wrapper that prints the version line, leaves a background helper inheriting stdout and exits successfully causes the read to wait for the helper. The byte limit does not end a short read at newline. Conversely, output exceeding pipe capacity can block the child before exit because the parent is waiting instead of draining it.

This can hang local status client and full status, and strand the remote command past the discovery budget. Read concurrently through the same deadline, ending capture at the first line or size limit while bounding the wait for child exit. Check with a short valid line and an inherited open pipe.

**Hygiene hunt, client-remote.**

- **The sibling version timeout does not cover the output read.** L/local_server.rs
  read_server_version_line polls for exit first, then reads up to 512 bytes synchronously
  without a deadline. A successful wrapper that left stdout open in a descendant can hang status
  forever. A noisy child blocked on a full pipe instead gets a misleading timeout. stderr is
  discarded, so even a short loader error becomes only an exit status. Use the same bounded
  subprocess owner with concurrent capped capture, explicit overflow and bounded drain. Test
  inherited stdout, long output and nonzero exit with a short diagnostic. Also cover failure to
  spawn the reaper in reap_version_child, which currently drops the moved Child without waiting.

## NET-007 - A failed foreground login is advertised as retrying automatically

**Defect hunt, client-remote.**

*A failed foreground login can be advertised as automatically retrying*

High confidence. A full batch timeout yields AuthenticationPending and PossibleAuthentication. If the subsequent interactive ssh exits unsuccessfully, shepr-remote/src/preflight.rs keeps that original check. src/preflight/words.rs, result_notices passes its disposition to shepr-launch/src/guidance.rs. The AuthenticationFailed fallback prints "The client keeps retrying it."

MachineSshConnector::from_preflight in machine_ssh.rs correctly converts this same combination into a definite authentication failure. The first attach returns it without SSH and EndpointSupervisors::record_failure unschedules retries. Waiting as instructed will never reconnect. Derive both the notice and the initial supervisor result from the same post-prompt decision. Keep the refusal parked. Test the timeout followed by a failed prompt through both consumers.

**Design hunt, client-remote.**

*Preflight predicts a different retry from the one the client performs*

High confidence, including a specific disagreement. R/ssh.rs classify_command_timeout can yield AuthenticationPending. R/preflight.rs classify_check calls that NeedsAuthentication. If the interactive command fails, preflight_with_checks keeps that check and stores Some(Err(...)). src/preflight/words.rs result_notices reads the original disposition, PossibleAuthentication. L/guidance.rs machine_preflight_notice delegates to failure_client_action and tells the operator the client keeps retrying. Its test even checks that wording.

R/machine_ssh.rs MachineSshConnector::from_preflight instead synthesizes Authentication for this combination. connect consumes the failure on first Attach. E/supervisor.rs record_failure clears next_attempt. With no queued request, this machine stays parked. The conservative behavior makes sense after a failed prompt. The notice is wrong. No prompt and a timeout after a successful prompt are distinct cases worth preserving.

The same broader decision, what the operator can do next, is split across those sites, C/shell/endpoints.rs MachineState::after_failure, action and set_machine_state, and C/client_loop/window.rs connect. The latter separately sets native_window and window_login. HostKey becomes unavailable with timed retry in the terminal and an actionable parked entry in the window. NoServer means a scheduled watch and a Connect entry. These are coherent today but the two flags, the timer and the entry can vary independently. A possible authentication timeout at startup can justify asking, while one at runtime can mean offline. Keep that context.

Resolve the prompt outcome once in R/preflight.rs into a final check with a typed first action and optional notice details. In the shared client, project a failure plus login capability to a machine state, available action and automatic plan (attach after delay, watch after delay, await operator). Let the supervisor own timing and queued operator priority. Render notices from the actual plan. Exercise a matrix covering definite refusal, ambiguous timeout with no prompt, failed prompt, successful prompt followed by timeout, and both host-key policies. Check the next operation and the notice together.

## NET-008 - A verified but broken executable blocks discovery of a working one

**Defect hunt, client-remote.**

*A verified but broken executable can prevent discovery of a working install indefinitely*

High confidence for the stated exit. In shepr-remote/src/machine_ssh.rs, MachineProbe::resolve immediately returns a Verified path. After a successful attach, replace that path with a broken executable shim that exits 1 without a preamble, and leave a matching installation in another known location. The shell wrapper still prints its output marker. bridge.rs reports the nonzero remote exit, which wins over the missing preamble in MachineSshConnection::ended. failure.rs and failure/evidence.rs classify ordinary exit 1 as RemoteFault. It neither invalidates the executable nor produces Incompatible, so observe_failure leaves Verified intact.

Every automatic attach keeps invoking the broken path. The machine has no Connect or Restart action in this failure state. Fresh discovery would skip that failing candidate and try the working one. This also contradicts the MachineProbe comment that an unreadable bridge opening demotes the path to a hint. Distinguish failure before bridge identity from a server-side error after identity. Reverify on the next attach after an unclassified remote failure before identity. Do not repeat a start or stop. Test exit 1 separately from the handled 125, 126 and 127 cases.

## NET-009 - A stalled server watch can hide a running server

**Defect hunt, client-remote.**

*A stalled server watch can hide a running server indefinitely*

High confidence in the missing local bound. shepr-remote/src/server_wait.rs limits an executing wait to one hour. MachineSshConnector::wait_for_server in machine_ssh.rs applies its deadline only to discovery. After spawning the watch it polls try_wait and cancellation forever. There is no startup acknowledgement or local expiry. A remote account startup file or wrapper stalled before executing the wait, with a responsive SSH transport, never starts the one-hour timer. SSH keepalives can succeed throughout.

The supervisor holds the connector in flight and never attaches even if another client starts a server. The operator can still cancel via Connect. This breaks the automatic pickup described in docs/config.md. Bound the local lifetime by the remote maximum plus setup and exit allowance, then return to attach-only recovery. This requires no periodic SSH status polling. Check with a watch child that stays alive without entering the remote wait.

**Hygiene hunt, client-remote.**

- **The server watch has no client-side completion bound.** R/machine_ssh.rs wait_for_server
  bounds only resolution, then polls until cancellation or ssh exit. R/server_wait.rs
  SERVER_WAIT_MAX starts only inside the remote helper. A shell hanging before the helper or a
  live SSH transport with a stuck command can park the supervisor indefinitely. Control
  keepalives test the connection only. Cancellation is first checked after resolution and spawn,
  so even an already cancelled watch can initiate SSH. Give the opening its own marker deadline,
  cap the whole watch by the remote lifetime plus transport allowance, and propagate
  cancellation through resolution. Test a live silent child and cancellation before spawn.
  Preserve the single long wait on an absent server.

**Design hunt, client-remote.**

- R/machine_ssh.rs wait_for_server passes a deadline to transport and resolution, then polls the child until exit or cancellation. R/server_wait.rs enforces the hour limit only once the remote helper runs. A live SSH session stalled before the helper starts or inside a check has no equivalent local bound. Distinguish setup deadline from the long watch lifetime. Add a local outer bound with grace and keep cancellation immediate. An ordinary idle wait should keep using the remote directory watch.

## NET-010 - The window reply table silently evicts live requests

**Defect hunt, client-remote.**

*The window reply table silently evicts live requests*

High confidence in the mechanism, medium confidence in ordinary UI frequency. In shepr-client/src/endpoint/hub.rs, window_request sends first, evicts the oldest correlation at 32 entries and still returns true. admit consumes a valid Observed, Master, Names or Interrupt reply without forwarding it if the key was evicted. This table is shared across all endpoints and kinds. There is no eviction notification.

At the public WindowSession interface, issue 33 observations on a live target before servicing replies, with room in the transport queue. Even if all 33 are accepted and the server answers all of them, the first reply disappears. The same happens to an outstanding Master reply followed by 32 Names queries. The caller gets no warning that the response to a potentially successful mutation can no longer arrive.

One consumer sensitive to this is shepr-web/src/fleet.rs. Browser::poll records a pending read and sends another only when View::reply clears it. If that read is evicted, the view can stop refreshing indefinitely while the connection remains healthy. For a current read to be evicted it must itself be followed by 32 further submissions before its reply. The per-view limit of 20 inputs alone cannot do that. Names requests also use the table. I did not establish that the stock phone UI can generate enough overlapping requests to trigger this consequence.

Reserve capacity before sending, reject overload explicitly and retire stale correlations on disconnect or cancellation. Check that every accepted request either delivers its matching reply or reports its loss. A refused enqueue must be distinguishable from unknown delivery.

**Hygiene hunt, client-remote.**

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

**Design hunt, client-remote.**

*Background requests have no reliable completion path in the hub*

High confidence for the loss paths. E/hub.rs window_request sends first and then, at 32 pending entries, evicts the oldest (RequestId, WindowTarget, CommandKind, u64) across all machines and kinds. admit recognizes only successful Observed, Master, Names and Interrupt replies there. An EndpointError follows PresentationGate instead. It can be dropped for a background endpoint or sent toward E/commands.rs, which never registered this request. requests_lost, settle_expired and next_deadline cover the ordinary lanes only. Unanswered entries can remain until eviction. A late valid reply for an evicted request is consumed without delivery.

Despite the name, C/client_loop/mod.rs uses this for terminal Master and follow requests too. C/shell/master/mod.rs pump_master has its own timeout. C/client_loop/window.rs forwards successes and shepr-gui/src/session.rs drive maintains further maps keyed by inner ids. Callers can experience a timeout in place of a known rejection. I did not measure whether 33 concurrent live requests occur or exhaustively check caller timeouts.

Extract a pending request table keyed by wire RequestId with endpoint, generation, boot and typed reply route. Construct the route and inner id from the outgoing command. Match the envelope before looking at success versus failure. Retire on reply, connection loss, cancellation or deadline and deliver a typed outcome. Refuse capacity before sending. Keep independent requests concurrent, separate from the shown endpoint's serialized command lane and the move's focus lane. Preserve checks on reply kind and echoed id. Test an offscreen rejection, disconnect, a stale generation, a full table and simultaneous requests on two machines. Missing evidence for a mutation must stay unknown.

## NET-011 - Another profile's invalid socket selector still refuses the launch

**Defect hunt, client-remote.**

*Other-profile socket selectors still fail path resolution*

High confidence in behavior, lower severity. AGENTS.md says another profile ignores SHEPR_SOCKET_PATH. In shepr-paths/src/app_paths.rs, resolve_paths_from_env_with_marker validates that variable first and appends any refusal to target_env_problems. It clears the value on a profile mismatch but retains the error. A dev process with SHEPR_BUILD_PROFILE=release and an empty or relative selector fails instead of using the dev runtime socket. A normal pane exports a valid path. This edge needs a modified environment or script.

The valid-path mismatch test and invalid-selector test cover each rule separately. Decide precedence explicitly and test their intersection. To follow the stated profile rule, skip reading the irrelevant selector after validating the owner marker. Keep rejecting invalid applicable selectors.

**Hygiene hunt, client-remote.**

- **A foreign profile's ignored selector can still refuse launch.** P/app_paths.rs
  resolve_paths_from_env_with_marker reads SHEPR_SOCKET_PATH and accumulates errors before
  discarding the value for another profile. shepr-core/env.rs SelectorPath rejects an empty,
  relative, padded or non-UTF-8 value. The other-profile test covers a valid path. Decide
  applicability from PaneMarker first and test the same invalid inputs for own, foreign and
  missing markers. Collapse resolve_paths_from_env and resolve_paths_with_config_from_env, which
  duplicate the marker read and differ only by a boolean.

**Design hunt, client-remote.**

- High confidence on behavior, medium on intended treatment. P/app_paths.rs resolve_paths_from_env_with_marker validates SHEPR_SOCKET_PATH before discarding it for a foreign profile. shepr-core/src/env.rs rejects empty or relative SelectorPath values. A malformed foreign override therefore prevents launch even though a valid foreign override is ignored. The existing other-profile test covers a valid path. Decide applicability from P/profile.rs PaneMarker first, then validate only applicable selectors if ignore is meant literally. Keep errors for unknown profile markers and malformed applicable selectors.

## NET-012 - Restart questions promise that agents resume by themselves

**Defect hunt, client-remote.**

*Restart guidance describes automatic agent resume*

High confidence. shepr-launch/src/guidance.rs, local_offer, and shepr-client/src/shell/overlays/confirm_restart.rs say agents are resumed where they can be. The local preflight test even requires that wording. docs/config.md says a restored agent pane starts no program until a client chooses Resume, New shell or Close pane. This is consequential at the point of consent to ending all pane processes. Describe the pending choices in both questions and update the wording test.

**Defect hunt, tui-shell.**

The restart question also says agents are resumed where possible.
docs/config.md and the restore cards describe a choice for each agent.
The question should explain that the owner must choose.

**Hygiene hunt, tui-shell.**

* The same dialog's lines say agents are resumed where possible. docs/config.md
  under Machines and crates/shepr-server/src/ui/restore_card.rs give the user a
  choice for each waiting agent. The window reuses the misleading lines. Give
  the restart offer one consequence description and test the fresh shells,
  Resume or New shell, and Close pane cases against both presentations.

**Hygiene hunt, client-remote.**

- **Restart text already disagrees with restore.** L/guidance.rs local_offer and
  C/shell/overlays/confirm_restart.rs lines both say agents are resumed where possible.
  docs/config.md Machines and the actual restore contract require a choice. C/preflight.rs test
  the_local_offer_says_what_a_restart_ends_and_what_is_restored pins the misleading words.
  G/login.rs has a third version. G/session.rs strips a literal "[y/N] " from the local prompt
  and uses rendered text as the decision token. Share the consequences and typed offer identity,
  let each renderer add controls, and assert the choice and boot in all presentations.

## NET-013 - Boot log comments, cap and notice disagree with the code

**Defect hunt, client-remote.**

- The BOOT_LOG_MAX_BYTES comment in shepr-launch/src/limits.rs says success empties the log. launch_with_outcome deliberately preserves it, as does the test a_ready_daemon_keeps_what_it_left_in_the_boot_log. Also the Running success return precedes the overflow check, so the bound is a check during polling, not a hard maximum on the retained file. Preserve the useful log and correct the assertion about successful boots.

**Hygiene hunt, client-remote.**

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

## NET-014 - A failed local observation is reported as no server

**Hygiene hunt, client-remote.**

- **A failed observation can become a positive absence report.** C/preflight.rs
  local_server_status logs a probe error and returns None. L/restart.rs offer treats this as
  NotNeeded initially and NoServer after BootChanged. L/guidance.rs local_notice then says the
  old server had already stopped and one starts now. A second observation could simply have
  timed out. Return a fallible observation with distinct absent, unavailable and present cases.
  Test BootChanged followed by an IO error and check the notice.

## NET-015 - A lost stop answer counts as an accepted stop

**Hygiene hunt, client-remote.**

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

**Design hunt, client-remote.**

*Stop evidence and failure classification should survive transport*

High confidence. L/stop.rs send_stop_request uses Accepted(None) for a confirmed clean save, an older bare ok, an empty response and certain transport failures. Accepted(Some(String)) means a reported save failure. FinalSaveUnreported is separate. Keep the decision to wait after ambiguous delivery, but represent acknowledgement, save evidence and observed shutdown separately. That permits accurate timeout wording without changing the older ok contract.

C/preflight.rs restart_local and src/cli/error.rs CliError::exit_code separately classify NotRunning and is_boot_mismatch. They agree and correctly preserve top-level final-save errors. R/server_lifecycle.rs decodes the two special exits, but a save failure, a missing report and any other ordinary nonzero exit become command_failed. R/fleet.rs maps StopOutcome to MachineStop, then src/cli/stop.rs maps it to HostStop. Give L/stop.rs one conversion to a conditional stop result with the full error on failure. Use that at both local boundaries, retain ServerStopExit as the process encoding and carry StopOutcome through fleet. For matched builds add a machine-readable failure detail to the private stop exchange if the client needs to distinguish save failure from transport loss. Retain generic failure for older commands. Never turn a nested changed occupant into permission to proceed after a failed save.

## NET-016 - A stop checks this caller's lease even for another socket

**Hygiene hunt, client-remote.**

- **The lease checked on stop is assumed to belong to the selected socket.** L/stop.rs
  stop_active_server_with_timeout always supplies paths.data_dir_lease_path(), including for an
  explicit override. P/address.rs knows only the socket. A server started with a different state
  root can be gone while an unrelated local daemon still holds this caller's lease. The command
  then reports a lease problem on the wrong server. Conditional on different roots. Encode
  whether the lease is known for this address, and test an overridden listener with a separately
  held local lease. Preserve the ordinary runtime shutdown ordering.

## NET-017 - The stop request type allows a restart without a boot

**Hygiene hunt, client-remote.**

- **The stop request type permits an unbound restart.** L/stop.rs server_stop_request accepts
  StopOrigin and Option<&BootId> independently. StartupRestart plus None falls through to
  ordinary server_stop(None). Current callers supply Some. Encode StartupRestart(&BootId) in the
  origin and remove the permissive arm. R/args.rs ServerStop also weakens the validated BootId
  to &str. Keep the type to serialization. Exhaustive matching and argv round trips can enforce
  both.

## NET-018 - Detached pipe readers can outlive their command

**Hygiene hunt, client-remote.**

- **Bounded retention does not bound readers.** R/process.rs PipeCapture::spawn_tail detaches a
  blocking thread. finish returns a snapshot after PIPE_DRAIN_GRACE while read_into can keep a
  pipe, thread and buffer forever. R/bridge.rs BridgeDownload::finish explicitly detaches on the
  same condition. R/machine_ssh.rs wait_for_server skips finish entirely on success and
  cancellation. A configured helper that repeatedly leaves descriptors open accumulates
  resources across retries. The existing process test kills its own descendant after proving the
  call returned. Use pollable pipes with a cancellation wake and join the workers. Assert live
  reader and descriptor counts return to baseline before the fixture holder exits, across
  repeated attempts.

## NET-019 - Retry budgets leave out cleanup time

**Hygiene hunt, client-remote.**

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

## NET-020 - Per-machine work assumes threads can always start

**Hygiene hunt, client-remote.**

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

## NET-021 - SSH directory teardown has two owners and holds a lock over IO

**Hygiene hunt, client-remote.**

- **Teardown has two owners and holds a global mutex across filesystem work.** R/ssh.rs
  ManagedSshConfigDirectory::drop removes the directory before its registration drops.
  TeardownRegistry::release_all drains and removes under the pending mutex after grace, even for
  owners still alive. The same directory can be removed twice concurrently, registration can
  arrive after the drain, and grace does not bound filesystem work. C/launch.rs and G/session.rs
  independently supply one second from C/limits.rs SSH_RESOURCE_RELEASE_TIMEOUT and G/limits.rs
  SSH_CLEANUP. Make the registry session-owned, close admission, claim each cleanup once and
  release the lock before IO. Put the default grace in R/limits.rs. Test a blocked remover, late
  registration and simultaneous owner drop.

## NET-022 - A leftover askpass socket blocks stale-directory cleanup

**Hygiene hunt, client-remote.**

- **Askpass is invisible to stale-directory cleanup.** R/ssh_paths.rs declares a single regular
  file called config. R/ssh.rs prompt_socket puts askpass next to it. G/login.rs separately
  unlinks that socket, ignoring the result. After a crash with the socket present,
  shepr-platform/owned_runtime.rs contents_owned rejects the directory on every sweep. Give the
  login socket its own registered socket directory or describe both typed entries to the same
  owner. Test a dead owner with both entries, and retain unrelated contents. The private runtime
  tree is the right location.

## NET-023 - One SSH command borrows another's evidence that the host was reached

**Hygiene hunt, client-remote.**

- **One SSH invocation borrows another's evidence.** R/ssh.rs RemoteSsh.established_session is
  set by any non-255 exit before normalization and never reset by set_attempt_deadline.
  command_failed can treat a silent 255 on a fresh connection as a link loss based on an earlier
  command. R/fleet.rs DriveReceiver::send even passes true directly. R/bridge.rs and
  R/machine_ssh.rs wait_for_server deliberately require the marker on this invocation. The same
  silent failure thus means Offline on one path and unrecognized on another. Have the common
  runner return per-invocation marker evidence with the exit and captures. Test success, master
  disappearance, silent new failure and marked silent failure through all three paths. Existing
  ssh/tests.rs and bridge/tests.rs test the classifier given the boolean.

**Design hunt, client-remote.**

*SSH exit evidence has two incompatible lifetimes*

High confidence. R/bridge.rs bridge_connection records this invocation's output marker. R/machine_ssh.rs wait_for_server looks for that marker in this child's stdout. Both use ssh_bridge_exit_error_with_session. A silent SSH-owned 255 after that marker is a link failure. The machine_ssh tests a_silent_255_uses_evidence_from_this_bridge_not_cached_verification and server_wait_uses_its_own_output_marker_for_a_silent_255 exercise this distinction.

R/ssh.rs RemoteSsh::sh_output_with_timeout instead latches established_session on any prior non-255 exit. It survives set_attempt_deadline and new child processes. normalize_remote_stdout consumes the marker without returning whether it was found. command_failed independently implements the silent-255 rule. R/discovery.rs path lookup, known locations and client status, R/server_lifecycle.rs server status and stop, and R/fleet.rs overview_of use the latch. DriveReceiver::send passes literal true.

Thus a first command that emits the marker then dies silently with 255 can be Unrecognized. A later command that never reaches the shell after a previous success can be Link. Sharing a control path does not establish that a particular child reached the host. R/failure.rs turns those into TargetUntrusted versus NothingLearned, affecting whether discovery resumes, as well as Repair versus Offline. Drive discards most of the diagnostic afterward.

Return a completed invocation with exit, marker observation and bounded output. Classify its exit once in R/failure.rs before adding context. Preserve the remote bridge's explicit failure record and the 254 ambiguity. Remove the caller-provided bool and transport latch. Test both orderings with the same fake SSH transport, plus a failed command with startup noise and no marker.

## NET-024 - A timed out command loses the marker that proves login succeeded

**Hygiene hunt, client-remote.**

- **Timeout classification ignores positive evidence.** R/ssh.rs command_timeout and
  classify_command_timeout mark a full command timeout as possible authentication. R/process.rs
  drops captured output on timeout, including the wrapper marker printed before running status.
  R/preflight.rs can consequently offer a login after authentication already succeeded and the
  remote command hung. Track marker arrival independently of the tail buffer, preserve it on
  timeout and classify a marked timeout as command failure. Test both sides of the marker and a
  short remaining attempt.

## NET-025 - Recognising a refused login depends on English stderr

**Hygiene hunt, client-remote.**

- **Authentication refusal depends on English stderr surviving intact.** R/failure.rs
  classify_ssh_diagnostic matches substrings in a lowercased formatted message, including
  context. R/ssh.rs does not control locale. A different diagnostic or a lost prefix after 16
  KiB of stderr becomes Unrecognized, then Repair in L/failure.rs and a scheduled attention
  retry in E/supervisor.rs. A refusal expressed in an unrecognized form can be retried.
  Conditional on client, locale and output. Pin the subprocess diagnostic locale where possible,
  classify raw evidence before adding display context, and require an operator for ambiguous
  pre-session refusals. Test unfamiliar, truncated and mixed diagnostics alongside known network
  errors. Text matching cannot prove the reason for every OpenSSH exit.

## NET-026 - Shell noise and control records share a stream

**Hygiene hunt, client-remote.**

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

**Design hunt, client-remote.**

*Keep SSH evidence typed until the final IO boundary*

High confidence. R/failure.rs SshFailureDiagnostic::from_error recovers exact origin only for a direct downcast. Otherwise it infers origin from EndpointFailure::cause. For example RemoteCandidateMismatch and ordinary incompatibility both display as Incompatible. Losing the wrapper turns the former into RemoteCompatibility. R/failure/evidence.rs treats the former as invalidating an executable and the latter as InstallChanged. R/machine_ssh.rs observe_failure also checks cause separately to demote a verified executable to a hint. Local setup classification likewise uses direct downcasts in local_setup_error and is_launch_fatal_setup_error, while L/failure.rs EndpointFailure::from_error searches sources. These are fragile contracts for adding context. I did not find a current wrapper that demonstrably corrupts a candidate mismatch.

Use a typed remote error carrying original evidence, public failure and optional IO kind. Let R/failure/evidence.rs answer cache disposition including recheck, discovery continuation and candidate rejection. Keep terminal-safe RemoteText at the display boundary. Project into EndpointFailure once when leaving the connector. Keep OpenSSH text recognition localized. For shepr's own errors, R/host.rs classified_bridge_failure renders a leading marker yet R/process.rs retains only the tail of stderr and R/bridge.rs scans it. A sufficiently long diagnostic can lose the classification. Retain the small record independently from the bounded tail.

## NET-027 - A shell's own exit code can read as a stop result

**Hygiene hunt, client-remote.**

- **A shell result is assumed to be a stop result.** R/server_lifecycle.rs
  stop_remote_server_with_ssh interprets exit 3 or 4 directly as replacement or no server.
  R/ssh.rs normalize_remote_stdout permits a missing marker on nonzero exit. An account startup
  script exiting 4 before the wrapper runs can therefore lead to a clean fleet stop row.
  Conditional on the shell. Require evidence of command execution before decoding reserved stop
  statuses, with a typed completion record for same-build peers and at least the wrapper marker
  for cross-build peers. Exercise each code with and without a marker.

## NET-028 - The remote wrapper does not always reach its exit remapping

**Hygiene hunt, client-remote.**

- **The wrapper does not always reach its exit remapping.** R/shell_command.rs
  posix_remote_output_command appends status handling after arbitrary script text.
  R/discovery.rs candidate_command intentionally exits early with 125, and a shell with errexit
  enabled can bypass the suffix for failed commands. Native 254 and remapped 255 are
  intentionally indistinguishable. R/bridge.rs explains this while R/ssh.rs command_failed drops
  the status altogether when stderr exists. Put the payload in an explicitly status-tested
  subshell and share one decoder and bounded formatter. Test early exit, errexit, 125, 126, 127,
  254 and 255. The SSH byte boundary forces a mapping or an additional record.

## NET-029 - Client and fleet run discovery with different policies

**Hygiene hunt, client-remote.**

- **Discovery has two orchestration policies.** R/discovery.rs DiscoveryProgress collects PATH
  and known locations, tracks rejected paths and first probe failure.
  installed_remote_shepr_candidates plus R/fleet.rs first_answering repeats the sequence and
  loses rejected-path detail. A valid executable under a home containing a space can yield a
  quoting diagnostic in the client and "no shepr is installed" in fleet status. The build
  acceptance difference is intentional. Share enumeration, rejection evidence and selection with
  a supplied acceptance predicate, leaving resumability to the caller. Test the same
  rejected-only and mixed lists in both modes.

## NET-030 - Candidate parsing changes or drops executable names

**Hygiene hunt, client-remote.**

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

## NET-031 - Discovery's candidate count and command budget are hand-counted

**Hygiene hunt, client-remote.**

- **The number of candidates and the command budget are hand-counted.** R/limits.rs sets
  MAX_REMOTE_EXECUTABLE_CANDIDATES to 3 and SSH_OPERATOR_MAX_RESOLUTION_COMMANDS to 1 + 2 + that
  count. R/discovery.rs emits two paths in shell and truncates the combined list. Adding another
  path can silently discard it. Existing tests pin 3, 6 and truncation. Derive script generation
  and bounds from one ordered description of searches and test all distinct successful
  emissions. Bound parsing before accumulating all lines and quadratic deduplication. The 1 MiB
  stdout tail bounds bytes, but many tiny distinct absolute paths can make the work enormous
  before truncate.

## NET-032 - Cached executables survive evidence of a different host

**Hygiene hunt, client-remote.**

- **Cache trust and invalidation use different identities.** R/failure/evidence.rs describes
  TargetUntrusted as possibly another host. R/machine_ssh.rs observe_failure leaves a Verified
  executable intact for this evidence. A later automatic attach can execute that path without
  verification after a host key or configuration repair. The bridge preamble still checks the
  build after invocation. R/machine/ssh_metadata.rs invalidation also removes the current file
  even if another process just replaced the rejected hint. These are stale-state risks on
  trusted hosts. Demote verified paths on changed target evidence and make cache invalidation
  conditional on the rejected generation or avoid deleting disposable hints. Test replacement
  between load and failure.

## NET-033 - Two labels for one target act independently

**Hygiene hunt, client-remote.**

- **Target ownership is split by label.** shepr-config/validated.rs machine_label_diagnostics
  validates label uniqueness only. R/preflight.rs and R/fleet.rs run by row, E/supervisor.rs
  schedules by endpoint, while R/ssh_paths.rs and R/machine/ssh_metadata.rs share by target. Two
  labels with the same target can concurrently authenticate, prompt twice, or race two fleet
  stops. C/attach.rs Prepared::connect checks only ordered labels, so a connector for the wrong
  target under the same label passes its consistency check. Derive connectors from one validated
  fleet, bind label and target together and either reject repeated exact targets or share their
  action state. Test two labels, same target, and swapped targets under unchanged labels.
  Arbitrary SSH aliases cannot be deduplicated reliably from config alone.

## NET-034 - Machine setup is built twice and matched up by order

**Hygiene hunt, client-remote.**

- **Admission does real setup twice.** src/tui.rs drops admitted_connectors immediately.
  R/machine_ssh.rs prepare_for_launch already creates configs, then R/preflight.rs builds new
  transports. Each creation can sweep the runtime tree. State can change between admission and
  the later fatal setup check, after operator prompts. Pass the admitted connectors to preflight
  or factor out a pure path validation step. Test one creation per target and no prompts on
  deterministic refusal.

**Design hunt, client-remote.**

*A machine should keep its identity and transport through preflight*

High confidence on structure. src/tui.rs launch creates and discards admitted_connectors before src/preflight.rs builds another set. R/preflight.rs MachineSshPreflight::run maintains parallel slices of machines and probes, checks selected indices, zips checks back into outcomes, zips outcomes with probes and returns two vectors. R/machine_ssh.rs MachineProbe::check temporarily takes its own ssh, then from_preflight moves it into ConnectorState.ssh beside a probe that still has an ssh slot. The connector separately stores label and target. C/attach.rs Prepared::connect accepts an independent machine slice and checks label order only. Same labels with swapped SSH targets would pass. I found no production caller doing that.

Build an admitted fleet once from ValidatedClientConfig. Each entry owns one MachineConfig, managed transport and executable resolution state. Run preflight on selected mutable entries, returning notices and leaving the actual connectors ready to move into supervisors. Keep fatal setup validation before any prompts or local restart. Let the window skip the prompt pass. Derive entries and labels from that same collection. This eliminates the transient impossible transport states, duplicate config creation and the need for a caller to reconstruct machine association by order.

R/preflight.rs also defines a test-only PreflightSsh, preflight and check_concurrently. The test every_machine_is_checked_at_once exercises the test scheduler. The sequencing helper is shared, but the real check_round's selected-index traversal, parallelism and per-round deadline are bypassed. Inject the per-machine check and clock into the actual round runner. Test nonadjacent authenticated entries and connector reuse there.

## NET-035 - SSH behaviour depends on ambient tools and config

**Hygiene hunt, client-remote.**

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

## NET-036 - Blank and padded SSH targets pass startup

**Hygiene hunt, client-remote.**

- **Whitespace-only targets pass startup.** shepr-config/machine.rs SshTarget::parse rejects
  empty strings and controls but accepts spaces and padded targets. R/ssh.rs passes the exact
  argument, R/ssh_paths.rs keys the socket by it and the error appears when that machine is
  reached. The password heuristic also explicitly rejects some path-bearing URL forms. Refuse
  blank and padded values at config load and pin the supported URL subset in docs/config.md and
  parser tests. Keep opaque aliases within that subset.

## NET-037 - The relay fixture repeats the exit contract

**Hygiene hunt, client-remote.**

- **The relay fixture repeats the process exit contract.** R/relay/tests.rs re-execs the libtest
  binary with a literal fully qualified test name and exits 1 on idle expiry. That exit byte
  duplicates src/main.rs finish_bridge and L/process_status.rs across a necessary process
  boundary. Use ProcessStatus::Failed for the child and retain the parent assertion on the
  literal contract. The subprocess is necessary for blocked stdio. R/ssh_paths/tests.rs uses a
  short synthetic runtime spelling for length checks, which is appropriate. Add boundary cases
  with the profile suffix that production passes.

## NET-038 - The ordinary command queue has no admission bound

**Hygiene hunt, client-remote.**

- **The ordinary command queue has no admission bound.** E/commands.rs enqueue coalesces only
  matching split ratios. Each lane can hold an unlimited VecDeque plus C/shell/ledger.rs
  entries. Its 60 second deadline starts only in send_next for a single in-flight request. A
  peer that keeps answering health while withholding command results can leave a growing backlog
  of old actions. E/connection_io/writer.rs bounds only frames already admitted to the writer.
  Bound pending count, bytes and age at admission, roll back refused tickets as unsent and test
  sustained non-coalescing input with healthy pongs and no command answers. I did not measure UI
  event rates.

**Hygiene hunt, tui-shell.**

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

## NET-039 - A refused send is reported as possibly delivered

**Hygiene hunt, client-remote.**

- **Failed admission becomes uncertain delivery.** E/connection_io/writer.rs send returns errors
  for stopped, encode failure, byte cap or channel rejection before enqueue. E/registry.rs
  send_to returns NotSent and removes the connection. E/commands.rs send_next nevertheless
  records possibly_sent. This reports interruption for work known never to have entered the
  native writer. Specify a transport result distinguishing rejected, queued and unknown, and
  reserve uncertainty for accepted work. Test a full writer and failed encoding versus a write
  failure after queueing.

**Design hunt, client-remote.**

*Sending and admission use misleading evidence*

High confidence for native transport. E/registry.rs send_to calls a successful queue admission Sent. E/commands.rs send_next classifies NotSent as possibly_sent. E/connection_io/writer.rs NativeEndpointTransport::send fails before accepting this frame on stopped writer, encoding failure, byte limit or batch enqueue refusal. A previously accepted frame may indeed have been partly written. That uncertainty belongs to earlier accepted work. E/hub.rs window_request instead returns false on that same refusal.

Define the transport contract as Enqueued or RejectedBeforeEnqueue, with a separate uncertain outcome only for implementations that really need it. Treat accepted commands as potentially delivered until acknowledged. Preserve connection revocation on overflow and never retry uncertain input. Check that a full queue marks the refused command unsent and an earlier outstanding request interrupted. I did not audit every shell message derived from DropReason.

## NET-040 - The endpoint write deadline depends on the IO result

**Hygiene hunt, client-remote.**

- **The effective write deadline depends on the IO result.** E/connection_io/writer.rs
  write_frame checks time only after zero or WouldBlock. Partial positive writes and Interrupted
  skip the check, and zero retries until timeout. C/handshake.rs switches to blocking mode and
  writes the opening before setting a read deadline. The current hello is small and a fresh
  socket usually buffers it, so the latter is a conditional risk. Use a single deadline-aware
  write primitive, fail WriteZero promptly and inject a clock for tests with tiny progress,
  repeated interruptions and a blocked opening. C/limits.rs names a frame timeout, not just an
  inactivity interval.

## NET-041 - The first health window starts before the connection does

**Hygiene hunt, client-remote.**

- **First local health starts before connection.** C/attach.rs Prepared::connect samples
  launch_now before geometry, connect, handshake and terminal setup in C/launch.rs. activate
  passes it into E/registry.rs new_at, where E/health.rs starts its ten-second initial snapshot
  window. The reader only starts at activate. A slow setup can leave no time for the first
  snapshot. Later connections use supervisor event time. Sample at activation for both, with an
  injected time in a test that advances past the heartbeat timeout between prepare and activate.

## NET-042 - Failure handling relies on event-loop order

**Hygiene hunt, client-remote.**

- **Failure delivery assumes event-loop order.** E/registry.rs record_failure removes a
  connection, prefers any stored writer error over the incoming cause, and coalesces failures by
  endpoint alone. E/hub.rs endpoint_lost checks generation for supervisor updates but still
  calls requests_lost by endpoint. reconcile explains why replacement cannot currently precede
  draining. Make failure consumption generation-specific, including lane cancellation, or
  require consumption before insertion through a disconnected state. Test a queued old failure
  followed by a new generation, and retain the typed shutdown or SSH cause alongside a secondary
  broken pipe.

## NET-043 - Reconnect state is spread over flags and can strand a machine

**Hygiene hunt, client-remote.**

- **Connection state is spread over independent flags.** E/supervisor.rs ReconnectState combines
  optional connector, generation, requested, requested_in_flight, watch_cancel, in_flight,
  attempt_started and online_since. Both spawn paths return connector None on JoinError and
  spawn_due skips that machine forever. The comment relies on C/fatal_panic ending the process,
  installed in C/launch.rs for the TUI. G/session.rs constructs WindowSession with its own
  runtime. I did not establish an equivalent fatal hook for every embedding. Use an enum with
  ownership per phase, and explicit lost-worker handling that terminates or recreates an
  attach-only connector without replaying an operator action. Test failed watch and failed
  connect joins in a nonfatal host.

**Design hunt, client-remote.**

*Reconnect scheduling needs explicit phases*

High confidence on the representable states. In E/supervisor.rs ReconnectState, in_flight, requested_in_flight, attempt_started, watch_cancel, generation, online_since, scheduled, next_attempt and an optional connector together encode a much smaller set of phases. spawn_due writes launch state separately for watch and connect. due_operation and next_retry_deadline independently implement which work takes priority, with the missing-connector guard outside due_operation. E/hub.rs supervisor_event returns the connector and records the outcome in separate calls.

There is a concrete dead end. Both spawn_blocking join-error branches publish a failure with connector None. The moved SSH connector is lost. record_failure can schedule another attempt, request can accept an operator request, yet spawn_due and next_retry_deadline skip that endpoint forever. This requires a task failure while the loop survives. I did not verify which panic configurations allow it. Generation exhaustion also clears only the timer and merits an explicit terminal state if retained.

Use a per-machine phase such as Scheduled(operation, at), Connecting(attempt), Watching(attempt, cancel), Connected(generation, since), Parked(reason). Keep a queued operator request orthogonal because it can arrive during a watch or attachment. Make the next wake and the operation come from one pending-work calculation. One generation-checked completion should restore resources and transition the phase. Retain enough immutable configuration to rebuild a lost connector or expose an explicit unrecoverable state. Never infer permission to Start or Restart from a lost worker. Preserve backoff measured from attempt start, stable-link reset, watch cancellation and priority of an explicit request.

Keep transport connected distinct from presentation usable. Today record_status takes ClientEndpointStatus::Online at handshake while C/shell/endpoints.rs EndpointState waits for the matching snapshot. Name the former event Connected. Replace Connecting's connected bool plus optional generation with AwaitingConnection and AwaitingSnapshot(generation), both retaining the optional stale display. E/health.rs seeing reader activity before presentation is valuable and independent.

## NET-044 - Closing the client can race an authorized restart

**Hygiene hunt, client-remote.**

- **Shutdown can race an authorized operation.** E/supervisor.rs checks shutdown before
  scheduling blocking work and before publishing its result. connect_once gets no cancellation
  flag. After the client closes, an already queued Restart can continue through resolution to
  stop and Start while runtime shutdown and SSH directory cleanup are underway. Conditional on
  scheduling and process lifetime. Check cancellation before each side effect, explicitly define
  what happens after stop acceptance and retain the resources needed to complete that policy.
  Test shutdown between verification, stop and bridge spawn.

## NET-045 - Request ids come from a process global at several sites

**Hygiene hunt, client-remote.**

- **Request allocation is ambient even inside pure move state.** E/choice/focus_lane.rs request,
  E/view.rs start_move, E/registry.rs release_unwanted_views and E/hub.rs window_request each
  call shepr-protocol/identity.rs RequestId::allocate. It is one global atomic, so I found no
  collision. The shell ledger rule in brokkr.toml covers only the shell. Supply one allocator at
  the session boundary, pass the ID into pure state transitions and lint other allocation sites.
  Keep a common namespace across the lanes. E/choice/preparing.rs otherwise checks endpoint,
  boot, generation and paired revisions before E/view.rs commits. I found no independent
  presentation bypass in the ordinary move or host-effect gate.

**Hygiene hunt, tui-shell.**

* The ordinary wire id allocator is a process static in crates/shepr-protocol/src/
  identity.rs RequestId::allocate, called by Ledger::open and the hub. The
  ledger's own Ticket and Master serial are separate local correlations with
  different lifetimes. The brokkr.toml shell-request-identity-is-the-ledgers
  rule seals only the RequestId spelling. The extra layer matters because
  Master expiry drops local interest but leaves the hub entry. Put wire ids
  and retirement in one session owner with typed continuation handles. Test
  cancellation followed by late answers across the two lanes. No practical
  counter exhaustion or current id collision found.

## NET-046 - The stop-all guard rereads the environment and hides errors

**Hygiene hunt, client-remote.**

- **The stop-all guard reads the environment again and loses errors.** P/profile.rs
  in_own_profile_pane returns false when marker parsing reports problems. Its comment relies on
  path resolution reporting them. The ordinary config path in P/app_paths.rs reads only the
  profile, never SHEPR_ENV. Thus a padded or non-UTF-8 SHEPR_ENV can fail resolve_for_client but
  pass src/cli/stop.rs run_stop_command's guard. A well-formed value other than "1" is also
  treated as outside by both. Carry a fallible, once-resolved pane owner into the guard, test
  malformed text before any fleet work and keep valid cross-profile use. P/profile.rs marker,
  from_marker and the error message independently spell release and dev. Derive decoding from
  marker and test the actual marker round trip as well as cargo profile mapping.

## NET-047 - Runtime root rules are scattered and need HOME

**Hygiene hunt, client-remote.**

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

## NET-048 - A lost launch directory is replaced silently

**Hygiene hunt, client-remote.**

- **Startup directory loss is silent.** P/app_paths.rs resolve_current_dir turns every
  current_dir error into None and fallback_cwd chooses /. L/local_server.rs
  server_daemon_working_dir instead selects HOME and build_server_daemon_command removes the
  handoff. The daemon then sees its own home as current, so a deleted launch directory can
  silently change relative terminal settings. Preserve the reason, report the chosen fallback
  once and test injected NotFound and PermissionDenied. Production path resolution always
  supplies home, while P/app_paths.rs rooted_at permits None, making the slash branch for a
  missing home in server_daemon_working_dir fixture-only under current constructors.

## NET-049 - Comparing socket addresses hides filesystem errors

**Hygiene hunt, client-remote.**

- **Address identity has hidden filesystem inputs.** P/address.rs same_socket_path tries full
  canonicalization and then parent canonicalization on every error. Permission, IO and symlink
  errors become the same as absence or inequality. The result changes whether a client may
  launch and whether guidance includes the selector. Restrict the missing-leaf fallback to
  absence, propagate other errors with both paths, and test looping links and missing parents
  alongside the existing symlink test. The override test using /x/a.sock and /run/user/1/shepr
  can actually issue canonicalization calls against the host. Use ScratchDir and socket routes
  for both sides, including L/guidance.rs overridden_address tests.

## NET-050 - The server watch looks in the wrong directory for an override

**Hygiene hunt, client-remote.**

- **The wait watches the wrong parent for an override.** R/server_wait.rs wait_for_server
  combines paths.runtime_dir() with the selected socket's file_name. src/main.rs
  resolve_bridge_paths uses AppPaths::resolve, which can honor an override in the remote
  environment. Creation elsewhere then waits for SERVER_WAIT_RECHECK (30 seconds) or wakes on an
  unrelated namesake. Derive the directory and name together from ServerAddress and test a
  second parent. Also input_closed treats all non-interrupted read errors as a clean client
  departure, and src/main.rs returns success for it. Preserve unexpected IO errors and test a
  bad descriptor separately from EOF.

**Design hunt, client-remote.**

- High confidence. R/server_wait.rs wait_for_server watches paths.runtime_dir() with the basename of server_address().socket(), while its probe uses the actual socket. src/main.rs resolve_bridge_paths uses AppPaths::resolve, so an override in another directory can miss the immediate wake and wait for SERVER_WAIT_RECHECK. Derive both parent and name from ServerAddress. Test creation at an override with an existing, quiet runtime directory.

## NET-051 - Profile directories are spelled outside the layout owner

**Hygiene hunt, client-remote.**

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

## NET-052 - Per-target and per-socket file names repeat one hash

**Hygiene hunt, client-remote.**

- **Cache naming repeats an algorithm and has no retirement.** R/machine/ssh_metadata.rs
  target_file_key and C/shell/presentation/topology.rs fnv1a64 repeat the same offset and prime
  for byte keys. The latter also names sidebar files. R/ssh_paths.rs takes a separate digest
  prefix for control paths with a different external format. Keep formats explicit, share the
  identical byte fold in core and test known names. Each distinct SSH target can leave a
  permanent JSON file containing the target and executable. MAX_METADATA_BYTES bounds a read,
  not accumulated files. Limit or prune only owned stale hints in the profile's ssh-metadata
  directory, tested with repeated config churn and unrelated files.

**Hygiene hunt, tui-shell.**

* path_for_local_endpoint hashes socket_path.to_string_lossy(). Distinct Linux
  byte paths can map to the same key before hashing. I did not establish a
  production socket selector admitting non-UTF-8. presentation/topology.rs is
  solely an FNV-1a implementation for this file name, duplicating target_file_key
  in crates/shepr-remote/src/machine/ssh_metadata.rs. The latter verifies the
  target on load. Move the byte-key function to a common lower crate, use raw
  path bytes and test fixed vectors and distinct invalid UTF-8 paths. Give
  shepr-paths ownership of the client-shell/local-*.json naming rule and extend
  the path literal lint. No other topology consumer found.

## NET-053 - The launch lock assumes the runtime directory is never replaced

**Hygiene hunt, client-remote.**

- **The runtime lock assumes a stable directory inode.** L/local_server.rs
  acquire_launch_lock_with takes a file lock under the runtime directory and then holds it
  through transition waits, spawn and readiness. Recreating a removed runtime directory permits
  another launcher to lock a different inode of the same name. The separate data-dir lease still
  arbitrates servers. The boot log handle and pathname can then describe different files.
  Conditional on runtime replacement during startup. Use the stable profile state directory for
  launch serialization or revalidate identity at phase changes. Test directory replacement and
  concurrent launches without claiming two active servers.

## NET-054 - Operator commands name whichever program is running

**Hygiene hunt, client-remote.**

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

## NET-055 - Build ids are printed twice and parsed loosely

**Hygiene hunt, client-remote.**

- **Build displays duplicate the ID.** L/guidance.rs running_build_mismatch and
  remote_sibling_mismatch print build_version() followed by a separate BUILD_ID.
  shepr-protocol/lib.rs and build.rs already format version+id. C/handshake.rs
  local_build_mismatch separately flattens guidance and R/machine_ssh.rs attempt writes another
  install instruction. Use a common structured pair and assert one occurrence per displayed
  identity. L/invocation.rs parse_server_version_line also accepts a missing separator after
  shepr-server because strip_prefix is followed by trim. Require the emitted delimiter and test
  fused words and trailing garbage.

## NET-056 - Legitimate names are shown as unknown

**Hygiene hunt, client-remote.**

- **Some status fields lose usable names.** R/server_lifecycle.rs remote_display_value and
  L/guidance.rs remote_sibling_mismatch duplicate the printable ASCII predicate. A legitimate
  non-ASCII socket path becomes "unknown", while binary and other fields pass through L/text.rs
  RemoteText, which permits printable Unicode and newlines. Define separate single-line and
  multiline renderers once, test Unicode, control bytes and tabs. R/discovery.rs
  client_build_mismatch also has unknown-identity fallbacks unreachable through
  parse_client_status_json's identity filter. Represent a validated status with mandatory
  identity or give missing identity its own error before selection.

## NET-057 - Client logs can keep private paths and command output

**Hygiene hunt, client-remote.**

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

## NET-058 - Lifecycle log lines differ in fields and levels

**Hygiene hunt, client-remote.**

- **Log fields and levels vary for the same lifecycle.** L/local_server.rs launch.server_start
  Pending and Retry lack socket, Ended lacks PID and socket, server_spawn has PID only.
  C/attach.rs logs an initial failure as WARN then can log endpoint.attempt again, whereas
  E/hub.rs uses INFO for ordinary attempt failures. E/supervisor.rs record_failure logs "refused
  authentication" even for a window HostKey result. R/machine_ssh.rs watch captures omit the
  child context that R/process.rs supplies for commands. Give each operation one final log with
  applicable target, generation, boot, PID, phase and cause, and require those fields per event
  in structured log checks. Test distinct host-key and refused-login messages.

## NET-059 - Local wait budgets restart or use old samples

**Hygiene hunt, client-remote.**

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

## NET-060 - Timing knobs lack one inventory across crates

**Hygiene hunt, client-remote.**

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

## NET-061 - Unused exit codes and a hidden client command

**Hygiene hunt, client-remote.**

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

## NET-062 - A silent listener can be taken for an absent one

**Design hunt, client-remote.**

L/status.rs status_probe_has_no_answer groups no listener, peer gone, timeout, empty reply and EndpointBusy. read_server_presence_at rechecks liveness on silence. L/stop.rs probe_boot peels timeout and busy back out, then calls everything else Gone, including an empty reply from a listener. wait_until_socket_stopped_or_new_boot adds a liveness check, but the final probe and possible last wait_until_boot_stops can again accept silence as Gone. This is a difference in the evidence accepted, not proof that an ordinary stop prematurely succeeds. Return typed probe observations for no listener, answered, busy, timeout, peer closed and invalid answer. Require actual absence or a successor identity where disappearance matters. Preserve the separate lease, socket and final-save checks.

## NET-063 - Machine-readable SSH output is captured as a diagnostic tail

**Design hunt, client-remote.**

Two other boundaries matter here.

- PipeCapture::spawn_tail is appropriate for diagnostics. R/process.rs also uses it for machine-readable stdout. R/limits.rs caps that at 1 MiB. Overflow silently drops the front including the output marker. normalize_remote_stdout can then report a missing marker for a successful command. Separate bounded complete output with an explicit overflow outcome from diagnostic tails. I did not establish which current drive responses reach that limit.

## NET-064 - The same probe error is classified twice

**Design hunt, client-remote.**

One actual duplicated policy is how to classify IO from local_server::server_presence on the remote host. R/host.rs attached_server_status uses L/local_server.rs LaunchError::remote_failure_class and L/failure.rs launch_io_allows_retry. R/server_wait.rs classified_wait_failure adds Interrupted, WouldBlock and the host/network unreachable and network-down kinds via is_link_error_kind. These paths can report Repair and Retry for the same probe. Put the shared probe decision in launch. Classify directory-watch errors separately if needed.

## NET-065 - Two sites decide which command shows a location

**Design hunt, client-remote.**

- High confidence. E/choice/focus_lane.rs FocusLane::request and C/shell/navigation/actions.rs focus_endpoint_target independently decide that selecting a pane fills the workspace, selecting a workspace shows the whole layout and selecting a machine sends nothing. They agree. Give LocationTarget one show_command conversion. Keep different ordering, focus acknowledgement and first-frame evidence where they are.

## NET-066 - Opening a connection takes independent stream, policy and guidance

**Design hunt, client-remote.**

- High confidence. C/attach.rs and E/supervisor.rs turn ServerAddress into a PathBuf and separately rendered mismatch guidance. E/connection_io.rs attach_endpoint_stream accepts a stream, policy, optional guidance and optional SSH owner independently. supervisor.rs establish even dismantles EndpointLink to do it. Move a local ServerAddress or owned SSH connection into one opening type that derives the stream, policy, guidance and end classification. Keep the foreground local active hello distinct from an inactive background hello. This removes combinations such as a machine using local mismatch guidance.

## NET-067 - Sibling versions are split and reassembled

**Design hunt, client-remote.**

- High confidence. L/invocation.rs parse_server_version_line parses a BuildVersion, splits it into a tuple and L/local_server.rs sibling_server_status reassembles it. Return BuildVersion directly. Move sibling discovery and the bounded version child out of local_server.rs into an installation module. Keep the launch lock, transition policy and daemon ownership together. Installation inspection is also used when no launch is requested.

# How each report spells its paths

**Defect hunt, client-remote.**

Static review only. I traced the Rust paths, their tests and the relevant contracts in AGENTS.md, docs and reference. I did not build, run tests, start processes under review, contact a server or inspect any live installation. Confidence below refers to the code path. I have no measurements of how often the races happen. The suggested checks are for isolated fixtures.

**Hygiene hunt, client-remote.**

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

**Design hunt, client-remote.**

I would change three boundaries first. Bind restart consent to a boot before asking. Make one machine own its SSH attempt, evidence and next action from preflight through reconnect. Give every outstanding protocol request an owner that can finish it on rejection or disconnect. The most consequential failures below occur where those facts cross boundaries.

Paths below use C for crates/shepr-client/src, E for C/endpoint, R for crates/shepr-remote/src, L for crates/shepr-launch/src and P for crates/shepr-paths/src. Other src paths start at the repository root unless a crate is named. Confidence is high for code paths unless qualified. Suggested checks are tests to add. This was static inspection only. I did not run builds, tests, SSH, servers or either UI, verify timing on Linux, or survey every server handler and caller outside the scope.

**Defect hunt, tui-shell.**

Static review only. Paths beginning with shell/ and client_loop/ are under
crates/shepr-client/src/. I traced the relevant producer and consumer code
and read test cases. I did not build, run tests, start a client, measure
timing or exercise a real terminal, display server or SSH connection.
Confidence describes the code path, not how often the condition occurs.

**Hygiene hunt, tui-shell.**

Static reading only. Paths below start in crates/shepr-client/src/ unless they start
with crates/, docs/, reference/, scripts/ or a root file name. Findings are grouped
by ownership. Confidence is high for code paths and literal comparisons unless
qualified. Failure scenarios are deductions. I did not run the program, tests,
helpers or host probes, check actual terminal behavior, or inspect live files.
I followed calls into other crates where they explain the shell. I did not audit
the connection machinery or usage figures independently.

# What the hunters would keep, and what they did not check

**Defect hunt, client-remote.**

- I found no separate defect in the ordinary no-server attach versus explicit Start selection, local restart's boot-change reoffer loop, positional preamble ordering, metadata target comparison, or the remote relay's idle clock. I checked the apparent loss of mouse and keyboard settings during a move. view::commit_move requests ReplayHostEffects after promotion, so dropping those effects while preparing is intentional.
- The highest priority changes are keeping restart consent bound to one boot and preventing a launcher from killing a daemon already shutting down. For process I/O, a shared deadline covering stdin, output, exit and cancellation would address several independent hangs. Extending the numeric timeouts alone leaves the blocking operations outside them.

**Hygiene hunt, client-remote.**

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

**Design hunt, client-remote.**

P/address.rs resolves override equivalence in one place, including canonical parents when the socket is absent. L/local_server.rs probing again after acquiring the lock is necessary. R/discovery.rs checks the installed pair while R/fleet.rs first_answering intentionally accepts an answering overview across builds. Those are different questions. Keep the hint versus verified distinction, the explicit operator-only starting bridge, the independent bridge and server preambles, MachineSshConnection's single end diagnosis, and the separate remote relay watchdog and endpoint heartbeat.

E/choice/preparing.rs keeps event-ordered surface evidence, and E/view.rs commit_move rechecks the live generation and current snapshot at commit. Replacing that with the reader's latest surface would mix different moments. E/message_policy.rs gives an exhaustive policy for ordinary presentation messages. The missing boundary is correlated background replies before that policy. I would preserve these owners through the supervisor and request changes.
