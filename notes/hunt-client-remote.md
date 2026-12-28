# Client and remote defect hunt

Static review only. I traced the Rust paths, their tests and the relevant contracts in AGENTS.md, docs and reference. I did not build, run tests, start processes under review, contact a server or inspect any live installation. Confidence below refers to the code path. I have no measurements of how often the races happen. The suggested checks are for isolated fixtures.

## 1. Remote Restart can stop a replacement that the owner never saw

High impact, high confidence. AGENTS.md requires confirmation tied to the observed boot so a replacement survives. The remote stop protects only the interval after a second observation made *after* consent.

- In shepr-remote/src/host.rs, run_remote_client_bridge_with_answer has a RuntimeStatus, but for another build it writes just the build preamble and returns. The client handshake turns that into DifferentBuild. There is no boot in the offer.
- In shepr-client/src/shell/navigation/workspace_navigation.rs, confirm_machine_restart checks only that the entry still offers Restart. The GUI question in shepr-gui/src/login.rs also carries only the machine and action. The hub and supervisor pass ConnectMode::Restart without an identity.
- In shepr-remote/src/machine_ssh.rs, MachineSshConnector::connect verifies the installation, then server_lifecycle.rs calls remote_server_status and uses whichever foreign boot answers now as the expected boot for stop.

Let A cause the question. While it is open, another client stops A and starts B, also of a different build from this client. Even if A and B have the same build as each other, B has fresh panes. Confirm before the next automatic refresh. The conditional stop names B and succeeds. The existing BootChanged handling only protects a further replacement after this lookup.

Resolve the foreign boot before asking, carry that identity through the confirmation and supervisor, and invalidate the offer if the occupant changes. The local RestartResult::offer already demonstrates the right ordering. Test a same-build, different-boot replacement both during the question and during install verification. Keep the raw preamble unchanged.

## 2. The launch timeout can kill a server in its final save

High impact, high confidence in the interleaving. reference/session-save-shutdown.md promises an unbounded final save and retirement, with no automatic forced stop. The stop client itself respects this. A concurrent launcher can still kill the daemon.

In shepr-server/src/server/headless/bootstrap.rs the socket accepts stops before restore finishes. shepr-api/src/server/api_service.rs accepts a matching stop even while starting. A ping then reports stopping, which wins over starting in shepr-launch/src/status.rs. In shepr-launch/src/local_server.rs, launch_with_outcome disarms SpawnedDaemon only when it sees Running with this build. Stopping has no such branch, and probe_server_at has erased the stopping boot identity. At the 15 second readiness deadline the function returns boot_timeout. The armed guard in shepr-platform/src/daemon.rs kills the process group and child on drop.

For example, stop a freshly bound daemon before the launcher's first running poll. Let it finish restore and enter shutdown, then hold the final write past the remaining launch window. The launcher never sees Running. It kills the daemon while the stop caller is waiting. A slow retirement after the save has the same exposure. This does not require a permanently hung restore.

Retain identity through the transition states and separate launch cancellation from ownership of a daemon already serving or shutting down. Test a child that reports Starting then Stopping, with shutdown held beyond a shortened readiness deadline. Verify it survives the launcher's return. I did not test filesystem recovery after an interrupted save.

## 3. A prompt HealthPong can time out a healthy connection

High confidence. In shepr-client/src/endpoint/registry.rs, tick_health synchronizes reader stamps, calls send_to(HealthPing), then obtains a fresh Instant for ping_sent. The native writer in connection_io/writer.rs can consume the queued frame immediately. The server reader in shepr-server/src/server/client_transport.rs answers independently of the app loop.

If the client loop is descheduled after enqueue, the writer, server and reader can finish the round trip before ping_sent runs. EndpointHealth::sync_reader_activity in health.rs records the newer last_received but clears a pending ping only for a stamp strictly later than ping_sent_at. The real pong is now too early. Dispatch in client_loop/dispatch.rs does nothing else with HealthPong. On a quiet, already initialized connection, the client sends no further probe and expires it ten seconds later. With no configured machines that can exit the entire local client.

Mark the probe before publishing it to the writer, or correlate the reply with a probe sequence. Test with a transport that records the pong inside send before returning success, then advance past the timeout. The existing test for a frame received before the probe covers the opposite order.

## 4. Drive checks the build of an earlier process

High confidence in the missing binding, conditional on replacement and compatible request shapes. docs/drive.md requires matching builds. Both boundaries that enforce this have a gap.

- shepr-remote/src/fleet.rs, DriveReceiver::discover verifies a candidate and sibling, then retains a pathname. DriveReceiver::send runs that path in another SSH command. Replace the install between commands. The hidden receiver in src/cli/drive.rs deserializes just Action and runs local. A replacement CLI and its matching replacement server can run a start for a caller of a different build. Project needs no server to demonstrate this.
- In src/cli/drive.rs, local checks a ping, then ApiClient::request opens a fresh connection in shepr-api/src/client.rs. A successor can take the socket between them. The DriveStart request has neither the observed boot nor the caller build. A replacement that understands the request can create the workspace. The extra ping for Read cannot protect a mutation. The same split in src/cli/status.rs, print_full_status, can combine A's identity with B's counts in one fleet row.

Carry the initiating build in the receiver envelope and validate it in the process consuming the action. Bind the API operation to the observed server at dispatch, using a method that cannot silently ignore the guard. For a summary, omit counts if identity changed. Test by swapping the receiver after discovery and the socket after ping independently. Never resend a mutation to resolve uncertainty. I found no replay loop in DriveReceiver::send.

## 5. SSH command timeouts start after a potentially blocking pipe write

High confidence. In shepr-remote/src/ssh.rs, RemoteSsh::sh_output_with_timeout spawns ssh and synchronously writes the whole script to stdin. Only afterwards does process.rs, wait_with_output_timeout, start draining stdout and stderr, arm cleanup and start its timer. This defeats the command and attempt budgets in limits.rs.

DriveReceiver::send embeds the JSON in shell-quoted text. A valid 4096-byte prompt consisting of apostrophes expands to over 16 KiB through shepr-core/src/shell_quote.rs. That exceeds an 8 KiB Linux pipe. The CLI also forwards larger arguments before server validation. If ssh waits for user presence or stalls before consuming stdin, the parent can block outside the timeout. A child filling stderr before reading the script can deadlock both sides. Even a write that eventually completes gets the entire original wait again.

Start supervision and both drains before feeding stdin. Use one absolute deadline and cancellable input. A stand-in child that fills stderr before reading a larger-than-pipe script should time out and be reaped. I did not measure this host's pipe capacity.

## 6. The bridge's bounded join has an unbounded upload half

High confidence in the blocking operation, medium confidence in incidence with real SSH configurations. shepr-remote/src/machine_ssh.rs documents MachineSshConnection::ended as bounded. In bridge.rs, copy_upload_stream_to_writer uses blocking write_all on ChildStdin. BridgeUploadStop wakes a wait for local socket input only. bridge_connection calls upload.join() without a deadline before the bounded download and stderr drains.

If a second process holds the read end of the stdin pipe open without draining it, a large paste can fill the pipe. Killing or reaping the direct ssh child then does not release the write. Even after the download ends, the bridge worker retains download_shutdown and cannot complete the join. Explicit close can leave detached workers behind. The analogous inherited output descriptors already have special handling in BridgeDownload::finish and PipeCapture. I did not verify which installed SSH helpers retain stdin. An isolated child that forks a nonreading holder and exits can exercise this without SSH.

Make pipe writes nonblocking and wait for writability or cancellation. Test cancellation while the holder is still alive, including the reader's diagnostic join.

## 7. The five second sibling version check can wait forever after child exit

High confidence. shepr-launch/src/local_server.rs, read_server_version_line checks the deadline only while polling try_wait. After a successful exit it calls take(512).read_to_end on stdout with no deadline. A wrapper that prints the version line, leaves a background helper inheriting stdout and exits successfully causes the read to wait for the helper. The byte limit does not end a short read at newline. Conversely, output exceeding pipe capacity can block the child before exit because the parent is waiting instead of draining it.

This can hang local status client and full status, and strand the remote command past the discovery budget. Read concurrently through the same deadline, ending capture at the first line or size limit while bounding the wait for child exit. Check with a short valid line and an inherited open pipe.

## 8. A failed foreground login can be advertised as automatically retrying

High confidence. A full batch timeout yields AuthenticationPending and PossibleAuthentication. If the subsequent interactive ssh exits unsuccessfully, shepr-remote/src/preflight.rs keeps that original check. src/preflight/words.rs, result_notices passes its disposition to shepr-launch/src/guidance.rs. The AuthenticationFailed fallback prints "The client keeps retrying it."

MachineSshConnector::from_preflight in machine_ssh.rs correctly converts this same combination into a definite authentication failure. The first attach returns it without SSH and EndpointSupervisors::record_failure unschedules retries. Waiting as instructed will never reconnect. Derive both the notice and the initial supervisor result from the same post-prompt decision. Keep the refusal parked. Test the timeout followed by a failed prompt through both consumers.

## 9. A verified but broken executable can prevent discovery of a working install indefinitely

High confidence for the stated exit. In shepr-remote/src/machine_ssh.rs, MachineProbe::resolve immediately returns a Verified path. After a successful attach, replace that path with a broken executable shim that exits 1 without a preamble, and leave a matching installation in another known location. The shell wrapper still prints its output marker. bridge.rs reports the nonzero remote exit, which wins over the missing preamble in MachineSshConnection::ended. failure.rs and failure/evidence.rs classify ordinary exit 1 as RemoteFault. It neither invalidates the executable nor produces Incompatible, so observe_failure leaves Verified intact.

Every automatic attach keeps invoking the broken path. The machine has no Connect or Restart action in this failure state. Fresh discovery would skip that failing candidate and try the working one. This also contradicts the MachineProbe comment that an unreadable bridge opening demotes the path to a hint. Distinguish failure before bridge identity from a server-side error after identity. Reverify on the next attach after an unclassified remote failure before identity. Do not repeat a start or stop. Test exit 1 separately from the handled 125, 126 and 127 cases.

## 10. A stalled server watch can hide a running server indefinitely

High confidence in the missing local bound. shepr-remote/src/server_wait.rs limits an executing wait to one hour. MachineSshConnector::wait_for_server in machine_ssh.rs applies its deadline only to discovery. After spawning the watch it polls try_wait and cancellation forever. There is no startup acknowledgement or local expiry. A remote account startup file or wrapper stalled before executing the wait, with a responsive SSH transport, never starts the one-hour timer. SSH keepalives can succeed throughout.

The supervisor holds the connector in flight and never attaches even if another client starts a server. The operator can still cancel via Connect. This breaks the automatic pickup described in docs/config.md. Bound the local lifetime by the remote maximum plus setup and exit allowance, then return to attach-only recovery. This requires no periodic SSH status polling. Check with a watch child that stays alive without entering the remote wait.

## 11. The window reply table silently evicts live requests

High confidence in the mechanism, medium confidence in ordinary UI frequency. In shepr-client/src/endpoint/hub.rs, window_request sends first, evicts the oldest correlation at 32 entries and still returns true. admit consumes a valid Observed, Master, Names or Interrupt reply without forwarding it if the key was evicted. This table is shared across all endpoints and kinds. There is no eviction notification.

At the public WindowSession interface, issue 33 observations on a live target before servicing replies, with room in the transport queue. Even if all 33 are accepted and the server answers all of them, the first reply disappears. The same happens to an outstanding Master reply followed by 32 Names queries. The caller gets no warning that the response to a potentially successful mutation can no longer arrive.

One consumer sensitive to this is shepr-web/src/fleet.rs. Browser::poll records a pending read and sends another only when View::reply clears it. If that read is evicted, the view can stop refreshing indefinitely while the connection remains healthy. For a current read to be evicted it must itself be followed by 32 further submissions before its reply. The per-view limit of 20 inputs alone cannot do that. Names requests also use the table. I did not establish that the stock phone UI can generate enough overlapping requests to trigger this consequence.

Reserve capacity before sending, reject overload explicitly and retire stale correlations on disconnect or cancellation. Check that every accepted request either delivers its matching reply or reports its loss. A refused enqueue must be distinguishable from unknown delivery.

## 12. Other-profile socket selectors still fail path resolution

High confidence in behavior, lower severity. AGENTS.md says another profile ignores SHEPR_SOCKET_PATH. In shepr-paths/src/app_paths.rs, resolve_paths_from_env_with_marker validates that variable first and appends any refusal to target_env_problems. It clears the value on a profile mismatch but retains the error. A dev process with SHEPR_BUILD_PROFILE=release and an empty or relative selector fails instead of using the dev runtime socket. A normal pane exports a valid path. This edge needs a modified environment or script.

The valid-path mismatch test and invalid-selector test cover each rule separately. Decide precedence explicitly and test their intersection. To follow the stated profile rule, skip reading the irrelevant selector after validating the owner marker. Keep rejecting invalid applicable selectors.

## 13. Restart guidance describes automatic agent resume

High confidence. shepr-launch/src/guidance.rs, local_offer, and shepr-client/src/shell/overlays/confirm_restart.rs say agents are resumed where they can be. The local preflight test even requires that wording. docs/config.md says a restored agent pane starts no program until a client chooses Resume, New shell or Close pane. This is consequential at the point of consent to ending all pane processes. Describe the pending choices in both questions and update the wording test.

## Other observations and limits

- The BOOT_LOG_MAX_BYTES comment in shepr-launch/src/limits.rs says success empties the log. launch_with_outcome deliberately preserves it, as does the test a_ready_daemon_keeps_what_it_left_in_the_boot_log. Also the Running success return precedes the overflow check, so the bound is a check during polling, not a hard maximum on the retained file. Preserve the useful log and correct the assertion about successful boots.
- I found no separate defect in the ordinary no-server attach versus explicit Start selection, local restart's boot-change reoffer loop, positional preamble ordering, metadata target comparison, or the remote relay's idle clock. I checked the apparent loss of mouse and keyboard settings during a move. view::commit_move requests ReplayHostEffects after promotion, so dropping those effects while preparing is intentional.
- The highest priority changes are keeping restart consent bound to one boot and preventing a launcher from killing a daemon already shutting down. For process I/O, a shared deadline covering stdin, output, exit and cancellation would address several independent hangs. Extending the numeric timeouts alone leaves the blocking operations outside them.
