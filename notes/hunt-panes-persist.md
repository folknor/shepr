# Pane processes and session persistence

Static review only. I followed the launch, input, observation, exit and save paths across crate boundaries and checked the local serde_json source pinned by Cargo.lock. I did not build, run tests, exercise a server, reproduce scheduler timings or inject filesystem faults. The sequences below are proposed regression cases. Paths below shepr-server, shepr-pty and shepr-mux are relative to each crate's src directory.

## 1. Dictation can submit text another client has just typed

High confidence. This crosses into shepr-server/server/pane_input.rs. AGENTS.md and docs/drive.md require an empty agent prompt before the server adds Enter. The evidence used for this decision survives user input that makes it obsolete.

Start with a recognized idle agent showing an empty prompt. Queue an ordinary text commit or paste from the window, then a final dictation from the phone before the agent redraws. The PTY actor can still have the first item in its inbox. Even if the first write has completed, the client process may not have run yet.

* PaneRuntime::try_send_bytes in shepr-mux/pane/runtime/input.rs enqueues the first input without invalidating prompt evidence.
* dictate reads the same empty screen. PaneTerminalCore::unchanged_prompt in pane/terminal.rs checks the content revision and synchronized output. Neither records input admission.
* try_send_dictation enqueues the dictation and Enter as one item. PtyIoInbox in shepr-pty/actor.rs preserves the earlier text ahead of that item. The agent receives both pieces and an Enter. The first client never asked to submit its draft.

The existing redraw test covers a different interleaving. Hold actor writes, admit text, then dictate against the same screen and inspect the queued bytes. Invalidate empty-prompt evidence on input admission across all routes. Require fresh prompt evidence after earlier input is delivered before permitting another automatic Enter. Checking queue length alone misses the interval after write and before redraw.

## 2. A successful host checkpoint can be overwritten after the freeze

High confidence in the ordering. Requires concurrent layout changes during a slow save. reference/session-save-shutdown.md says the warning checkpoint stands once saves freeze.

In shepr-server/app/session.rs, SessionSaver::blocked blocks a finished unsaved host request under some conditions, but allows work when the host result is Saved. App::service_session_saves in app/mod.rs reaps a completion and immediately calls start_background_session_save. HeadlessServer::handle_scheduled_tasks_headless in server/headless.rs calls sync_host_shutdown_freeze only after that.

1. Hold a host-only checkpoint in flight. Let a plain shell exit normally or close a pane. The live layout shrinks and sync_session_save_schedule arms an autosave. Let its five second debounce expire.
2. Complete the host write. Reaping sets the host result to Saved. The due autosave is now eligible and captures the smaller layout. A pending pane-exit checkpoint can cause the same race without the debounce.
3. The lifecycle takes the successful result, freezes and releases the inhibitor. freeze clears deadlines and releases exits but leaves the submitted write running. That write can replace or clear the warning file. Final shutdown skips a fresh capture while frozen.

Make a finished host result a barrier to all new submissions until the lifecycle consumes or cancels it. Test through service_session_saves with a held completion and a due mutation, including the pending-exit case.

## 3. The final save can undo a directory that the checkpoint actually saved

High confidence. CapturedLayout::recapture promises that a removed pane keeps its saved cwd. The implementation keeps a different snapshot.

In shepr-mux/persist/capture.rs, SessionCapture::into_job_with_layout clones bundle.snapshot before the writer reads any probes. In persist/actor.rs, PersistState::run resolves PendingCwds only into the writer's copy. SaveCompletion returns unit on success. The copy retained by shepr-server/app/session.rs never learns the resolved paths.

Suppose shell B changed from directory X to Y without OSC 7 since the last save. A dies by signal. Its checkpoint captures X for B, probes the still-live shell and writes Y. B then dies by signal before the removal autosave, with no other mutation. The existing checkpoint covers B as in exits_after_a_pane_exit_checkpoint_keep_its_layout. B's runtime and remembered Y go away. Stop before the debounce expires. capture_final_session_save_job recaptures the protected layout with no B probe and writes X over Y. The same loss is possible if the runtime remains but a fresh probe yields no usable answer.

Keep the resolved snapshot that the writer successfully published, paired with the pane identities. Extend the two-exit test to check directories as well as pane counts.

## 4. A layout the writer accepts can make the entire session unreadable

High confidence. docs/config.md promises layout restore. This case needs no damaged file or build change.

Repeatedly split the newest pane to form a chain of 64 splits. shepr-server/app/api/panes.rs and shepr-mux/workspace/pane_tree.rs accept the split if the target exists, a number is available and the new leaf has geometry. shepr-core/layout.rs collect_panes emits even zero-extent leaves, apply_pane_chrome maps every leaf and WorkspaceChrome::pane_size applies the minimum grid. There is no depth check here.

In shepr-mux/persist/schema.rs each LayoutSnapshot::Split adds an externally tagged enum object and a struct object. The session, workspace array, workspace and leaf add more nesting. persist/files.rs serializes with to_writer_pretty and checks only the 64 MiB byte bound. A small 65-pane chain fits. parse_session_file calls serde_json::from_str. In serde_json 1.0.157 src/de.rs the default remaining_depth is 128 and both deserialize_enum on an object and deserialize_struct charge it. The loader rejects the whole file before plan_restore can salvage other workspaces. The backup guard preserves bytes but restores no panes.

Use a flat node table for saved layouts or enforce a round-trip-safe bound before accepting a split. Include a second shallow workspace and a deep leaf with agent metadata in the round-trip case. Simply disabling recursion checks leaves recursive tree construction and traversal exposed to stack exhaustion.

## 5. Agent changes without a session ID do not schedule persistence

High confidence. The saved agent field determines whether a pane starts a shell or waits for New shell. docs/config.md explicitly includes agents whose session is unknown.

shepr-mux/persist/capture.rs capture_workspace saves waiting_agent or effective_agent separately from agent_session. In shepr-server/app/state/actions/events.rs update_terminal_state marks the session dirty only for mutation.session_ref_changed. shepr-detect/ownership/source/detection.rs computes that flag by comparing persisted session identities. Both are None when a screen-only agent arrives or leaves. label_pane_agent in app/state.rs invalidates only the shell projection.

Start from a clean saved shell in a dev server. Detect an agent without hooks and leave the layout alone. No autosave follows this change. After a crash restore launches a shell automatically. Conversely, save while that agent is present through an unrelated rename, then exit the agent back to the shell. Recovery can offer an obsolete agent choice. Even an orderly stop can use stale agent data if a protected exit layout exists and the agent change fails to invalidate it before the removal debounce.

Compare the persisted pane identity including agent kind around ownership updates. Exercise arrival, replacement and departure with no session reference and no cwd change. Keep ordinary Working and Idle transitions out of this comparison.

## 6. Reconnecting to an idle logind can leave saves frozen indefinitely

High confidence in the error path. I did not exercise logind. The shutdown reference promises thaw and a dirty live layout after cancellation.

In shepr-server/server/headless/lifecycle/host_shutdown.rs, watch_connection initially reads PreparingForShutdown and then awaits take_inhibitor_if_idle with error propagation before entering the loop that calls shared.cancel(). Suppose a warning froze saves, the bus disconnected, and shutdown was cancelled while disconnected. On reconnect the property is false, but Inhibit returns a permission or service error other than OperationInProgress. The function returns before clearing the previous true flag. monitor retains the pending warning and retries. As long as acquisition keeps failing, the server ignores mutations and even skips its final save despite repeatedly observing cancellation.

Publish a known idle state independently of successfully acquiring the next delay lock. Test a reconnect with the property false and a failing Inhibit call after a frozen generation.

## 7. A same-kind agent replacement in one foreground group is missed

High confidence in the detector transition, medium confidence in downstream impact because hook ordering varies. shepr-mux/pane/detect/probe.rs describes a new process of the same kind as a replacement. It records a ProcessInstance but checks only group changes for consecutive positive identifications.

A shell wrapper running two successive instances of the same agent without job control inside the wrapper can keep one foreground group. Let the first agent exit and the second start between probes. Both probes identify the same kind and group, with different process IDs and start times. observe_process_probe takes ObserveProbe, the presence reducer returns unchanged, and identified_process is overwritten. There is no exit, replacement publication, startup grace reset or OSC evidence clear. shepr-detect/ownership/source/detection.rs advance_replacement_start requires the exit and subsequent presence to admit a parked replacement start. In that path the old session can remain selected for persistence.

Exercise two probes with the same group and different incarnations, plus a parked startup. Distinguish actual replacement from a change in which member of a still-live multi-process agent was recognized.

## 8. Desktop input can get ahead of the deferred resume command

High confidence in queue ordering. I did not drive the clients. docs/config.md says Resume opens the saved conversation. The server can concatenate unrelated typing with its command.

shepr-server/app/agent_resume.rs installs the runtime and holds the command in Launching. In shepr-mux/terminal/state/mod.rs this is pending but waiting_agent returns None. The restore card disappears. The phone observer checks is_pending, but the ShellPaneInput arm of server/headless.rs accepts input for a viewed runtime straight away. PaneRuntime::try_send_bytes has no launch gate. Only later does app/pane_launch.rs send_resume_command append its command and carriage return.

Delay settlement, type a few characters into the now visible pane, then let launch settle. Those bytes can prefix the shell command and the resume carriage return submits them. This also applies to a paste arriving from another desktop view. Reserve the first user-input slot for resume or refuse user input with feedback until command admission. Check the order with a held launch and a recording ChildIo.

## 9. Directory durability is forgotten across save attempts

High confidence in the missing sync calls. Actual crash loss depends on the filesystem. shepr-mux/persist/files.rs explicitly requires syncing each newly created directory's parent before claiming durability.

For a session symlink pointing into missing directories, save_to_path_with_size_limit computes missing_directory_chain anew each time. It creates the directories before publication. If publication fails, or a parent sync fails after rename, the next attempt sees the directories already present. It can report Durable after syncing only the target file and leaf directory, without ever successfully syncing the parent entry that makes the leaf reachable. The ordinary first boot has a similar gap. shepr-platform's DataDirectoryLease::acquire creates the data root recursively before any save, and create_private_directory_all only calls DirBuilder. The writer never sees that root as missing.

Carry outstanding directory syncs through failures and include directories created during lease acquisition. A deterministic check can record sync calls across a failed first publish and a successful retry.

## 10. Session teardown can report success after failing to enumerate survivors

High confidence. This crosses into shepr-platform/src/process.rs. The documented teardown allowance permits incomplete teardown, but the log can positively report termination when the scan failed.

session_members flattens read_dir errors into an empty iterator and skips failures to open individual process handles. terminate_pane_session in shepr-mux/pane/teardown.rs treats an empty rescan after known handles exit as proof of success. Under descriptor pressure, a surviving background job that ignores hangup can be skipped on both scans. The leader exits, the worker logs pane.session_terminate Ok and returns before Term and Kill. The tracker then has no unfinished pane to report.

Return scan completeness separately from the safely identified handles. Preserve the checks against PID reuse. Retry incomplete scans during escalation and report an unknown result if the final scan is incomplete.

## 11. Two smaller PTY and terminal ordering failures

* **Resize failure becomes permanent for the same geometry.** High confidence. PaneRuntime::resize in shepr-mux/pane/runtime.rs updates current_size before the ioctl. shepr-pty/actor.rs apply_pending_resize removes the request and inserts its terminal replies even on error. fd.rs resize_pty_fd makes one ioctl attempt. A transient failure leaves the child at the old size while geometry reports the new one. shepr-server/app/pane_resize.rs sees no discrepancy and the runtime short-circuits the same size. Test a failed resize followed by the same target. Retain the unsatisfied target for retry and distinguish desired geometry from confirmed PTY geometry.
* **An older OSC 52 copy can arrive last.** High confidence in the race, unknown frequency. docs/clipboard.md describes keeping the newest waiting copy. In shepr-mux/pane/runtime/read_effects.rs the timeout flush collects clipboard writes under the actor reply-order lock but calls apply_immediate after write_terminal_responses returns and releases it. An ordinary read calls apply_immediate inside that lock. Pause a timer after it parses copy A and unlocks, let a read publish B, then resume the timer. The server gets B then A, even with ample queue capacity. DeferredEffectOrder covers cwd and color work only. Publish the timer's nonblocking clipboard effects in parser order too.

## Other observations and limits

* The launch coordinator orders its two lifecycle messages, but the child watcher does not wait for the reader to drain final PTY output. A final clipboard write can also lose its runtime generation if pane removal wins. I did not establish how often this happens. Waiting unconditionally for EOF would be unsafe when a descendant retains the slave.
* In shepr-pty/backend.rs the child reports only the last execve errno. If an earlier PATH entry contains the agent without execute permission and subsequent entries are absent, the failure becomes ENOENT. In shepr-mux/pane/runtime/spawn.rs the start log also takes the inherited shell program even for a direct agent launch. These can mislead launch diagnosis. I did not check every log consumer.
* PendingCwds::resolve walks the tree from its root for every probe through LayoutSnapshot::pane_mut. This is quadratic per workspace even on a balanced tree. A flat representation would also let the worker address each captured leaf directly. I did not benchmark it.
* I found no separate defect in the first-decision arbitration, settlement-before-death send order, strict restored chdir candidate selection, ordinary duplicate-session restore handling, pane-number validation or normal writer-retirement-before-socket-removal order. I did not audit emulator internals, every terminal motion, all hook arbitration paths, or kernel behavior under fault injection.
