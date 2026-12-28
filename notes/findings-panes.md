# Findings: pane processes, session saves and shutdown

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

## PAN-001 - A successful shutdown checkpoint can be overwritten

**Defect hunt, panes-persist.**

*A successful host checkpoint can be overwritten after the freeze*

High confidence in the ordering. Requires concurrent layout changes during a slow save. reference/session-save-shutdown.md says the warning checkpoint stands once saves freeze.

In shepr-server/app/session.rs, SessionSaver::blocked blocks a finished unsaved host request under some conditions, but allows work when the host result is Saved. App::service_session_saves in app/mod.rs reaps a completion and immediately calls start_background_session_save. HeadlessServer::handle_scheduled_tasks_headless in server/headless.rs calls sync_host_shutdown_freeze only after that.

1. Hold a host-only checkpoint in flight. Let a plain shell exit normally or close a pane. The live layout shrinks and sync_session_save_schedule arms an autosave. Let its five second debounce expire.
2. Complete the host write. Reaping sets the host result to Saved. The due autosave is now eligible and captures the smaller layout. A pending pane-exit checkpoint can cause the same race without the debounce.
3. The lifecycle takes the successful result, freezes and releases the inhibitor. freeze clears deadlines and releases exits but leaves the submitted write running. That write can replace or clear the warning file. Final shutdown skips a fresh capture while frozen.

Make a finished host result a barrier to all new submissions until the lifecycle consumes or cancels it. Test through service_session_saves with a held completion and a due mutation, including the pending-exit case.

## PAN-002 - The final save can undo a directory the checkpoint saved

**Defect hunt, panes-persist.**

*The final save can undo a directory that the checkpoint actually saved*

High confidence. CapturedLayout::recapture promises that a removed pane keeps its saved cwd. The implementation keeps a different snapshot.

In shepr-mux/persist/capture.rs, SessionCapture::into_job_with_layout clones bundle.snapshot before the writer reads any probes. In persist/actor.rs, PersistState::run resolves PendingCwds only into the writer's copy. SaveCompletion returns unit on success. The copy retained by shepr-server/app/session.rs never learns the resolved paths.

Suppose shell B changed from directory X to Y without OSC 7 since the last save. A dies by signal. Its checkpoint captures X for B, probes the still-live shell and writes Y. B then dies by signal before the removal autosave, with no other mutation. The existing checkpoint covers B as in exits_after_a_pane_exit_checkpoint_keep_its_layout. B's runtime and remembered Y go away. Stop before the debounce expires. capture_final_session_save_job recaptures the protected layout with no B probe and writes X over Y. The same loss is possible if the runtime remains but a fresh probe yields no usable answer.

Keep the resolved snapshot that the writer successfully published, paired with the pane identities. Extend the two-exit test to check directories as well as pane counts.

**Hygiene hunt, panes-persist.**

1. **A checkpoint can go backwards on the final save.** In mux/persist/capture.rs, SessionCapture::into_job_with_layout clones the snapshot before PendingCwds::resolve. In persist/actor.rs, PersistState::run updates only the job copy. In app/session.rs, start_background_session_save keeps the earlier clone in ExitTicket, and finish_session_save promotes it on success. CapturedLayout::recapture skips removed runtimes. Suppose a second live shell changed from A to B without an OSC report. A checkpoint for the first pane captures A and writes B after probing. If the second pane also dies while that layout is protected, its runtime can be gone by the final save, which writes A back. See app/session/exit_checkpoint.rs and the test exits_after_a_saved_layout_with_an_unchanged_session_hold_nothing. The split between the two copies is definite. The precise two-exit timing is conditional. Return the resolved layout or resolved cwd patch with the successful completion and promote only that version. Test a successful probe followed by removal of its runtime and compare the checkpoint and final files.

**Design hunt, panes-persist.**

*Save the checkpoint that actually reached disk*

High confidence. This can roll back the cwd of an unrelated pane during a clean stop.

- In shepr-mux/persist/capture.rs, capture_workspace seeds each cwd from remembered evidence or TerminalState. SessionCapture::into_job_with_layout clones that snapshot for CapturedLayout **before** the worker resolves PendingCwds.
- In persist/actor.rs, PersistState::run updates the worker's copy and SessionWriter saves it. PendingSave returns only Result<(), SaveError>. In shepr-server/app/session.rs, finish_session_save installs the other copy from ExitTicket on success.
- CapturedLayout::recapture starts with that early copy and attaches probes only for runtimes still present. capture_final_session_save_job uses it while the preserved layout is authoritative. The missing-identity guard covers a missing map entry. A known pane with a removed runtime passes.

For example, pane B changes from /a to /b without OSC 7. An interrupted exit of A checkpoints both, and the worker successfully reads /b for B. B then suffers a checkpointed exit with no intervening session edit. PaneExitCheckpoint::would_hold allows the saved layout to stand, and removal drops B's runtime. Stop before the debounced save. The final rewrite can put /a back for B. Remembering /b in the runtime helps only while that runtime survives.

Have the worker return the resolved layout on successful checkpoint publication, including the captured pane identities, or return an ordered set of resolved changes to apply to the retained copy. Make that receipt the only way to mint a durable checkpoint. Refresh what can still be probed at final save. Preserve the existing mutation invalidation and the choice to keep the durable file if identities are inconsistent. Extend app/session.rs's multi-exit and final-rewrite tests with deliberately different pre-probe and published cwds, then remove the probed runtime and compare disk contents.

## PAN-003 - A deeply split layout makes the whole session unreadable

**Defect hunt, panes-persist.**

*A layout the writer accepts can make the entire session unreadable*

High confidence. docs/config.md promises layout restore. This case needs no damaged file or build change.

Repeatedly split the newest pane to form a chain of 64 splits. shepr-server/app/api/panes.rs and shepr-mux/workspace/pane_tree.rs accept the split if the target exists, a number is available and the new leaf has geometry. shepr-core/layout.rs collect_panes emits even zero-extent leaves, apply_pane_chrome maps every leaf and WorkspaceChrome::pane_size applies the minimum grid. There is no depth check here.

In shepr-mux/persist/schema.rs each LayoutSnapshot::Split adds an externally tagged enum object and a struct object. The session, workspace array, workspace and leaf add more nesting. persist/files.rs serializes with to_writer_pretty and checks only the 64 MiB byte bound. A small 65-pane chain fits. parse_session_file calls serde_json::from_str. In serde_json 1.0.157 src/de.rs the default remaining_depth is 128 and both deserialize_enum on an object and deserialize_struct charge it. The loader rejects the whole file before plan_restore can salvage other workspaces. The backup guard preserves bytes but restores no panes.

Use a flat node table for saved layouts or enforce a round-trip-safe bound before accepting a split. Include a second shallow workspace and a deep leaf with agent metadata in the round-trip case. Simply disabling recursion checks leaves recursive tree construction and traversal exposed to stack exhaustion.

**Hygiene hunt, panes-persist.**

2. **A save can pass the byte limit and still be unreadable.** mux/workspace/pane_tree.rs prepare_split and commit_split, shepr-core/src/layout.rs split_pane and collect_panes, and mux/workspace/geometry.rs accept increasingly deep trees. Even empty rectangles still have leaves. mux/persist/schema.rs represents every Split as nested JSON objects. persist/files.rs calls to_writer_pretty with a byte ceiling, while parse_session_file calls serde_json::from_str with its default recursion guard. A chain of 100 splits has over 128 nested containers and fits easily in 64 MiB. There is no corresponding write check. A restart can refuse the entire file. Deeper trees also exercise recursive clone, map, conversion, fingerprint and drop on finite stacks. Enforce a depth budget when planning a split and decoding a tree, or persist a flat node table with checked edges. Round-trip a maximally skewed accepted tree through the real file reader and reject the next split before launch. I did not verify every UI route to repeated splitting.

**Design hunt, panes-persist.**

*The writer accepts trees the reader refuses*

High confidence in the round-trip failure. I did not check practical UI limits on making this many splits.

shepr-server/app/api/panes.rs::handle_pane_split, shepr-mux/workspace/pane_tree.rs::prepare_split and shepr-core/layout.rs::TileLayout::split_pane have no nesting admission rule. Repeatedly splitting one descendant deepens the tree. workspace/geometry.rs can supply a minimum grid even for empty content. persist/schema.rs::LayoutSnapshot uses externally tagged recursive Split structures. persist/files.rs::save_to_path_with_size_limit caps pretty JSON bytes, but parse_session_file uses serde_json::from_str. In serde_json 1.0.157 src/de.rs, the initial depth budget is 128 and both object-form enums and structs consume it. A chain of 70 splits is enough, even with tiny leaf records. The write can succeed and the entire file can go through SessionLoad's unusable path on next boot, taking other workspaces with it. Backup preserves bytes, not automatic restoration.

Prefer a flat preorder sequence of split and leaf records with a checked arity fold at decode. Bound reconstruction for the recursive live operations or make those iterative. This keeps file depth independent of pane depth. A smaller alternative is one explicit tree-depth invariant enforced by split planning and saved-tree admission with headroom for leaf fields. Test deep skew and balanced trees through the actual byte writer and string reader. serde_json::Value round trips miss this boundary.

There is also a structural payoff. Today core Node, mux workspace/shape.rs::Shape<T> and LayoutSnapshot own the same recursive topology. PaneTree::map_shape, LayoutSnapshot::{from_shape,to_shape}, and pane_tree.rs::build_node walk between them. Keep one generic shape and its traversals in core, specialize it for live IDs and admitted saved leaves, and put the file encoding at the edge. Keep PaneTree's numbering, focus, root and zoom rules in mux.

## PAN-004 - Agent changes without a session id do not schedule a save

**Defect hunt, panes-persist.**

*Agent changes without a session ID do not schedule persistence*

High confidence. The saved agent field determines whether a pane starts a shell or waits for New shell. docs/config.md explicitly includes agents whose session is unknown.

shepr-mux/persist/capture.rs capture_workspace saves waiting_agent or effective_agent separately from agent_session. In shepr-server/app/state/actions/events.rs update_terminal_state marks the session dirty only for mutation.session_ref_changed. shepr-detect/ownership/source/detection.rs computes that flag by comparing persisted session identities. Both are None when a screen-only agent arrives or leaves. label_pane_agent in app/state.rs invalidates only the shell projection.

Start from a clean saved shell in a dev server. Detect an agent without hooks and leave the layout alone. No autosave follows this change. After a crash restore launches a shell automatically. Conversely, save while that agent is present through an unrelated rename, then exit the agent back to the shell. Recovery can offer an obsolete agent choice. Even an orderly stop can use stale agent data if a protected exit layout exists and the agent change fails to invalidate it before the removal debounce.

Compare the persisted pane identity including agent kind around ownership updates. Exercise arrival, replacement and departure with no session reference and no cwd change. Keep ordinary Working and Idle transitions out of this comparison.

**Design hunt, panes-persist.**

*One owner for the agent facts that change a save*

High confidence. Capture and invalidation disagree today.

- shepr-mux/persist/capture.rs::capture_workspace saves both current_session_identity_for_persistence() and waiting_agent().or_else(effective_agent).
- shepr-server/app/state/actions/events.rs::update_terminal_state marks the session dirty on mutation.session_ref_changed. It compares agent presence for label work and refreshes the projection on state changes. Neither covers a change of effective kind with no session reference. label_pane_agent in app/state.rs only affects the projection.
- shepr-detect/ownership/source/detection.rs computes session_ref_changed by comparing the identities from ownership/hooks.rs. Two absent identities compare equal even when the foreground changes from a shell to an agent, between agents, or back. app/session.rs::sync_session_save_schedule and the preserved-layout checks rely on the dirty signal.

A detector-only agent can appear after a plain shell autosave, stay up indefinitely, and leave that file describing a plain shell. Conversely an old New shell choice can survive departure. This matters after abrupt loss, and can also affect a stop that reuses a preserved exit layout. Ordinary fresh final capture sees the new facts.

Define the durable agent projection on TerminalState, for example Shell, AgentWithoutSession(Agent), or Resumable(PersistedAgentSession). Give the projection the precedence restore needs. Compare its borrowed identity before and after ownership or restore changes and use that same projection for capture. Keep Working/Idle churn, labels derived from agents and repeated observations out of the save schedule. Test all three no-reference transitions above, with and without a preserved layout.

The storage model compounds this. persist/schema.rs decodes Option<Result<...>> into separate optional agent_session and unusable_agent_session alongside an optional agent. persist/restore.rs::restore_workspace gives a valid session priority over the agent, uses the session's kind for a duplicate, and otherwise prefers the saved kind to a damaged source hint. A contradictory pair can be accepted without a damage notice. Keep malformed input and its diagnostic in a decoding result, then admit one disposition. Preserve the current source hint recovery and first-owner rule. A valid saved session already knows its agent. I did not establish that live ownership can generate contradictory kinds.

## PAN-005 - A failed shutdown inhibitor can freeze saves or end the watch

**Defect hunt, panes-persist.**

*Reconnecting to an idle logind can leave saves frozen indefinitely*

High confidence in the error path. I did not exercise logind. The shutdown reference promises thaw and a dirty live layout after cancellation.

In shepr-server/server/headless/lifecycle/host_shutdown.rs, watch_connection initially reads PreparingForShutdown and then awaits take_inhibitor_if_idle with error propagation before entering the loop that calls shared.cancel(). Suppose a warning froze saves, the bus disconnected, and shutdown was cancelled while disconnected. On reconnect the property is false, but Inhibit returns a permission or service error other than OperationInProgress. The function returns before clearing the previous true flag. monitor retains the pending warning and retries. As long as acquisition keeps failing, the server ignores mutations and even skips its final save despite repeatedly observing cancellation.

Publish a known idle state independently of successfully acquiring the next delay lock. Test a reconnect with the property false and a failing Inhibit call after a frozen generation.

**Hygiene hunt, panes-persist.**

22. **Shutdown monitoring assumes permission to inhibit.** headless/lifecycle/host_shutdown.rs watch_connection subscribes, reads PreparingForShutdown and awaits take_inhibitor_if_idle before entering the signal loop. Except for OperationInProgress, an Inhibit error tears down the watch. A host allowing signals but denying inhibition gets only reconnect samples, potentially missing a warning. On reconnect to an idle manager after a warning, that same failure occurs before shared.cancel(), so an old freeze can persist. monitor logs only at DEBUG when no warning is pending. Separate signal observation from optional inhibition, reconcile the property immediately and retry inhibition independently. Extend the existing fake bus test with denied inhibition and a cancelled warning across reconnect. No live logind tested.

**Hygiene hunt, server-core.**

* server/headless/lifecycle/host_shutdown.rs assumes a working system
  bus, login1 manager, readable PreparingForShutdown, and permission
  to take a delay inhibitor. A general Inhibit error propagates from
  take_inhibitor_if_idle out of watch_connection, dropping even a usable
  signal subscription. Only OperationInProgress gets the special case.
  Without a pending warning this is debug only. A restricted service
  can lose all early shutdown checkpoints despite readable signals.
  Separate watch availability from delay availability, keep watching
  when denied and report a change of capability once. Test denial
  followed by a warning and cancellation on the private bus. The
  independent manager delay ceiling and unbounded save IO are already
  documented in reference/session-save-shutdown.md.

* A reconnect while frozen is more consequential. watch_connection
  reads preparing=false but attempts Inhibit before shared.cancel().
  If that call fails repeatedly after a missed cancellation, requested
  can remain true and saves frozen despite a successful property read.
  Publish the observed cancellation before attempting reacquisition,
  then handle an OperationInProgress race as a fresh warning. Test
  warning, freeze, disconnect, reconnect idle with persistent denial.
  Confidence high in ordering, medium on host occurrence.

## PAN-006 - A same-kind agent replacement in one group is missed

**Defect hunt, panes-persist.**

*A same-kind agent replacement in one foreground group is missed*

High confidence in the detector transition, medium confidence in downstream impact because hook ordering varies. shepr-mux/pane/detect/probe.rs describes a new process of the same kind as a replacement. It records a ProcessInstance but checks only group changes for consecutive positive identifications.

A shell wrapper running two successive instances of the same agent without job control inside the wrapper can keep one foreground group. Let the first agent exit and the second start between probes. Both probes identify the same kind and group, with different process IDs and start times. observe_process_probe takes ObserveProbe, the presence reducer returns unchanged, and identified_process is overwritten. There is no exit, replacement publication, startup grace reset or OSC evidence clear. shepr-detect/ownership/source/detection.rs advance_replacement_start requires the exit and subsequent presence to admit a parked replacement start. In that path the old session can remain selected for persistence.

Exercise two probes with the same group and different incarnations, plus a parked startup. Distinguish actual replacement from a change in which member of a still-live multi-process agent was recognized.

## PAN-007 - Input can get ahead of a deferred resume command

**Defect hunt, panes-persist.**

*Desktop input can get ahead of the deferred resume command*

High confidence in queue ordering. I did not drive the clients. docs/config.md says Resume opens the saved conversation. The server can concatenate unrelated typing with its command.

shepr-server/app/agent_resume.rs installs the runtime and holds the command in Launching. In shepr-mux/terminal/state/mod.rs this is pending but waiting_agent returns None. The restore card disappears. The phone observer checks is_pending, but the ShellPaneInput arm of server/headless.rs accepts input for a viewed runtime straight away. PaneRuntime::try_send_bytes has no launch gate. Only later does app/pane_launch.rs send_resume_command append its command and carriage return.

Delay settlement, type a few characters into the now visible pane, then let launch settle. Those bytes can prefix the shell command and the resume carriage return submits them. This also applies to a paste arriving from another desktop view. Reserve the first user-input slot for resume or refuse user input with feedback until command admission. Check the order with a held launch and a recording ChildIo.

**Defect hunt, server-core.**

*A restored shell can receive user input ahead of its resume command*

High confidence in the ordering, timing-dependent in use.

app/agent_resume.rs start_restored_pane installs the runtime and holds the
known session's shell command until launch settlement. During Launching,
AgentResumeState::is_pending is true but waiting_agent returns None
(shepr-mux/src/terminal/state/mod.rs). ui/restore_card.rs therefore drops
the card, and server/pane_surface.rs publishes no restore_buttons. The
client's shell/restore_choice.rs stops intercepting input at that point.
This interval can be long if the child's directory is slow to enter.

The observer explicitly refuses pending panes. ShellPaneInput in
server/headless.rs checks for a runtime and visibility only. Type or paste
into this newly blank pane while launch is pending. The bytes can enter
the PTY queue before app/pane_launch.rs handles Launched and calls
send_resume_command. For example, a typed prefix can become part of the
shell command terminated by the server's carriage return. A successful
enqueue still clears the plan. This defeats the documented Enter action
to resume the saved conversation, even though launch succeeded.

Keep the launching pane unavailable to interactive input until the resume
command has queue priority. Show that state and report refusals. A test
can withhold settlement, submit text, then inspect the first queued bytes.
I did not check the line editing behavior of each supported shell.

**Hygiene hunt, server-core.**

* app/agent_resume.rs installs a runtime and holds a command until
  app/pane_launch.rs sees Launched. During this interval the mux
  AgentResumeState is Launching, is_pending is true and waiting_agent
  returns None. The restore buttons therefore disappear. In
  headless/endpoint_requests.rs observe_pane and interrupt_agent refuse
  pending resume. The ShellPaneInput arm of headless.rs requires a runtime
  and visibility but has no pending check. Text or a dictation paste can
  enter the fresh shell queue ahead of the deferred resume command.
  Client restore_choice.rs only protects a painted card. Confidence high
  in inconsistent admission, medium in timing on a normal client. Make
  user-input access a ready-runtime capability shared by shell, observer
  and teardown, with a separate launch-only sender. Hold settlement in
  a test, attempt input from both viewers and check the first queued bytes.

**Design hunt, panes-persist.**

*Make a restore choice and permission to type distinct states*

High confidence in differing admission, medium in how often clients can hit it.

shepr-mux/terminal/state/mod.rs has AgentResumeState plus independent start_failure, ownership and an external runtime. Launching has an optional Bytes command, so a consumed command and a missing command look alike. app/agent_resume.rs installs the runtime and holds the command. app/pane_launch.rs claims it after settlement and enqueues command plus carriage return through runtime/input.rs. Success here means queued. The agent can still fail later.

The sites answering whether input may proceed use different evidence.

- shepr-server/server/headless/endpoint_requests.rs::observe_pane and interrupt_agent refuse is_pending(), including Launching.
- server/headless.rs's ClientPaneInputEvent dispatch resolves a visible pane and requires a runtime. It passes dictation to server/pane_input.rs::dictate or other input to apply_client_pane_input_events without the pending check. The restore card in ui/restore_card.rs disappears when waiting_agent() goes away, which happens on entry to Launching. An early paste can therefore precede the deferred resume command in the same user queue. Even when Enter is refused, dictation still pastes. A slow child chdir makes the ordering easy to reason about.
- app/drive.rs::drive_prompt checks waiting_agent() only, then requires a matching idle offer. That independent offer check limits exposure. I have no evidence of an actual drive send in this interval.
- For the choice itself, app/agent_resume.rs::start_restored_pane checks waiting_agent plus no runtime, app/api.rs::PaneDiscard checks waiting_agent alone, and RestoreCard and start_restored_pane both infer New shell from the lack of a plan. They agree for normally constructed waiting states. persist/open.rs::open_and_summarize counts every pending choice as resumes_planned, including unknown sessions and dropped duplicates.

Have TerminalState return a typed waiting choice carrying either the plan or the agent needing a shell. Transition through a launching state that owns the pending command until one consuming settlement, then ready or failed with retained recovery information. Give App one checked client-input lookup against that state and runtime generation. Keep internal resume dispatch, key releases, observation, and drive offer validation as explicit separate capabilities. Preserve the runtime outside plain state. Test two clients choosing simultaneously, a paste between fork and settlement, and a failed enqueue. Count actual plans separately from shell choices.

**Design hunt, server-core.**

*A restore card and a launching shell need distinct input policies*

High confidence in the server-side gap, medium confidence in practical
reachability. shepr-mux/terminal/state/mod.rs::waiting_agent covers planned
and unknown sessions. is_pending also covers Launching. In app/agent_resume.rs
a planned resume installs a live runtime and holds the command. In
app/pane_launch.rs it only queues that command on the later successful
settlement. In between, ui/restore_card.rs::new no longer produces buttons,
shepr-client/shell/restore_choice.rs::route_restore_choices has no card to
guard, and server/headless.rs::apply_server_event accepts shell input on the
strength of runtime presence and visibility. The observer and interrupt
paths in server/headless/endpoint_requests.rs both refuse pending resume.

That is a window in which typed input or paste can precede the resume
command on its own shell. Hold settlement in a fixture, project the
launching pane to another viewer, send an ordinary key and inspect the
queue before releasing settlement. I did not verify every client-side input
gate. Give App a single interactive-runtime lookup that distinguishes
awaiting choice, launching, offline and ready. Use it for external input
and keep the launcher's own command separate. Surface the refusal so words
are recoverable. A plain new shell need not wait on an agent command.

## PAN-008 - A failed directory sync is forgotten on the next save

**Defect hunt, panes-persist.**

*Directory durability is forgotten across save attempts*

High confidence in the missing sync calls. Actual crash loss depends on the filesystem. shepr-mux/persist/files.rs explicitly requires syncing each newly created directory's parent before claiming durability.

For a session symlink pointing into missing directories, save_to_path_with_size_limit computes missing_directory_chain anew each time. It creates the directories before publication. If publication fails, or a parent sync fails after rename, the next attempt sees the directories already present. It can report Durable after syncing only the target file and leaf directory, without ever successfully syncing the parent entry that makes the leaf reachable. The ordinary first boot has a similar gap. shepr-platform's DataDirectoryLease::acquire creates the data root recursively before any save, and create_private_directory_all only calls DirBuilder. The writer never sees that root as missing.

Carry outstanding directory syncs through failures and include directories created during lease acquisition. A deterministic check can record sync calls across a failed first publish and a successful retry.

**Hygiene hunt, panes-persist.**

8. **Durability after a failed directory sync depends on call history.** mux/persist/files.rs save_to_path_with_size_limit syncs parents only for missing_directory_chain captured on that attempt. If creation succeeds and an ancestor sync fails, the retry sees existing directories and can declare Durable without retrying that sync. A failed first publication after mkdir has the same gap. Relevant to dangling links with new target directories. Contrast persist/recovery.rs copy_recovery which always syncs the recovery directory's parent. Carry outstanding sync work across attempts or establish and sync the owned directory chain before publishing. Fault-inject a first ancestor failure and record sync calls on retry. Crash consequences depend on filesystem behavior.

## PAN-009 - Teardown can report success after failing to look

**Defect hunt, panes-persist.**

*Session teardown can report success after failing to enumerate survivors*

High confidence. This crosses into shepr-platform/src/process.rs. The documented teardown allowance permits incomplete teardown, but the log can positively report termination when the scan failed.

session_members flattens read_dir errors into an empty iterator and skips failures to open individual process handles. terminate_pane_session in shepr-mux/pane/teardown.rs treats an empty rescan after known handles exit as proof of success. Under descriptor pressure, a surviving background job that ignores hangup can be skipped on both scans. The leader exits, the worker logs pane.session_terminate Ok and returns before Term and Kill. The tracker then has no unfinished pane to report.

Return scan completeness separately from the safely identified handles. Preserve the checks against PID reuse. Retry incomplete scans during escalation and report an unknown result if the final scan is incomplete.

**Hygiene hunt, panes-persist.**

39. **A failed session scan can be reported as a successful teardown.** shepr-platform/src/process.rs session_members flattens read_dir and entry errors, loses stat and handle failures, and returns an empty vector when leader reuse cannot be ruled out. mux/pane/teardown.rs terminate_pane_session interprets an empty confirmation scan as proof of termination once known handles exit. Restricted procfs or fd exhaustion can leave descendants behind with an Ok log. Keep the conservative signaling behavior, return scan completeness and distinguish unknown from empty. Test inaccessible procfs, handle failure, possible reuse and a genuinely empty session. The final Partial log can conversely show an empty survivors list when the last grace expired just before the final scan.

## PAN-010 - A failed resize is never retried at the same size

**Defect hunt, panes-persist.**

* **Resize failure becomes permanent for the same geometry.** High confidence. PaneRuntime::resize in shepr-mux/pane/runtime.rs updates current_size before the ioctl. shepr-pty/actor.rs apply_pending_resize removes the request and inserts its terminal replies even on error. fd.rs resize_pty_fd makes one ioctl attempt. A transient failure leaves the child at the old size while geometry reports the new one. shepr-server/app/pane_resize.rs sees no discrepancy and the runtime short-circuits the same size. Test a failed resize followed by the same target. Retain the unsatisfied target for retry and distinguish desired geometry from confirmed PTY geometry.

**Hygiene hunt, panes-persist.**

49. **Resize success has two meanings.** app/pane_resize.rs compares runtime.geometry() with target, mux/pane/runtime.rs resize updates current_size before asynchronous application, and PTY/actor.rs apply_pending_resize deliberately consumes failed ioctls and retains emulator replies. A child can keep its old size while the server considers the resize settled and a repeated identical size is a no-op. The test failed_resize_is_not_retried_and_its_replies_keep_their_place confirms the policy. Track desired and last applied child size separately or explicitly name this as emulator geometry, carry the rejected dimensions in diagnostics and test subsequent convergence. I found no independent second debounce duration.

**Design hunt, panes-persist.**

**Resize delivery, high confidence.** shepr-server/app/pane_resize.rs::panes_out_of_size and resize_workspace_panes compare with PaneRuntime::geometry. shepr-mux/pane/runtime.rs::resize sets current_size before the IO callback. shepr-pty/actor.rs::apply_pending_resize takes the latest request and inserts its replies even if the ioctl failed. It logs that the child kept its old size. The next identical target is already satisfied according to the runtime, so a transient failure can persist until another size change. The emulator's geometry is valid for rendering. It is also being used as evidence of PTY delivery. Make the actor own the last applied PTY size and bounded retry or explicit failure state for its newest request. Let runtime expose requested grid geometry honestly. Preserve reply order and decide explicitly how to report emulator dimensions when kernel delivery failed. Test failure then success at an unchanged target, plus supersession during failure. I did not exercise kernel errors.

## PAN-011 - An older OSC 52 copy can arrive last

**Defect hunt, panes-persist.**

* **An older OSC 52 copy can arrive last.** High confidence in the race, unknown frequency. docs/clipboard.md describes keeping the newest waiting copy. In shepr-mux/pane/runtime/read_effects.rs the timeout flush collects clipboard writes under the actor reply-order lock but calls apply_immediate after write_terminal_responses returns and releases it. An ordinary read calls apply_immediate inside that lock. Pause a timer after it parses copy A and unlocks, let a read publish B, then resume the timer. The server gets B then A, even with ample queue capacity. DeferredEffectOrder covers cwd and color work only. Publish the timer's nonblocking clipboard effects in parser order too.

## PAN-012 - A pane's last output can be lost at exit

**Defect hunt, panes-persist.**

* The launch coordinator orders its two lifecycle messages, but the child watcher does not wait for the reader to drain final PTY output. A final clipboard write can also lose its runtime generation if pane removal wins. I did not establish how often this happens. Waiting unconditionally for EOF would be unsafe when a descendant retains the slave.

## PAN-013 - Launch failures name the wrong program or error

**Defect hunt, panes-persist.**

* In shepr-pty/backend.rs the child reports only the last execve errno. If an earlier PATH entry contains the agent without execute permission and subsequent entries are absent, the failure becomes ENOENT. In shepr-mux/pane/runtime/spawn.rs the start log also takes the inherited shell program even for a direct agent launch. These can mislead launch diagnosis. I did not check every log consumer.

**Hygiene hunt, panes-persist.**

25. **Drive can blame the configured shell for a missing agent.** app/drive.rs passes an executable through app/creation.rs create_workspace_with_agent with LaunchKind::Fresh. PTY/command.rs PtyCommand::agent changes the exec targets, but program() still returns the shell. mux/pane/runtime/spawn.rs uses that accessor for LaunchStatus.program and logs the inherited shell. pane/launch_status.rs converts ExecFailed to ShellStartFailed. mux/terminal/state/mod.rs then advises checking default_shell. An absent Codex can thus implicate a working shell. Carry a typed executable and launch purpose from planning through status and guidance. Test a valid shell with a missing agent and verify the diagnostic names the agent without arguments.

27. **An earlier actionable exec error can disappear.** PTY/backend.rs run_child continues on EACCES, ENOENT and ENOTDIR and reports the last errno. A nonexecutable candidate followed by missing files reads as missing. The shell resolver above collects candidate problems. Preserve the first meaningful failure and candidate index in the stack-only child protocol, resolving display paths in the parent. Test an inaccessible first entry followed by an absent last one.

**Design hunt, panes-persist.**

*Give launch a single executable and directory policy*

High confidence. Direct agent failures can name the wrong executable and tell the owner to fix a working shell.

- shepr-server/app/creation.rs::create_workspace_with_agent submits Fresh for both shell and direct agent. shepr-mux/pane/launch.rs::LaunchKind::requires_cwd says Fresh can fall back. pane/runtime/spawn.rs::PaneLauncher::shell_command applies that rule. shepr-pty/command.rs::PtyCommand::agent independently forces required cwd for direct exec. The actual strict project behavior is right. LaunchKind alone gives the wrong answer.
- PaneLauncher::launch_inner accepts kind, optional session reference and optional program/args separately. It checks a missing resume reference at runtime. PaneLaunchRequest, launch_agent and launch_agent_resume partially encode those choices again. DetectorState::new and with_resume_identity in pane/detect/state.rs receive separate inputs for the hold and the identity it describes.
- PtyCommand::launch_spec uses agent PATH candidates, while program() still returns the shell. pane/runtime/spawn.rs logs inherited_command.program() and PtySetup::start records cmd.program() for status. shepr-pty/backend.rs reports an exec errno. pane/launch_status.rs::settle turns it into ShellStartFailed with that shell path. terminal/state/mod.rs::guidance points to default_shell. shepr-pty/launch.rs::LaunchStatusReader::accept also turns a typed child SetupFailed into ExecFailed with an embedded error before this mapping. app/drive.rs::drive_read exposes only Failed.

Use a mux launch intent with FreshShell, RestoredShell, Resume(plan) and DirectAgent(program, args). Lower it once to an executable description and a required or fallback directory request, and derive the detector seed and settlement context there. Keep SHELL as environment data. Preserve setup stage, directory failure, executable failure and observation loss separately. Report the requested agent name when PATH search failed. backend.rs currently keeps the last errno, so an earlier EACCES can also disappear under a later ENOENT. Decide search failure precedence there. Test a good shell plus missing agent, setup failure before chdir, and strict agent cwd versus fallback shell cwd.

## PAN-014 - Saved directories are resolved by repeated tree walks

**Defect hunt, panes-persist.**

* PendingCwds::resolve walks the tree from its root for every probe through LayoutSnapshot::pane_mut. This is quadratic per workspace even on a balanced tree. A flat representation would also let the worker address each captured leaf directly. I did not benchmark it.

**Design hunt, panes-persist.**

persist/capture.rs uses SavedPaneRef { workspace: usize, pane } for both deferred probes and the side map of live IDs. SessionBundle exposes the probes and snapshot independently. CapturedLayout::new also accepts arbitrary pairings. PendingCwds::resolve walks a workspace tree by number for each probe and skips unmatched leaves. Capture additionally builds captured_ids to rediscover a bookmark index already maintained by workspace/set.rs::bookmark_index. Restore uses another usize for a compacted workspace position in UnsizedLaunch and RestoredLaunch and remaps the original index in plan_restore. Original and compacted indices are different domains.

Build a private captured tree with each leaf's durable record, live ID and optional probe together. Resolve it in one traversal, project the file schema at the writer boundary and return resolved checkpoint evidence as in finding 1. For clean live captures use PublicPaneId where an external key is needed. For raw damaged files keep positions until duplicate workspace IDs have been resolved. Capture currently fails as a unit, so it can use bookmark_index directly. This also removes repeated linear pane_mut searches. I did not benchmark large layouts.

## PAN-015 - Restore launches every saved pane without a budget

**Hygiene hunt, panes-persist.**

3. **A file size limit is not a restore resource budget.** mux/persist/restore.rs plan_restore collects all plans and launches, then SessionRestorePlan::launch attempts every plain pane before serving. Each can allocate a terminal, fork and start an actor and tasks. A large valid flat list can saturate memory, fds or process limits, including when failing launches leave placeholders. WorkspaceSet::restored in mux/workspace/set.rs also checks each insertion against prior workspaces. Limit counts on both admission and load, and bound concurrent launch work. Keep excess panes explicitly unstarted and preserve the original. Test with small injected limits and a counting launcher. Host-dependent impact.

## PAN-016 - Recovery copies ignore the session size limit

**Hygiene hunt, panes-persist.**

4. **The recovery copy bypasses the size guard.** mux/persist/files.rs read_session_file stops at MAX_SESSION_FILE_BYTES plus one. persist/recovery.rs read_saved_layout treats oversized content as Unknown, and preserve_existing and preserve_existing_in reopen and stream the whole regular file through copy_recovery. An oversized unusable file can be copied both as required backup and as a snapshot. A growing file can keep the writer occupied. Retention bounds file count only and recovery_files collects and sorts all matching entries before pruning. Give recovery an explicit byte policy, refuse replacement when a required complete copy cannot fit, and bound directory enumeration memory. Test oversized and growing readers plus a directory beyond retention. Never treat a truncated backup as complete.

## PAN-017 - Backup failures split into blocking and retrying by accident

**Hygiene hunt, panes-persist.**

5. **Required backup failures change policy at open.** In mux/persist/recovery.rs preserve_existing, any open failure except NotFound becomes SourceUnreadable, including transient fd exhaustion. Later source read, rewind, destination creation and sync errors become Io. persist/writer.rs preserve_unloaded_with and persist/error.rs make the first class block the boot and the second retry. reference/session-save-shutdown.md says failure to make the required backup blocks persistence, which is broader. A file that opens but fails mid-read exercises the difference. Preserve stage, source and destination in a typed error, decide which stages and causes warrant retry in one table, and test open, read, create, publish and sync failures against the documented policy.

## PAN-018 - A backup can protect a different file than the one replaced

**Hygiene hunt, panes-persist.**

6. **Backup and replacement can refer to different files.** mux/persist/writer.rs clears PreserveExisting immediately after the backup succeeds, even if publication then fails. persist/files.rs SessionPath::resolve follows the link again for each operation. A retargeted link or operator replacement between attempts can cause an unpreserved file to be replaced or cleared. Even without a retry, the lease is for the data directory, not a shared external target. The sweep_staging_leftovers comment acknowledges multiple roots can point there. Conditional on external changes or overlapping roots. Bind a backup receipt to the observed target identity and check it at replacement, or restrict publication to one leased location. Test retargeting after a failed publish and two roots sharing a target.

## PAN-019 - Recovery folders behind a symlink may belong to another writer

**Hygiene hunt, panes-persist.**

7. **Recovery directory ownership is assumed.** mux/persist/files.rs sweep_staging_leftovers deliberately skips a symlinked session target's parent, but read_dir follows a symlink at session-snapshots or session-backups. It then unlinks every regular file matching shepr_platform::publish_file::is_staging_name. persist/recovery.rs also creates and prunes there. An aliased directory may belong to a different live writer. Keep recovery writes, cleanup and pruning in dedicated directories owned by this data lease under shepr_paths, verifying the directories themselves or leasing the resolved directories. Test a symlink to another scratch writer with a live staging name. I found no ordinary write into build output or an unrelated tool cache. The aliased-directory case depends on host layout.

## PAN-020 - Recovery history ignores replaced sessions and names

**Hygiene hunt, panes-persist.**

9. **Recovery cadence and identity are narrower than the reference suggests.** mux/persist/recovery.rs layout_fingerprint records workspace count, tree shape, direction, ratio and pane numbers. Replacing one single-pane workspace by another numbered identically, changing only sessions, names or directories, or swapping identical shapes can leave recovery history unchanged indefinitely. snapshot_plan can also skip a clear inside the interval. This may be intended. State precisely what recovery protects in reference/session-save-shutdown.md, include stable workspace or session identity if replacement should count, and pin both equal-shape and clear cases in tests.

## PAN-021 - Snapshot cadence mixes three notions of time

**Hygiene hunt, panes-persist.**

10. **Three notions of snapshot time.** app/session.rs supplies wall_now at submission, mux/persist/recovery.rs SnapshotState::copied remembers that time even after a long save, initialize reads mtime on restart, and preserve_opened_source orders filenames by a synthetic increasing nanosecond key. A backwards clock makes duration_since fail and bypasses the interval, and copied or coarse mtimes change restart eligibility. Retention names still sort. Use a monotonic in-boot cadence and one defined restart timestamp with explicit future-time handling. Test rollback, restart with changed mtime and delayed publication. The filename width and sequence cap already have a compile-time fit assertion.

## PAN-022 - Pruning can drop a newer copy and hide an error

**Hygiene hunt, panes-persist.**

11. **Pruning can silently sacrifice a newer copy.** mux/persist/recovery.rs prune_recovery_copies continues after an old file fails removal. If enough later removals succeed it returns Ok, hiding the error and retaining the broken oldest entry. Repeated failures can also leave more than the limit. Explicitly choose oldest-first preservation versus count, report skipped paths even when the count is met, and test a failed oldest removal with a successful second one using an injected remover.

## PAN-023 - Saved agent data is validated differently by route

**Hygiene hunt, panes-persist.**

12. **Validation depends on the representation used to deserialize.** mux/persist/schema.rs SavedPaneSnapshot reads agent_session through serde_json::Value then from_value. Duplicate nested object keys collapse before the strict typed decoder sees them. Other struct fields deserialize directly. persist/restore.rs gives a usable session precedence over a disagreeing saved agent without reporting the conflict. An unusable session with no agent and no recognizable source falls through to an automatic shell launch, while a recognized source waits for New shell. The latter distinction matters for the choice guarantee in docs/config.md. Define one decoded pane variant for plain, waiting, resumable and damaged data, with an explicit conflict rule. Test raw JSON with duplicate fields, mismatched agent and source, and an unknown source without agent. Preserve the existing partial-restore backup behavior.

## PAN-024 - The layout tree is walked by several separate traversals

**Hygiene hunt, panes-persist.**

13. **One tree has several independently maintained traversals.** mux/workspace/shape.rs Shape and mux/persist/schema.rs LayoutSnapshot duplicate the recursive structure. from_shape, to_shape, panes, pane_mut and persist/recovery.rs append_layout_fingerprint each encode child order. DirectionSnapshot adds parallel conversions. A durable format can justify a boundary, but traversal need not be copied. Share a generic traversal or a serde adapter and check leaf order, identity, ratio and direction against literal fixtures. session-v2.json is a refusal fixture, not evidence of a live migration path.

## PAN-025 - Duplicate workspaces are handled twice

**Hygiene hunt, panes-persist.**

14. **Two duplicate-workspace policies.** mux/persist/restore.rs reserves all ids, reassigns duplicates, remaps bookmarks and records damage before launch. mux/workspace/set.rs WorkspaceSet::restored reserves again and drops a duplicate id or shared pane on insertion, logging only. mux/persist/open.rs builds the runtime registry independently from the plan's launches and computes its summary before that final set construction. A rejection there would leave runtime, bookmark, notice and set out of agreement. No ordinary saved input found that defeats the first check. Construct a validated set before launching, derive launches from accepted records and make a second loss impossible by signature. Test forced insertion refusal with no orphan runtime.

## PAN-026 - The saved directory lookup has a dead fallback

**Hygiene hunt, panes-persist.**

15. **Dead fallback parameter.** mux/persist/capture.rs capture_workspace passes Some(terminal) to mux/workspace.rs terminal_cwd, which always falls back to terminal.cwd(), an AbsolutePath. The following unwrap_or_else on fallback_cwd cannot run. The argument threads through capture_job, capture, the deferred capture helpers and app/session.rs capture_session_save. Remove it there, retain optional lookup for callers genuinely without a terminal, and give save lookup a nonoptional return type. Test missing runtime and missing directory with a saved lexical path.

## PAN-027 - The save debounce can erase or postpone a retry

**Hygiene hunt, panes-persist.**

16. **Debounce can erase a retry.** app/session/autosave.rs record_failure chooses an earlier existing future deadline, but schedule overwrites it. app/session.rs note_mutation calls schedule on every consumed change. A mutation can shift a 250 ms retry to five seconds, pull a long backoff forward, or keep pushing a save out under sustained changes. record_failure returns the nominal delay even when the stored deadline is earlier. finish_session_save logs that delay for checkpoints too, although the checkpoint machines govern their own retries. Separate dirty-since, debounce and failure deadlines, specify maximum unsaved age, and log the actual selected deadline. Test both orderings and continuous mutations with SavePolicyConfig.

## PAN-028 - Two checkpoint machines repeat retry arithmetic

**Hygiene hunt, panes-persist.**

17. **Shared retry constants, separate attempt arithmetic.** app/session/host_checkpoint.rs and exit_checkpoint.rs failed_with_config both compute delay before saturating the failure counter, compare against the limit and arm now plus delay. Only the exit case distinguishes older generations. app/session.rs deadline and next_save combine both at the earliest due time, so an attempt may run ahead of one machine's nominal delay. Keep generation eligibility separate and share a retry state transition. Test mixed generations, a host request during exit backoff, and exhaustion. The existing injected-policy tests and core Backoff are useful foundations.

## PAN-029 - The final save result is rebuilt from flags

**Hygiene hunt, panes-persist.**

18. **The final result is reconstructed outside its owner.** app/session.rs submit_final_session_save uses None both for disabled policy and inability to recapture protected pane identities. The latter warns and keeps the checkpoint. save_session_before_teardown_async returns Ok, and server/server/headless.rs derives the final outcome from three policy queries, reporting Ok even though no fresh write occurred. This is distinct from documented stopped, blocked and frozen skips. Return a typed final disposition including retained checkpoint and derive both the log and stop answer from it. Extend a_final_save_with_missing_checkpoint_identities_keeps_the_durable_layout to check the outcome. The identity failure is an invariant backstop, not a normal user path.

**Design hunt, panes-persist.**

*Carry final save evidence through shutdown*

High confidence. The machine answer has less information than the writer and the logs.

shepr-mux/persist/writer.rs and persist/error.rs distinguish unpublished I/O, PublishedNotDurable, backup blockage, refusal and abandonment. shepr-server/app/session.rs::finish_session_save acts on those outcomes for background work. submit_final_session_save returns the same None for frozen, unavailable and deliberately retaining a checkpoint. save_session_before_teardown_async returns Ok for those skips and wraps failures in io::Error. server/headless.rs converts the result to Option<String> for shepr-api/stop.rs::complete_final_save, then reconstructs a log outcome from stopped, blocked and frozen flags. server/headless/lifecycle.rs::freeze_for_host_shutdown logs Unsaved and freezes just as for Saved. The checkpoint result has been consumed, so a frozen stop cannot distinguish those cases. A stopped writer and a successful write can both yield final_save_error null. The existing test a_final_save_without_available_persistence_keeps_its_status_as_the_outcome makes the skip intentional.

Use one FinalSaveOutcome carrying written, cleared, kept checkpoint, frozen with HostCheckpointOutcome, unavailable with status, or failed with SaveError. Bind the host outcome to the warning generation when freezing. Derive logging, run-loop failure policy and stop response from it. Keep the cross-build ServerStopCompleted shape and bare-ok handling in shepr-api/schema/response.rs and server/api_service.rs. Use the existing error field for actual failure guidance and a typed result for same-build consumers where needed. Do not infer durability from absence of an error. Cover frozen saved and unsaved, blocked, retired, published without directory sync, and retained checkpoint separately.

## PAN-030 - Save failures are logged by several owners

**Hygiene hunt, panes-persist.**

19. **Write diagnostics have multiple owners.** mux/persist/writer.rs logs persist.save or persist.clear, app/session.rs logs policy results, and server/server/headless.rs logs persist.save with kind final. An attempted final failure can generate two errors, only one with the path. A failed directory sync after clear gets a clear-specific message there but returns PublishedNotDurable whose Display says the session was published. SaveError::Io often carries only an OS error. Keep one typed operation, stage, path and durability result through to the caller, emit one correlated completion per attempt and separate policy transitions. Verify log fields and stop text for clear, replace and sync failures. The reference's one kind=final record is accurate when filtered by kind.

## PAN-031 - The save worker can fall back to the event loop

**Hygiene hunt, panes-persist.**

20. **The worker contract depends on the app.** mux/persist/actor.rs SessionPersister::submit accepts unbounded mpsc jobs containing full snapshots. app/session.rs currently prevents a backlog via in_flight. Worker::Inline runs all probing and filesystem work on the submitter when thread creation fails, as documented. A state_sender handoff failure also selects Inline without logging. Encode one outstanding job in the persister API and expose degraded operation explicitly. Test duplicate submission and both startup failure paths. No current production queue flood identified.

**Design hunt, panes-persist.**

*A worker failure should not move filesystem work onto the event loop*

High confidence in the fallback, unknown incidence. shepr-mux/persist/actor.rs::SessionPersister::spawn uses Worker::Inline if a thread cannot be started or cannot accept its state. submit_work then runs cwd checks, backup, serialization, sync and publication on the calling thread. shepr-server/app/session.rs::spawn_session_save calls submit on the server loop. A stalled mount can now stall every pane. The teardown fallback in pane/teardown.rs::shutdown_pane_processes_with_steps already avoids scanning and sleeping on that loop when its thread cannot start.

Prefer starting the writer before launching restored children, with a typed boot failure if it cannot run, or retain the lease in an unavailable worker and project stopped persistence if continued operation is preferred. The latter loses inline saving, so this is a policy choice. Keep lease ownership through explicit retirement in either design. Simulate thread creation failure and verify that no job executes on the loop and no second writer can start.

## PAN-032 - Wait and retirement errors are flattened

**Hygiene hunt, panes-persist.**

21. **Wait and retirement errors lose information.** app/session.rs wait_off_the_runtime collapses every blocking task JoinError into Abandoned, while the final wait preserves it. mux/persist/actor.rs retire logs a worker join panic and returns unit, so retire_session_writer_async cannot report it. Synchronous and asynchronous retirement separately order Master drop, outstanding work, deadline clear and writer retirement. Share the result conversion and retirement sequence, with a logging Drop backstop. Inject a cancelled waiter and worker termination outside a job. Keep the lease-before-socket ordering already tested by headless/lifecycle.rs.

## PAN-033 - Shutdown warning state is read in two pieces

**Hygiene hunt, panes-persist.**

23. **Warning state is read in pieces.** Shared in headless/lifecycle/host_shutdown.rs owns separate requested and generation atomics. headless/lifecycle.rs sync_host_shutdown_freeze first reads warning_generation then independently checks host_shutdown_requested. A warning between reads can start a checkpoint with None, then void it at the next sync. Generation checks protect release, but scheduling relies on another wake. Store one versioned watch value and consume one sample per transition. Test an announce between reads and a rapid cancel and reannounce. Also, watch_shutdown sets connected_at before proxy setup and subscription, so slow failed setup can reset the failure streak despite the reference describing a stable watch. Start the stability measurement after subscription and test slow failed setup.

**Hygiene hunt, server-core.**

* The monitor publishes generation and requested in separate atomics.
  lifecycle.rs sync_host_shutdown_freeze reads warning_generation and
  separately calls host_shutdown_requested. A warning between reads
  can start a checkpoint with generation None. Subsequent wakes can
  repair that mismatch by cancelling and resubmitting. This is not
  evidence of releasing a newer inhibitor. Publish one versioned
  Option<WarningGeneration> through watch or a single protected snapshot
  and use that same observation for the transition. Test an interleaved
  cancel, new warning and old acknowledgement.

## PAN-034 - Shutdown flush diagnostics lose the client

**Hygiene hunt, panes-persist.**

24. **Shutdown flush diagnostics lose the client.** headless/lifecycle.rs queue_shutdown_flushes collects barriers from clients.values(), losing ids. await_shutdown_flushes has only a generic debug line for an abandoned barrier and a shared timeout warning without remaining count or client. The stop answer timeout debug text is also duplicated in release_socket_after_save_observed and server/server/headless.rs. Carry ids with barriers and use one stop-answer drain helper for normal, early and bootstrap exits. Test a closed writer next to a stalled one. Keep the existing shared deadline.

## PAN-035 - PATH means different things within one launch

**Hygiene hunt, panes-persist.**

26. **PATH has distinct meanings even within one launch.** PTY/command.rs launch_spec splits the inherited PATH, skips relative and empty directories and joins each absolute directory to the agent name. For the absolute Claude launcher supplied by app/drive.rs, join produces the same absolute path for every entry and no candidate at all without an absolute PATH entry. server/claude.rs exec separately searches absolute entries plus HOME/.local/bin. shepr-config/src/shell.rs resolves relative and empty entries against the supplied cwd. These differences can make a configured shell valid while a direct launch fails before exec. Resolve absolute executables exactly once independently of PATH, model bare-name search policies explicitly and test absent, empty, relative-only and mixed PATH. Keep any filesystem checks off the pane-launching event loop.

## PAN-036 - Whether a launch needs its directory is decided three times

**Hygiene hunt, panes-persist.**

28. **Cwd strictness has three writers.** mux/pane/launch.rs pane_shell_command_builder and pane/runtime/spawn.rs PaneLauncher::shell_command both apply LaunchKind::requires_cwd. The builder's only production use constructs Fresh, so its strict arm is exercised by fixtures rather than the actual restored launch path. PTY/command.rs agent independently calls require_cwd even for Fresh. Keep that strict agent behavior. Use one typed launch specification determining executable, resume identity and cwd requirement, and have fixtures drive it. Test fresh shell fallback, restored, resume and drive refusal in one matrix.

## PAN-037 - The home fallback depends on a hidden account lookup

**Hygiene hunt, panes-persist.**

29. **Home fallback is a hidden startup dependency.** PTY/launch.rs LaunchService::bind resolves passwd_home via getpwuid_r even when HOME is valid. PTY/command.rs caches neither an error nor its cause for missing NSS records, lookup failures or the 64 KiB ceiling. cwd_candidates also turns the registered HOME validation error into absence and orders requested, HOME, passwd home, root. docs/config.md describes home then root. A slow NSS provider can hold startup and a different passwd home can be chosen without an explanation. The launcher samples inherited environment per instance while the service caches passwd home process-wide. Pass a validated fallback list into the launcher, retain a diagnostic for lookup failure, and test distinct homes and lookup failure. I did not establish that invalid HOME passes all earlier startup checks.

## PAN-038 - Interpreted environment values bypass the reader

**Hygiene hunt, panes-persist.**

30. **The environment seal covers copying less than its comment claims.** clippy.toml permits the raw vars_os escape for a verbatim copy. PTY/command.rs subsequently interprets PATH from that map at launch without the core reader and re-resolves HOME there. mux/pane/launch.rs scrubbed_pane_names excludes PaneEnvPolicy::AgentSession from the general scrub and relies on shepr_agent::AGENTS session_markers to supply the same set. These registries have different responsibilities. Check exact set equality in a build test or scrub directly by policy, and separate interpreted inputs from the inherited map. No particular leaked marker established.

## PAN-039 - Claude is launched by editing rendered shell text

**Hygiene hunt, panes-persist.**

31. **Claude dispatch depends on rendered text.** shepr-agent/src/resume.rs builds argv from descriptors and quotes to_shell_command. app/agent_resume.rs then strips the literal prefix "claude " to substitute the owning launcher. A spelling or quoting change, or a missing launcher, silently leaves the original command. app/drive.rs refuses a missing launcher. app/pane_launch.rs fail_agent_resume reconstructs the original command, which can differ from the attempted one. Select the executable and prefix arguments before quoting, with one explicit missing-launcher policy. Test launcher paths with spaces, changed command spelling and missing launcher. Keep the raw manual recovery command available for the operator.

**Hygiene hunt, server-core.**

* app/mod.rs App::open turns launch_executable IO errors and non-UTF-8
  paths into the same None. app/drive.rs refuses Claude later with
  "cannot locate Claude launcher". app/agent_resume.rs silently keeps
  the shell's bare claude command instead. Even on success it recognizes
  the command by stripping a literal "claude " from an already rendered
  plan. This changes the executable and login selection on a host with
  an unrepresentable install path. Resolve a typed launcher result once,
  compose program and arguments before quoting and make both paths
  explain an unavailable launcher. Test non-UTF-8, a failed stat and a
  replacement install. The child-side exec in shepr-server/claude.rs
  separately ignores invalid PATH/HOME reads, searches absolute PATH
  entries plus .local/bin, and discards child.exec()'s OS error. Keep
  child-side lookup off the event loop but preserve a safe stage and
  errno. No credentials are needed to test this.

**Design hunt, panes-persist.**

Keep argv structured to the last moment. shepr-agent/resume.rs::AgentResumePlan owns argv and renders POSIX words. shepr-server/app/agent_resume.rs renders, recognizes a literal "claude " prefix and splices a launcher into shell text. app/pane_launch.rs::fail_agent_resume renders the original plan again for logs. Give the server an argv prefix substitution before one quoting pass. Distinguish the actual dispatch from the portable manual recovery command. I found no quoting failure with today's descriptor.

**Design hunt, server-core.**

- shepr-agent/resume.rs::AgentResumePlan already owns argv. The server
  calls to_shell_command, strips a literal "claude " prefix and splices
  in its launcher. app/drive.rs inserts the launch argument before
  serialization and refuses a missing launcher. app/mod.rs converts a
  failed lookup or non-UTF-8 path to None. Resume then silently uses the
  plain command. app/pane_launch.rs::fail_agent_resume reconstructs the
  original command for diagnostics, which can differ from the attempted
  one. Plain claude currently survives shepr-core/shell_quote.rs unquoted.
  Expose argv from the plan, choose the executable and arguments in one
  server launch policy and quote once at the shell boundary. Make any
  intended difference in fallback between starting and resuming explicit.
  I did not exercise the helper or inspect login data.

## PAN-040 - A started shell is treated as ready for typing

**Hygiene hunt, panes-persist.**

32. **Shell exec is treated as readiness for typed input.** app/pane_launch.rs sends the held command on Launched, which mux/pane/launch_status.rs derives from a chdir report, status EOF and child liveness. PTY/actor.rs try_write_user_input confirms admission only. An interactive startup script can read or discard that input before the shell prompt. finish_agent_resume_launch clears the pending state immediately. pane/detect/publish.rs already recognizes that later process presence cannot prove conversation acceptance. This is a conditional host assumption, not a claim of duplicate submission. Document the startup-script requirement or introduce an explicit ready signal and a separate unconfirmed state. Test a fixture that consumes startup input. Never retry an uncertain send automatically.

## PAN-041 - The OSC debug switch logs content

**Hygiene hunt, panes-persist.**

34. **Opt-in OSC logging is content logging.** mux/pane/osc_debug.rs records OSC 0, 2 and 9 payloads at INFO with SHEPR_DEBUG_OSC_EVIDENCE. Removing control characters and limiting characters does not remove titles, notification text, paths or prompt fragments. A child can also produce many small records. The flag is registered and sampled at startup, but enabled() silently reads false before initialization. Document the content exposure, pass a startup setting to the terminal, default to metadata and rate-limit deliberate content capture. Test repeated private markers and omitted initialization. The debug body ceiling and the larger shepr-vt scanner ceiling serve different purposes.

## PAN-042 - A child can outlive its launch status route

**Hygiene hunt, panes-persist.**

35. **A child can outlive its status route.** PTY/launch.rs Router::accept_loop_with expires a pending hello before polling it and Routes::prune drops parked channels without notifying a later registration. PTY/backend.rs run_child checks hello send but ignores the result of sending chdir_ok_record and proceeds to exec. If the parent is delayed after fork beyond the parked TTL, or the router stalls after accept and a hello is already queued, the channel can disappear before routing. mux/pane/launch_status.rs settle waits for delivery or child completion with a timeout only after completion. A live shell may therefore never settle, preventing detection or resume. Conditional interleaving. Reserve a ticket before fork, record explicit routing failure for that ticket and distinguish the bounded handshake from an intentionally unbounded chdir. Test late registration and a queued hello at expiry with injected time.

## PAN-043 - Early child setup errors look like an ordinary exit

**Hygiene hunt, panes-persist.**

36. **Setup errors lose their stage before the channel exists.** PTY/backend.rs run_child uses EXIT_SETUP_FAILED for signal reset, descriptor setup, setsid, controlling terminal, socket and connect failures. Only later signal-mask errors carry ChildSetupStage. pane/logging.rs correctly notes that a real shell can also return 125. pane/launch_status.rs status_unavailable erases the cause on confirmed exit, coordinate has no Unconfirmed diagnostic, and app/pane_launch.rs ignores that outcome for ordinary launches. Some failures thus look like an immediate normal exit. Keep an explicit unconfirmed reason and pane id through the coordinator, and report early stages where safe without introducing an inheritable status writer. Test early setup failure separately from a shell returning 125. The EOF versus death race is already acknowledged in settle.

## PAN-044 - The launch status record layout is implicit

**Hygiene hunt, panes-persist.**

37. **The status record has implicit layout owners.** PTY/limits.rs sets LAUNCH_STATUS_RECORD_BYTES to 16. PTY/launch.rs encode_record and decode_record independently use 4 and 8 offsets and leave the reserved word unchecked. Changing only the size can make copy_from_slice panic in a fork child. The stack-only encoder and parent decoder must agree. Derive length and field ranges from one layout, assert them at compile time and test literal records including the reserved-word policy. EXIT_SETUP_FAILED and EXIT_LAUNCH_FAILED are already named once. PTY/backend.rs also embeds linux_dirent64 offsets 16 and 19 in the close_range fallback. Check those ABI assumptions against an explicit repr(C) header or layout test.

## PAN-045 - Low-level process code sits outside the platform crate

**Hygiene hunt, panes-persist.**

38. **The platform boundary is inconsistent.** PTY/backend.rs, command.rs, fd.rs and launch.rs own libc, NSS, raw proc descriptor enumeration, signal handling, polling and local socket operations alongside shepr-platform. The fork child needs a cohesive async-signal-safe implementation. Move that low-level implementation together behind a platform capability or explicitly narrow the stated ownership rule. A dependency and text check can enforce the chosen boundary. Hosts need usable /dev/ptmx, devpts peer ioctl, abstract Unix seqpacket autobind and pidfd_open. The descriptor cleanup fallback needs /proc/self/fd if close_range fails. PTY creation or handle acquisition can refuse a pane, listener failure can refuse startup, and early child setup may only yield 125. mux/pane/child_watcher.rs polling fallback covers readiness and wait failures after handle acquisition, not a missing pidfd_open. Document and test each refusal via injected syscall results. I did not check the fleet kernel configuration.

## PAN-046 - Teardown signals follow two schedules

**Hygiene hunt, panes-persist.**

40. **Teardown has a second signal schedule.** mux/limits.rs PANE_TEARDOWN_STEPS derives budgets, yet mux/pane/teardown.rs sends Hangup immediately, then sends the first configured step to the leader again if alive. Three function signatures hardcode array length 3. Thread-start failure separately sends Kill and drops the tracker ticket, so wait_unfinished can be empty after escalation was skipped. Model immediate leader action, member escalation and emergency action in one policy, use a slice or const generic and track partial outcomes separately from outstanding work. Test recorded signal order, a two-step policy and a refused worker. Existing debug and warning logs do acknowledge some failures.

## PAN-047 - Shutdown multiplies threads and scans under pressure

**Hygiene hunt, panes-persist.**

41. **Resource pressure multiplies during shutdown.** PTY/actor.rs starts one thread per live PTY. mux/pane/teardown.rs starts another per closing pane, each doing its own proc scans and opening member handles. PTY/backend.rs detach_reaper starts a thread per abandoned child. Failure to start the latter can leave zombies until exit. server/server/headless.rs logs the entire unfinished list and teardown logs all survivor pids. Bound teardown concurrency with a shared scheduled scan and reaping owner while keeping the immediate signal and per-session grace clocks. Log counts and bounded samples. Stress with injected thread and descriptor limits. No measured host exhaustion.

## PAN-048 - The child watcher duplicates its process handle again

**Hygiene hunt, panes-persist.**

42. **The watcher duplicates an already duplicated pidfd.** mux/pane/child_watcher.rs spawn takes a duplicate for AsyncFd. After readiness PTY/backend.rs PaneChild::wait_pidfd clones the original again for shepr_platform::reap_pidfd. Under fd pressure this second allocation falls back to polling even with a registered readable descriptor. The initial duplication error includes pane and pid, later registration, readiness and wait errors omit both. Reap through the registered borrowed fd tied to the owned child and centralize fallback diagnostics. Test no additional allocation after readiness. The shared process identity itself is sound in the paths reviewed.

## PAN-049 - Synchronised-output timers can pile up

**Hygiene hunt, panes-persist.**

43. **A timer permit bounds running work, not waiting tasks.** mux/pane/runtime/read_effects.rs SyncTimeoutRender::next_wake clears latest before arm_sync_timeout awaits a semaphore permit. With all eight flush slots stalled in deferred effects, subsequent synchronized updates can each arm another task for the same pane. Waiters retain a weak reference and cannot check it again until admitted. The PTY read path can keep expiring earlier updates itself. Keep one scheduled or waiting owner per pane through admission and recheck the latest deadline on handoff. Test many update cycles while all permits are held, including pane removal. Conditional on sustained pool saturation.

## PAN-050 - A slow directory check can stop pane IO

**Hygiene hunt, panes-persist.**

44. **Filesystem checks can stop PTY IO.** mux/pane/runtime/read_effects.rs apply_deferred runs after the response-order lock, which protects other users of that lock, but still on the actor or a blocking flush worker. pane/runtime/cwd.rs publish_reported_cwd calls UsableCwd::new in mux/cwd.rs, which stats the reported directory. A stalled mount stops that actor from reading or writing and can hold later tickets. A full app channel also discards a valid report before updating the local cache. Use a bounded per-pane pending observation with sequence-aware coalescing and an explicit loss policy. Test a blocked stat, later timer effects and full notification queue. The source comment already identifies the ordering constraint.

## PAN-051 - Detection windows measure sampled time

**Hygiene hunt, panes-persist.**

45. **Detection windows measure sampled time, not delivery time.** mux/pane/detection_task.rs sleeps after the last tick and its awaited publications, waits on a process-global semaphore, then samples Instant before blocking process probes and screen reads. A slow probe stamps fresh observations with the old time. pane/detect/probe.rs asserts replacement windows against nominal cadences, and mux/limits.rs asserts parked lifetime against recheck cadence. Neither covers queue or probe delay. The 64 tick and eight flush limits also rely on available Tokio blocking capacity. Test delayed probes and a full event channel with injected clock and permit owners. Carry start and observation times separately, expire stale observations and document that nominal holds are not hard deadlines. No measured missed detection.

## PAN-052 - Pane search can chase a moving end

**Hygiene hunt, panes-persist.**

46. **Search can chase a moving end.** mux/pane/terminal/backend.rs search_text_window recomputes end on every SCAN_CHUNK_ROWS pass. A continuous producer can move it ahead between holds. app/api/panes/copy.rs handle_pane_copy_search runs this synchronously, caps query and returned matches and checks history origin only after completion. The builder in pane/terminal/text.rs can retain a long soft-wrapped line across chunks, and scan_line can process that entire line under the core lock. Pin an initial end and bound total work and line storage, returning an incomplete result after invalidation or exhaustion. Test a producer advancing history between every chunk and a single wrapped line spanning many chunks. This is a possible starvation path, not a measured hang.

## PAN-053 - Selection reads hold the lock and lose errors

**Hygiene hunt, panes-persist.**

47. **Selection has different lock and error behavior.** mux/pane/terminal/backend.rs extract_selection holds the terminal lock for the whole range. pane/terminal/helpers.rs terminal_extract_selection converts read_text_screen errors to None, indistinguishable from an evicted endpoint or poisoned lock in app/api/panes/copy.rs pane_selection_text. detection_text similarly falls back to an empty string on failed reads. Use bounded reads with explicit unavailable, changed and oversized outcomes, and preserve failure causes through the endpoint. Test long selections, eviction and broken-core behavior. I did not audit the emulator's own read limits.

## PAN-054 - Reported and saved directories accept different names

**Hygiene hunt, panes-persist.**

50. **OSC paths and saved paths accept different names.** mux/pane/osc7.rs parse_reported_cwd trims whitespace and quotes and requires UTF-8 even after percent decoding. mux/persist/schema.rs path_bytes supports arbitrary Linux path bytes. A literal path with a trailing space can resolve to an existing different directory, and an encoded non-UTF-8 directory is discarded. pane/runtime/cwd.rs ReportedCwd::resolve can prefer the reported path when the shell observation is unchanged. Decode URI bytes to OsString, separate protocol delimiter rules from path text and test two directories differing only in trailing whitespace plus a non-UTF-8 name. Local hostname matching also depends on the startup HostNames snapshot, so aliases other than localhost, the full name and its short form are ignored.

## PAN-055 - A runtime's pane id is supplied twice

**Hygiene hunt, panes-persist.**

51. **Runtime identity is supplied twice.** mux/pane/runtime_registry.rs insert takes both a PaneId and a PaneRuntime already carrying its pane id. From<HashMap> accepts arbitrary pairings. mux/events.rs EventSender stamps the runtime's own identity and generation, so a mismatched insertion can make real events fail admission. Derive the map key from the runtime, distinguish new from replacement and construct restore registries through the same path. No actual mismatched call found. Keep runtime generations independent of public pane numbers.

**Design hunt, panes-persist.**

Related identity hole, high confidence in the API only. pane/runtime_registry.rs::insert accepts an independent PaneId beside a PaneRuntime that already owns its ID. From<HashMap<...>> bypasses even that seam. app/events.rs::install_runtime and persist/restore.rs::SessionRestorePlan::launch both supply the key. Derive it from the runtime in a registry insertion method, including boot restore. A wrong pairing would route input and fail generation admission of the child's own events. I saw no actual mismatched call.

## PAN-056 - Identity counters have mixed lifetimes

**Hygiene hunt, panes-persist.**

52. **Global and local identity lifetimes differ.** shepr-core/src/layout.rs PaneId::alloc, mux/events.rs RuntimeGeneration::alloc and PTY/launch.rs next_ticket use ambient counters, while mux/workspace/set.rs explicitly owns a checked allocator per session. Tickets belong to the process-wide listener and runtime generations must survive removal. Keep those lifetime constraints, scope private pane allocation to a server or use explicit allocator capabilities where deterministic replay matters. Test concurrent independent sessions and late delivery after replacement. I found no realistic counter exhaustion case.

## PAN-057 - Some pane time limits cannot be injected

**Hygiene hunt, panes-persist.**

53. **A few budgets remain hard to exercise.** mux/pane/launch_status.rs coordinate accepts settle_after_end but settle reads LAUNCH_STATUS_AFTER_EXIT directly. pane/child_watcher.rs polling sleeps the production interval. pane/exit_arbiter.rs decide_after uses real Instant and a Condvar even under a paused Tokio clock. PTY/launch.rs RouterTiming and app/session.rs SavePolicyConfig show workable injection points. Supply one timing policy at each worker boundary, use a controllable waiter for the condvar and retain real-time integration smoke coverage. Test harness deadlines are also scattered across PTY/backend.rs, actor.rs and headless/lifecycle/host_shutdown.rs, while app/session.rs uses SESSION_WRITE_TEST_BOUND. Share harness patience by operation, separately from production deadlines.

## PAN-058 - Save scheduling and receipts are edited from several places

**Design hunt, panes-persist.**

*Put save scheduling and receipts together*

High confidence in the structural issue. I did not find a stale warning releasing the wrong inhibitor.

- server/headless/lifecycle/host_shutdown.rs and lifecycle.rs identify warnings by WarningGeneration. app/session.rs reduces the host part of NextSave and CheckpointTicket to bool. cancel_host_checkpoint edits a ticket in flight in addition to cancelling HostShutdownCheckpoint in session/host_checkpoint.rs. A cancelled host-only ticket becomes host=false, exit=None. finish_session_save calls that a pane_exit_checkpoint for diagnostics. Combined tickets are logged only as host even with an exit generation.
- Whether a counted checkpoint failure has used the last retry, how to compute the delay and when to increment are answered in both session/host_checkpoint.rs and session/exit_checkpoint.rs::failed_with_config. They agree for current attempts. Older exit generations deliberately rearm without counting. Keep that eligibility rule local. Give counted attempts one retry budget with an explicit uncounted rearm.
- SessionSaver::deadline already owns wake and admission timing. But App methods start_background_session_save, finish_session_save, finish_checkpointed_pane_exit_after_event and capture_final_session_save_job directly edit or inspect its machines. SessionSaver::note_mutation voids an in-flight layout, finish_session_save filters again for unconsumed mutations, and the final path checks again. Those freshness checks are necessary. A consumed bool plus manual erasure makes them difficult to verify.

Move transitions into a plain save coordinator that issues a capture request tagged with purpose, host generation, exit generation and durable-state revision. Keep an immutable ticket for each receipt. Apply a host receipt only to its matching outstanding warning. Use a revision comparison for layout reuse, explicitly distinguishing checkpointed removal from an ordinary edit. App should orchestrate capture, worker submission and projection updates. Keep the file worker and Linux inhibitor outside the coordinator. Put transition tests beside the coordinator, with app/session.rs retaining integration tests for actual layout capture, replay and retirement. Preserve one in-flight job and the ability of one write to satisfy both checkpoint requests.

## PAN-059 - Process exits and detection sequences lose their types

**Design hunt, panes-persist.**

Two nearby type losses merit fixing with this work.

- pane/detect/probe.rs carries AgentExitPhase::ReportOwed { agent }. detect/state.rs::current_agent and process_exited split it into Option<Agent> and bool. pane/agent_detection.rs::detection_update_for_publish_with_osc synthesizes visible Idle on exit. detect/publish.rs::StateChangedUpdate, mux/events.rs::RuntimeEvent, server/app/events.rs::StateEvent and app/state/actions/events.rs pass the fields on to shepr-detect/ownership/source/detection.rs. A synthetic process exit can be constructed without an agent or paired with any screen verdict. Carry one observation enum with Exit(agent) and Screen/Withdrawal cases through arbitration. Preserve exit-before-clear ordering and its timestamp. Keep agent disappearance separate from the pane child's death.
- pane/terminal/counters.rs defines DetectionSeq, but detection_task.rs::tick immediately uses map_or(0, DetectionSeq::get). detect/state.rs::TickContext, detect/publish.rs's cache and agent_detection.rs::DetectionScreenReadInput use u64. Carry DetectionSeq and explicit absence to the cache. Missing metadata should not establish equality with a real initial sequence. I did not observe a stale published result from a poisoned core.

## PAN-060 - Detector holds are evaluated separately for diagnostics

**Design hunt, panes-persist.**

*Keep one policy for detector holds and their explanation*

High confidence in repeated decisions, no demonstrated ordinary timing disagreement. pane/detect/state.rs::DetectorGateSnapshot::active_gate independently tests startup deadline, absent agent plus resume deadline, and pending idle age against AGENT_PENDING_IDLE_CAP. Actual transitions are in detect/publish.rs::may_scan_screen and publish_screen, agent_detection.rs::withhold_agent_absence and PendingIdleConfirmation::should_hold_working_to_idle, and detect/probe.rs::observe_process_probe clears holds on identification. publish_screen even retires absence before the optional verdict so it can log expiry when nothing publishes. The diagnostics snapshot recomputes rules over copied fields. The tests in detect/state.rs and detect/publish.rs exercise examples of agreement.

Represent each timed hold with its own active_at(now) and transition methods. Publish a small read-only snapshot of those same values for diagnostics that must age between ticks. Have absence expiry return a one-time reason for logging even with no verdict. Keep observation count, hook authority and the process-exit bypass in the actual transition. A fresh diagnostic read between ticks is legitimate.

## PAN-061 - PTY queue accounting is spread over several functions

**Design hunt, panes-persist.**

**Queue accounting, high confidence in structure.** shepr-pty/actor.rs has two raw u64 axes, entry ID for partial-write continuation and order shared by replies from one resize. insert_resize_replies makes the distinction real. The runner holds current_write_id and current_write_offset separately, write_next releases bytes by index, retire_entry checks ID, and remove_entry reconstructs remaining credit from the previous offset. release_entry_bytes, remove_entry, replace_resize and close_inbox separately decide which byte and item counters to debit for completion, supersession and shutdown. They appear consistent. Split the inbox from the poll runner. Use EntryId, Order and an in-progress write carrying its cursor. Give a queued item its budget class and remaining reservation, released through one progress/finish path including discarded resize replies. Keep the separate response budget and oversized-paste exception. Exercise partial writes interleaved with resize replacement.

## PAN-062 - Two paths choose the effects of a terminal read

**Design hunt, panes-persist.**

**Read effects, medium priority.** shepr-mux/pane/terminal/backend.rs::process_pty_bytes_locked and tick separately decide how to observe a flush, capture screen flips, append focus-on-enable replies, surface dropped OSC 52 sizes and hand out ProcessBytesEffects. They share collect_core_effects and commit_mutation already. Keep a single locked output transition with optional incoming bytes, followed by a common unlocked finalizer. Preserve the difference between a pure timeout and a flush followed by new input. pane/runtime/read_effects.rs::read and flush_expired_synchronized_output must still reserve reply and deferred order while serialized with the PTY actor. The repeated entry points are necessary. The effect selection belongs in one place. Test identical buffered focus, title, cwd and clipboard effects with timer expiry and next-read expiry.

## PAN-063 - Directory evidence is repeatedly stripped of its type

**Design hunt, panes-persist.**

*Keep path evidence and snapshot identities typed*

High confidence. shepr-mux/cwd.rs already distinguishes UsableCwd from AbsolutePath. pane/process_probe.rs::readlink_process_cwd checks absoluteness and returns PathBuf. pane/runtime/cwd.rs strips UsableCwd into PathBuf in publish_reported_cwd and PaneCwdProbe::read. ReportedCwd, PersistedCwd and their shell samples carry bare paths. workspace.rs::terminal_cwd and persist/capture.rs::PendingCwds::resolve reconstruct AbsolutePath and silently fall back or skip on failure. Return AbsolutePath at the readlink boundary, keep directory checks on the worker, and retain absolute values after validation. Separate the sampled shell path from the logical report with named fields through arbitration. No extra stat belongs on the event loop.

## PAN-064 - The private shutdown bus test may write outside its tree

**Hygiene hunt, server-core.**

* The ignored private-bus delay_lock_is_held_until_checkpoint_and_retaken_after_cancellation
  test invokes dbus-daemon --session --nofork --print-address=1 via
  command_in_scratch. That helper sets cwd only. The bus config chooses
  its listening address, which can be an external filesystem socket
  or an abstract address, and read_line on startup has no deadline.
  Supply an explicit Unix address under the test's ScratchDir::socket_root,
  isolate environment, bound startup and finish the child before return.
  Assert the reported address and test early exit and no address.
  This is a possible out-of-tree write, not an observed one. The test
  already documents the binary prerequisite. app/git_refresh.rs
  server_refreshes_branch_and_ahead_behind_without_client_settings
  likewise needs host Git supporting init --initial-branch and local
  branch tracking. It already uses IsolatedEnv and ScratchDir. Make
  the required Git capability explicit in fixture preflight and name
  missing support in failures. I found no confirmed production scratch
  write into another tool's cache in the surveyed code.

# How each report spells its paths

**Defect hunt, panes-persist.**

Static review only. I followed the launch, input, observation, exit and save paths across crate boundaries and checked the local serde_json source pinned by Cargo.lock. I did not build, run tests, exercise a server, reproduce scheduler timings or inject filesystem faults. The sequences below are proposed regression cases. Paths below shepr-server, shepr-pty and shepr-mux are relative to each crate's src directory.

**Hygiene hunt, panes-persist.**

Static source review. Paths below use PTY for crates/shepr-pty/src, mux for crates/shepr-mux/src, server for crates/shepr-server/src, app for server/app and headless for server/server/headless. Confidence is high for the code paths described unless marked conditional. Examples are deductions and proposed tests, not observed runs. I did not build, run tests, inspect live state, simulate resource exhaustion or measure scheduling, disk or kernel behavior. I followed the shutdown sequence into headless.rs and selected dependencies. I sampled tests and surrounding callers, without auditing every platform implementation, emulator behavior or client rendering path.

The useful existing controls are brokkr.toml's clock, limits, printing, path and dependency rules, clippy.toml's environment and filesystem seals, and scripts/check_structured_logs.py. The logs check covers vocabulary and routing, not attribution, sensitive values or factual outcomes. The three limits.rs files already give a useful inventory. Several remaining policies are implicit in control flow or library defaults.

**Design hunt, panes-persist.**

Source review only. Paths below start at crates/, usually at the named crate's src/. I traced production paths and read selected tests, including the local serde_json decoder for the locked version. I did not run the code, reproduce races, or test real agents, filesystems or logind. Confidence refers to the code path. I call out where reachability or the intended policy is less certain.

**Defect hunt, server-core.**

Static review only. I read source, tests and the relevant contracts. I did
not build, run tests, start a server or observe live clients. Paths beginning
with server/, app/ or ui/ are under crates/shepr-server/src/. The examples
below are proposed reproductions. Confidence refers to the code path, not
how often the owner hits it.

**Hygiene hunt, server-core.**

This is a static reading. I followed the server loop to its clients, app,
mux and wire boundaries. I did not build, run tests, inspect a live host,
measure load, read saved data or check history. I followed adjacent features
only where a contract crosses the boundary. I did not audit Master, JSON
dispatch, usage, name correction or session storage. Paths starting with
server/, app/ or ui/ below are relative to crates/shepr-server/src/.
Other crate names stand for crates/<name>/src/. The shorthand protocol/
means shepr-protocol/src/ under crates/, and headless/ means server/headless/. Findings are independent
and unranked. Confidence is high in the source observations unless marked.
Race windows, host outcomes and resource estimates are predictions.

**Design hunt, server-core.**

I would change geometry settlement and input delivery first. Both can use a
decision after the facts behind it have changed. The largest structural win
would be to make an app mutation describe its consequences once and have the
loop settle those consequences for the affected workspaces and clients.

This is a static reading. I followed production paths and selected tests,
without building, running tests, connecting to a server or inspecting a live
terminal. The examples below are proposed regression cases. Confidence refers
to the code paths, with separate qualifications where the visible effect
depends on timing or client behavior. Paths starting with app/, server/ or ui/
are under crates/shepr-server/src. Other crate names refer to their src trees.

# What the hunters would keep, and what they did not check

**Defect hunt, panes-persist.**

* I found no separate defect in the first-decision arbitration, settlement-before-death send order, strict restored chdir candidate selection, ordinary duplicate-session restore handling, pane-number validation or normal writer-retirement-before-socket-removal order. I did not audit emulator internals, every terminal motion, all hook arbitration paths, or kernel behavior under fault injection.

**Hygiene hunt, panes-persist.**

I found no competing publisher of settlement and death in mux/pane/launch_status.rs and exit_arbiter.rs, no direct operator stdout or stderr bypass in the scoped production paths, and no independent issue in workspace attention aggregation, terminal label precedence or the title and progress split. The existing core poison handling, separate PTY reply budget, generation-tagged events, injected save time, shutdown lease order and distinction between a failed wait and proven child exit are useful constraints to preserve. I did not find an input-driven production unwrap or a demonstrated lock held across an async suspension. The deep tree, waiting tasks and host failure scenarios above need targeted reproduction. I did not evaluate unrelated client, deployment, voice recognition or emulator implementation details.

**Design hunt, panes-persist.**

- shepr-pty/launch.rs validates protocol order and candidate matching. mux/pane/launch_status.rs owns the stronger decision about committing launch and publishes settlement before death. child_watcher.rs and runtime/spawn.rs::reader_exit_callback record evidence through exit_arbiter.rs. Preserve that split, including terminal-close grace. RecordedEnding::Observed could derive confirmation from a reaped exit versus wait or reader failure instead of pairing child_exit_confirmed with freely chosen PaneEndReason. Only the watcher supplies confirmed exits today. Keep PaneEnding::needs_checkpoint as the single classification.
- pane/teardown.rs::ChildLiveness distinguishes wait completion from actual exit and shares the child's process handle. The checks around blocking work in detection_task.rs and the runtime-generation admission in server/app/events.rs address different races. Keep both. The teardown rescan after waiting covers a child forked during escalation.
- workspace/pane_tree.rs's private PreparedSplit, checked numbering and tree admission are good owners. workspace/geometry.rs centralizes zoom and chrome. app/pane_resize.rs defers per workspace and recomputes current sizes at settlement. Actor coalescing protects a different boundary.
- persist/open.rs, writer.rs, recovery.rs and files.rs separate partial restore backup, publication, recovery cadence and filesystem mechanics. Keep the distinction between replacement and confirmed durability. server/headless/lifecycle.rs::release_socket_after_save_observed and app/session.rs retirement preserve the lease-before-socket ordering. No reason surfaced to move those operations into the layout model.
