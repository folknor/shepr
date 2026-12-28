# Findings: desktop voice, name correction and pane delivery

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

## VOX-001 - A name match can manufacture an approval

**Defect hunt, voice.**

*A name match can manufacture a Master approval*

High confidence. docs/drive.md limits a spoken decision to standalone yes, ja, no or nei. Give speilegg a directory named yes under Programs. With the last page of an approval visible and the draft empty, dictate "project yes". No recognition error is needed.

- server/headless/names.rs loads the host's projects. In names/matching.rs, resolve accepts an exact match after a trigger even for a common word. Its replacement span includes the trigger. The result is "yes".
- voice/names.rs drain_matches validates that edit and passes both versions to deliver_voice. master/mod.rs speech_with_original uses the original only to construct an undo step. The first insert binds the draft to the painted decision in master/editor.rs replace. Replacing the words preserves that binding.
- send_at runs decision on the corrected draft and can send Decide(true). The revision checks all succeed. The same problem applies to "project continue" with a project named continue and an expired session. That can release an order waiting on the server.

Parse decisions and session choices exclusively from the uncorrected final. Keep name edits outside both control paths. Test both directions, including a valid answer that a correction would change.

**Hygiene hunt, voice.**

- **Correction can manufacture consent.** N/matching.rs resolve includes a trigger in the replaced span. With one project called yes, "project yes" becomes "yes" by exact triggered match even if yes is a common word. G/names.rs correction accepts this fully explained edit. G/mod.rs deliver_voice supplies both strings, but shepr-gui/src/master/mod.rs speech_with_original uses the original only for undo. send_at calls shepr_api::schema::master::decision on the corrected draft. With a visible current approval and empty composer this can approve a non-standalone answer. Similarly a project called continue can turn "project continue" into session::choice. Revision checks still apply. shepr-web/src/assets/app.js also decides from delivered words. Give decisions and session choices a separate input type constructed only from the uncorrected final, require matching intent if edited, and keep other answers for review. Test all four decision words and both session choices against triggered, unchanged, timed out and stale results across both clients.

## VOX-002 - Speech from Settings can run a command after it closes

**Defect hunt, voice.**

*Speech captured in Settings can run a command after Settings closes*

High confidence in the state transition. docs/config.md says Settings pauses wake and phrases. settings/panel.rs open_settings calls voice.interrupted, which cancels known recordings. It sends no pause to Listening. In listening.rs push still segments room audio, submits checks and detects wake edges. voice/listener.rs checks settings.open only when handling the resulting event.

Configure an Always phrase for Toggle Master. Speak it in Settings outside a trial, wait for the segment to close and leave before Whisper returns. With unchanged busy state, the result has the current run id and no recording, and passes every check. It toggles Master. A queued Wake can also be accepted after closing. Conversely, a rejected wake in Settings briefly occupies the capture slot and can cause a Try to be refused. An accepted Try itself uses a private result channel. I found no direct forwarding of its transcript.

Give pause/resume a generation that invalidates queued events, check jobs and partially accumulated segments. Allow only private capture while paused. Include the case where a new setup reaches Ready inside Settings.

**Hygiene hunt, voice.**

- **Settings suppresses events at consumption.** shepr-gui/src/settings/panel.rs interrupts current work, but V/listening.rs continues wake inference and room segmentation. G/listener.rs checks settings.open when handling Phrase and Wake. A phrase spoken in Settings can complete after closing it, or a segment can span the boundary. Try itself has a private reply and excludes monitor.push while active. The wake network still consumes the trial, and ordinary listening resumes once capture ends. This is a timing risk around the trial, not evidence of a private transcript being sent. Send an explicit pause epoch, flush segment and pending checks, reject pre-resume events, and test delayed results from before, during and after Settings.

## VOX-003 - A wake picks its destination after the word was heard

**Defect hunt, voice.**

*The wake destination is selected after the wake edge*

High confidence in the race, frequency unknown. docs/config.md promises the destination at the time the word is heard. Listening::start uses the worker's prompt and emits Event::Wake(control) on an unbounded channel. No target or display generation accompanies that event. In voice/listener.rs the GUI later calls begin_voice, which reads the then-current pane or Master revision.

Delay consumption of the wake event while switching from pane A to B and painting B. The worker may already be recording with A's vocabulary. B passes the painted and live checks, is pinned and can receive the final. Similarly, an approval painted after the wake can become eligible. Rechecking B at delivery cannot detect this. Pair a wake with the exact destination snapshot and prompt generation available at the edge. Refuse automatic delivery on disagreement.

**Hygiene hunt, voice.**

- **A wake has no destination when detected.** V/listening.rs push/start uses the last WakePrompt and publishes Wake(control). G/listener.rs listener_event calls begin_voice on receipt, which looks up whatever is visible then. The event has no route, revision, display generation or Settings state. Risk under a GUI stall or switch between detection and dequeue, including a newly displayed approval. The subsequent destination checks protect the later target. G/hold.rs Edge::Retarget also directly replaces target and route for a fast Shift after Alt, bypassing begin_voice's restore check and route's enabled check, leaving Control.prompt for the old target. Pass the worker an immutable displayed target token together with the prompt, echo it on wake and reject changed generations. Make modifier retargeting pass through the same checked constructor, suppress obsolete prompts. Test queued wake across a switch, Settings and a revision change, plus both Alt/Shift orders.

**Design hunt, voice.**

*Pin the wake context at the audio edge (high confidence in the gap)*

In GUI/names.rs, sync_prompt sends Command::WakePrompt(String) to audio/listening.rs. Listening::start uses that string and publishes Event::Wake(Arc<Control>). The message to GPUI goes through an unbounded queue. GUI/listener.rs listener_event checks the run id and the overlays at receipt, then GUI/mod.rs begin_voice calls speech_destination against the window as it looks now. It also refreshes a route, but the wake decoder has already started with the previous prompt.

Consider a rise with pane A shown, then focus and paint B before the window consumes Wake. If B is now consistently painted and current, every check in pane_destination can pass for B. The later checks confirm B faithfully. The same gap exists for Master revisions, including a newly painted approval. The run id only changes on setup changes. A route alone would also miss changes of revision on the same host. Presses have a real advantage here because they resolve a target synchronously.

Have the GUI publish an opaque generation for the eligible displayed destination, including the Master send permission, together with the vocabulary. Publish an unavailable state too. Snapshot that generation at the rise and echo it in Wake. Bind it to the GUI's pinned target or refuse a stale rise. Keep GPUI and fleet types out of audio. Separate vocabulary refresh from target identity so an improved prompt alone does not revoke a valid recording. Drive an event test with A, rise, B, delayed Wake, including a transition from an empty draft to a visible decision. Also test an inactive window whose destination stays valid.

## VOX-004 - Unrelated work changes can discard a spoken Cancel

**Defect hunt, voice.**

*A change of unrelated work can discard a spoken Cancel and release the final*

High confidence. The declared While dictating scope depends on recording identity. In voice/listener.rs Work includes the entire ClientShellAgent, including terminal titles, plus the Master working revision. listen_events sends Busy(false) then Busy(true) even for a title change while work continues. In listening.rs Command::Busy calls Monitor::reset. In phrases.rs that calls checks.invalidate(true), stopping every running check and clearing the waiting slot regardless of scope.

Release a hold with a Dictating cancellation phrase under decode. Have a background Master turn end before that check completes. The change to Busy(false) removes the check from Checks::pending, even if the decoder has already returned the matching id but poll has not collected it. Listening::complete can now publish the text and the GUI can submit it. No skipped-check warning is set. This also clears partial segments. Preserve checks for unchanged scopes and controls. Bind interrupt eligibility to the actual work identity separately from phrase decoding.

**Hygiene hunt, voice.**

- **Busy context represented as a bool loses transitions.** G/listener.rs listen_events runs from Desktop::render in shepr-gui/src/main.rs. On a working A to working B change it synthesizes false then true and counts BusyApplied events. V/listening.rs command resets only if the bool changes. A false to false change still acknowledges without invalidation. More importantly, listen_events returns early when closed after initial setup, so configure can seed the next run with stale Work. A hold or wake can also cross an unrendered change. Existing work equality and pending checks catch many cases. Use a generation per displayed Work, carried by checks and acknowledgements, updated on state changes independently of paint. Test A-B-A, inactive to enabled, delayed ack and switches with no work.

**Design hunt, voice.**

*Bind phrase checks to actual work and a typed action (high)*

GUI/listener.rs Work includes the entire ClientShellAgent. Its equality therefore includes terminal_title and terminal_title_stripped (shepr-protocol/src/projection.rs). Desktop::listen_events runs from Desktop::render in shepr-gui/src/main.rs. When two unequal snapshots are both busy it sends Busy(false) then Busy(true), increments busy_pending twice and waits for BusyApplied events. audio/listening.rs command resets the monitor and clears partial frames. audio/phrases.rs Monitor::reset invalidates all outstanding checks on a busy edge, even a dictation-scoped cancel. Listening::complete no longer waits for an invalidated check.

A title-only update can discard a spoken cancel while the same work is running. Conversely a real change of work must invalidate a pending interrupt. The relevant agent identity is already spelled out in WindowSession::interrupt and InterruptParams (target, pane, agent, working state and StateChangeSeq). The server adds focus, foreground, screen, hint and once-per-sequence checks. A title is absent there. I did not measure title churn. A lost check during a reset is distinct from the overload warning in Checks::submit.

Publish a typed work snapshot on display or Master state transitions, independently of render cadence. Give audio an opaque work generation and availability, echo the generation captured with the check, and bind the selected interrupt to the matching displayed work. Invalidate work-dependent results on a generation change. Preserve unrelated recording-scoped checks where possible, without allowing a partial utterance to authorize new work. Test title-only changes, working A directly to working B, a hidden Master and a late cancellation. Keep the server rechecks.

## VOX-005 - Escape can leave an older dictation able to send

**Defect hunt, voice.**

*Escape can leave an older dictation able to send*

High confidence. docs/drive.md promises Escape even while finishing. With continuous listening, release A, start B before A finishes, then tap out of B with a quick Alt release or chord. begin_voice moved A into finishing. hold.rs abandon_hold removes B. A is now the sole outstanding recording. Dictation::idle, dismiss, cancel and voice/bar.rs dictation_feedback all overlook finishing. Escape can go to the pane while the listener_event branch for earlier finals still accepts A and calls complete_voice. The same state occurs if the newer hold is abandoned while A is decoding.

Track the latest uncancelled outstanding operation across capture, final decode and name matching. Show it and cancel that control on Escape. Also check the name wait. The bar disappears once the recording is moved to names.pending, and dismiss clears the entire queue, including unrelated finals. With a menu or usage detail open, voice_key can bypass cancellation of that wait entirely.

**Hygiene hunt, voice.**

- **Cancellation has two writers.** G/mod.rs Recording.cancelled mirrors V/lib.rs Control.cancelled. G/listener.rs checks the bool for the front control but finds earlier recordings by pointer alone. G/mod.rs dismiss/idle omit finishing. A released A moved to finishing by B, followed by abandon_hold of B, can leave A eligible with no visible recording to cancel. Escape can go to the pane while A awaits decode. Conversely dismiss with only names.pending clears every outstanding match. Use one ordered set keyed by control with explicit phases and one cancellation operation for the indicated result. Test Escape with A ending, B abandoned, and two overlapping name waits. The existing after_join check is valuable but cannot settle GUI events already queued.

## VOX-006 - Escaping a login can be followed by a Master send

**Defect hunt, voice.**

*Login Escape can be followed by a Master send*

High confidence in dispatch. docs/config.md says login dialogs own input and also promises Escape cancels wake dictation. main.rs content returns dialog before installing with_voice. login.rs consumes Escape to reject the login. voice/mod.rs dialog_changed deliberately preserves a wake to an idle Master, and deliver_voice allows it even during the dialog. Thus pressing Escape during that wake can dismiss the login and still send speech. Resolve the conflicting controls explicitly. A cancel gesture while a wake is live must revoke delivery, including the name wait.

## VOX-007 - Dictation can submit text that is queued but not yet drawn

**Defect hunt, voice.**

*Pending PTY input does not revoke the empty-prompt evidence*

High confidence in the ordering, timing dependent in use. docs/drive.md says existing text leaves Enter to the owner. In server/pane_input.rs dictate and shepr-mux/src/pane/runtime/input.rs try_send_dictation the evidence is a screen revision. unchanged_prompt tests only content revision and synchronized output. Enqueuing user input does not change either.

Start from an empty recognized prompt. Queue ordinary text or a paste from either client, then deliver dictation before the child redraws. The same screen passes the check. The PTY receives the earlier draft followed by speech and Enter, submitting both. This can also happen with a slow child and a backlog. One queue slot for speech plus Enter only prevents interleaving within that write. Track input that invalidates prompt evidence across all producers and require fresh evidence before allowing Enter again. Test with the PTY consumer held back.

**Defect hunt, panes-persist.**

*Dictation can submit text another client has just typed*

High confidence. This crosses into shepr-server/server/pane_input.rs. AGENTS.md and docs/drive.md require an empty agent prompt before the server adds Enter. The evidence used for this decision survives user input that makes it obsolete.

Start with a recognized idle agent showing an empty prompt. Queue an ordinary text commit or paste from the window, then a final dictation from the phone before the agent redraws. The PTY actor can still have the first item in its inbox. Even if the first write has completed, the client process may not have run yet.

* PaneRuntime::try_send_bytes in shepr-mux/pane/runtime/input.rs enqueues the first input without invalidating prompt evidence.
* dictate reads the same empty screen. PaneTerminalCore::unchanged_prompt in pane/terminal.rs checks the content revision and synchronized output. Neither records input admission.
* try_send_dictation enqueues the dictation and Enter as one item. PtyIoInbox in shepr-pty/actor.rs preserves the earlier text ahead of that item. The agent receives both pieces and an Enter. The first client never asked to submit its draft.

The existing redraw test covers a different interleaving. Hold actor writes, admit text, then dictate against the same screen and inspect the queued bytes. Invalidate empty-prompt evidence on input admission across all routes. Require fresh prompt evidence after earlier input is delivered before permitting another automatic Enter. Checking queue length alone misses the interval after write and before redraw.

**Defect hunt, server-core.**

*Dictation can submit someone else's pending input*

High confidence. This can send a draft the owner meant to review.

docs/drive.md says existing text leaves Enter to the owner. The native
ShellPaneInput arm in server/headless.rs and the phone ObserverAction::Input
arm in server/headless/endpoint_requests.rs both reach server/pane_input.rs
dictate. They check the foreground job, ownership, screen and cursor. The
final check in shepr-mux/src/pane/runtime/input.rs try_send_dictation holds
the core lock through enqueue. That protects against redraws during the
check. It cannot see earlier input that has yet to produce a redraw.

Start with an eligible idle agent and an empty composer. Queue an ordinary
paste of "draft " from one client, then final dictation from another before
the first paste is echoed. Both events can run in one drain_server_events
batch. try_send_bytes hands the first payload to the PTY actor inbox
(shepr-pty/src/actor.rs try_write_user_input). It does not advance the
terminal's content revision. PaneTerminalCore::unchanged_prompt checks just
revision equality and synchronized output. The same empty row still
authorizes the second payload with Enter. The child can then receive
"draft ", the dictation and Enter in order. Two dictations can likewise
spend the same prompt evidence twice. No stale client or malformed request
is required.

Treat accepted prompt-changing input as consuming the evidence. Cover all
writers to the same runtime, including the observer. An empty actor inbox
alone would be insufficient since the child can have read the first input
without repainting. Test with a recording input sink and a fixed screen,
then with fresh prompt evidence. I did not measure actual agent echo times.

**Hygiene hunt, voice.**

- **A delivery veto can be consumed more than once.** S/pane_input.rs dictate and shepr-mux/src/pane/runtime/input.rs try_send_dictation check the screen revision, including sync buffering, under the terminal lock at admission. shepr-mux/src/pane/terminal.rs unchanged_prompt only checks output. An ordinary key/paste already queued before echo, or two finals queued before redraw, can use the same apparently blank prompt. Risk of submitting pending text. Track intervening input and consume the empty-prompt evidence on admission until fresh screen evidence arrives. Test with a PTY queue accepting two writes and no intervening output. The existing redraw test covers a different ordering.

**Hygiene hunt, server-core.**

* The server protects Enter against a redraw with unchanged_prompt under
  the mux core lock. It checks content revision and synchronized buffering,
  not user input already queued since the prompt was drawn. A key or
  earlier dictation from either viewer followed by dictation before echo
  can reuse the same visibly blank prompt. Also, the stored state must be
  Idle or Working, but screen_state only has to differ from Blocked, so
  Unknown passes that particular check. The prompt and foreground checks
  still apply. Treat unacknowledged edits as uncertainty, consume prompt
  evidence on admission and require fresh evidence to restore submission.
  Test two admissions before any PTY output and Unknown with plausible
  prompt geometry. I did not reproduce the race or establish which agent
  versions can produce that last combination.

## VOX-008 - A blank second row can hide a Codex draft

**Defect hunt, voice.**

*An empty first line and blank second line can hide a Codex draft*

High confidence in the predicate, medium confidence in live occurrence. shepr-detect/src/manifest.rs agent_prompt_row for Codex inspects only the next line after the marker. Try a screen with the Codex composer marker, a blank line, then "  keep this draft", with the cursor at column 2 on the marker line. No later block marker is present. current_codex_prompt_start accepts it and shepr-vt/src/read.rs blank_or_faint_cursor_row reads only the cursor row. Given an eligible foreground Codex and idle owner, dictate requires only that screen_state is not Blocked. It can append Enter. The existing test covers an immediately adjacent continuation. Verify against a live multiline composer with two leading newlines and require evidence for the full composer extent.

**Defect hunt, agents-host.**

*A blank second row is insufficient evidence of an empty Codex composer*

High confidence in the predicate, medium confidence in live reachability. I did not inspect a Codex capture.

In shepr-detect/manifest.rs agent_prompt_row for Codex rejects a nonblank line immediately below the marker. It ignores subsequent lines except for a few response markers. Consider the rows below, with U+203A standing for the actual marker.

    U+203A <space>
    <blank>
      existing draft text
    <blank>
      model

With the cursor at column 2 on the first line, current_codex_prompt_start accepts the marker and nth(1) is blank. shepr-vt/read.rs blank_or_faint_cursor_row checks only that first row. In shepr-server/server/pane_input.rs dictate, an idle owner, matching foreground and no detected blocker now suffice for Enter. A multiline draft with two leading newlines and the cursor moved to its start can meet these checks if rendered this way. This conflicts with docs/drive.md requiring paste only for existing text or an uncertain prompt.

Extend dictation_requires_the_current_prompt_geometry with a blank continuation followed by text. Verify the composer boundary against a real capture before changing detection. A footer can also follow blank rows, so rejecting every later nonblank row would reject the existing positive fixture.

## VOX-009 - Pane dictation can end up in an editor or be lost on refusal

**Defect hunt, voice.**

*A paste-only dictation can be routed to a newly opened editor*

High confidence in the routing distinction. voice/mod.rs deliver_voice converts a pane final to WindowInput::Paste when can_submit is false. shepr-client/src/shell/window.rs checks the target, restore card and pane on dispatch, but only the Dictation branch checks terminal mode and absence of overlays. Paste goes through ordinary raw paste routing. A rename or other text overlay opened after the last GUI snapshot but before dispatch can still have the same focused pane. shell/input/mod.rs route_committed_text will insert into the overlay. This breaks the pinned pane contract even without Enter. Preserve the dictation identity with a separate submit permission through the session check. A local rejection currently has no way to return the words for Copy.

**Design hunt, voice.**

*Carry final text through admission (high)*

GUI/mod.rs deliver_voice considers actions.send(Action::Dispatch(...)).is_ok() sufficient to clear the words. shepr-gui/src/session.rs drive discards the bool from WindowSession::dispatch in shepr-client/src/client_loop/window.rs. That function can return Ok(false) when shell/window.rs window_action rejects the destination or native_input rejects the mode. A focus change queued ahead of delivery can therefore cost the owner the only copy even on a known local refusal. A true result still means the shell processed the action. For example shell/input/mod.rs push_text_to can show a size rejection. Server headless.rs reports PTY failures separately. The observer path in headless/endpoint_requests.rs already returns Observation::Queued or an error.

There is a second consequence. A release veto in GUI/hold.rs finish_voice changes the event to WindowInput::Paste. In shell/window.rs that enters ordinary RawInputEvent::Paste routing, while Dictation has a terminal and overlay guard. shell/input/mod.rs route_committed_text knows about modal editors, copy search and Master paste. A stale modal transition between the GUI check and session dispatch should never give an editor ownership of pinned pane speech. I did not demonstrate a reachable modal race on GPUI.

Keep a dedicated pinned pane speech operation with PasteOnly or CheckForEnter through the session. Validate its exact pane and mode there, bypass generic editor routing and report refusal to the recording owner. Keep the words until a correlated result, distinguishing local rejection, server queue admission, server rejection and unknown after disconnect or timeout. On rejection or uncertainty offer recovery and never resend automatically. Queue admission proves no child consumption. Retain ordinary paste as a separate operation. Test with a queued navigation, modal open, full PTY queue and lost reply.

## VOX-010 - The microphone lease covers only continuous listening

**Defect hunt, voice.**

*The microphone lease covers only continuous listening*

High confidence. AGENTS.md says one window at a time holds the microphone. voice/listener.rs configure takes listener.lock only when on. A second window denied that lock still has listener.active() false. Its begin_voice uses Worker::start and its panel.rs try_phrase opens a standalone Voice::record. Neither takes the lease. Both windows can process the same speech, including the first window's background commands during a private trial in the second. Two standalone captures can also overlap. The narrower continuous-only guarantee in reference/voice/README.md is implemented. Apply the same ownership rule to every actual capture, preserving same-window handover.

**Hygiene hunt, voice.**

- **Exclusive ownership is narrower than the microphone.** Only G/listener.rs configure(on) takes listener.lock per GUI state root. G/worker.rs Work::Record and G/panel.rs try_phrase without an active listener both call Voice::record without that lease. Another window can hold or try over a continuous run, and separate profiles have separate locks. Replacement shares the lease and opens the candidate stream before retiring the old one, intentionally allowing two opens in that window. docs/config.md and reference/voice describe continuous exclusivity, AGENTS.md asks for one window holding the microphone. Make every capture entry require a window lease, choose its scope explicitly, permit candidate overlap only for that owner. Test two windows and failure during handover with a fake stream.

**Design hunt, voice.**

*Put the lease on capture, including private capture (high)*

GUI/listener.rs lock and Desktop::configure acquire listener.lock only for an enabled listener. Run retains the lease through join and can share it with its replacement. GUI/mod.rs begin_voice with no active listener goes through GUI/worker.rs Work::Record to Voice::record. GUI/panel.rs try_phrase with no active listener prepares a Voice and starts another thread calling record. Neither obtains the lock. Both reach audio/microphone.rs open just as Listening::run does.

A window refused the listener lock can still open a hold or a private trial while another window listens. Even though the trial reply channel is private, the other recognizer can independently hear the trial. Whether simultaneous streams work depends on the sound server. Within a window, can_start also ignores a pending listener. Ready rejects a conflicting recording only after the new stream has opened.

Give one desktop capture owner the lease for the lifetime of any stream, including discovery through shutdown. Require a lease to start a standalone capture or a listener, route holds and trials through an existing listener, and explicitly coordinate replacement within the owning window. Keep file location and lock policy in the desktop adapter. Session::push for already supplied audio needs no lease. Extend GUI/listener.rs one_listener_and_separate_preferences with fake opens for listener versus trial, listener versus hold, two standalone windows and a pending replacement. Check that a refused path never opens the device.

## VOX-011 - A new setup can replace a good run before a known failure is read

**Defect hunt, voice.**

*Setup can replace a good run before processing a known stream failure*

High confidence. pulse/dispatch.rs Phase::defer queues moves, kills, suspensions and overflow during create, verification and uncork. pulse/connection.rs next does not drain pending during setup. pulse/record.rs record returns after the uncork reply. Listening::run publishes Ready before receive encounters the deferred failure.

Send a move for the created channel while its source is being verified, followed by a successful uncork reply. The GUI processes Ready first, adopts and persists the candidate and drops the good run. Failed then shuts down the new one. This violates the failed-candidate guarantee in reference/voice/README.md. Check all already-deferred notifications for that channel before publishing readiness, retaining valid early audio in order. The existing Pulse tests exercise errors on subsequent reads, which is too late for handover.

## VOX-012 - Release can miss a loss notice already in the buffer

**Defect hunt, voice.**

*Release can miss an already buffered loss notification*

High confidence in the read sequence. The same reference says a gap or overflow invalidates the press. For standalone capture let one socket read contain an audio packet followed by Overflow. Recording::append returns as soon as it decoded samples from the first packet. Release during the block callback. microphone::receive exits the loop and check_tail checks only the partial float, ignoring the complete second frame in Connection.buffer. Session::finish can return a clean transcript. The same applies to messages in pending. The test overflow_and_incomplete_samples_cannot_end_a_clean_press explicitly calls next again to observe overflow. Real release need not do that. Establish a capture boundary and validate buffered events through it. This case needs no inference about silent drops.

**Hygiene hunt, voice.**

- **Packet limits and timing are coupled.** V/limits.rs POLL_MS determines microphone block samples, Pulse fragment through pulse/record.rs and decoder polling in lib.rs. microphone.rs receive checks active and stall around append, then pushes every block of an entire frame before checking again. A permitted 16 MiB frame is roughly 262 seconds of mono float audio. Expensive callbacks also precede renewal of the stall deadline. The 20 ms socket poll does not bound stop latency or stale backlog. check_tail checks only partial float bytes, not buffered following notifications. Risk of a queued overflow just behind the last packet escaping detection on release. Split cadence, wait and packet budgets, check cancellation between blocks, define a release boundary, and exercise coalesced audio plus overflow and oversized bursts in the fake server.

## VOX-013 - The window waits on listener and decoder threads

**Defect hunt, voice.**

*The GUI thread joins setup and decoder threads synchronously*

High confidence. voice/listener.rs Run::drop cancels and joins. stop_listener drops pending before taking the active run. A setup thread may be in engine.recv(), loading and hashing a large model through worker.rs, or loading the wake networks. None observes life cancellation during that work. Switching Off while loading can stall the window for the rest of the load. Ready also drops the previous run on the GUI thread. A stuck file read makes the wait unbounded. This conflicts with the immediate stop control. Revoke callbacks and cancel promptly, with a reaper retaining the lease through actual shutdown.

**Hygiene hunt, voice.**

- **A UI drop can wait indefinitely.** Run::drop in G/listener.rs cancels then joins on Off, replacement and shutdown. A pending thread may be in engine.recv, model IO or wake load before lifetime is consulted. Worker::drop in G/worker.rs joins the whole queue. V/listening.rs Final and V/phrases.rs Checks also join, and V/lib.rs Session::finish polls forever on timeout while connected. The sample cap is no decode deadline. Risk of freezing the window or retaining the lock on a slow filesystem or wedged decoder. Retire callbacks synchronously, move joins and lease retention to a supervisor like the session reaper in shepr-gui/src/main.rs, give setup/final stages cancellation and explicit deadlines. Test a blocked loader and decoder with a controllable clock.

**Design hunt, voice.**

Run::drop joins the listener on the window thread on replacement or off. A pending run can be blocked in engine.recv() behind Worker::prepare or loading Wake. Control::cancel cannot interrupt that receive or a file read. GUI/panel.rs Panel::scan also lists and stats model files synchronously. Have a supervisor perform discovery, prepare, swap and retirement off GPUI, retaining the lease through shutdown. Invalidate callbacks immediately by setup id. Do not block a frame waiting for model IO. Keep Meter's watch delivery. Listening::push currently publishes Level on every block even while idle through the same unbounded queue as Wake and Finished. GUI/listener.rs discards most idle levels and attaches late ones to whichever meter is current. Use a coalesced recording-bound channel like the standalone worker.

## VOX-014 - Continuous capture loses failure causes and finished words

**Defect hunt, voice.**

*Continuous capture loses the diagnostic chain and can erase a completed result*

High confidence. reference/voice/README.md requires logging the cause before adding advice and docs/drive.md points to client.dictation. worker.rs does that for standalone capture. In listener.rs configure, run errors become a fixed microphone message without logging. MicrophoneLost is ignored, and even wake inference failure gets microphone advice. listening.rs also converts final worker errors to None. A bad decoder piece and a duration overrun both lose the cause.

Separately, after Finished has delivered a good final to names.pending, disconnect the microphone during the 400 ms wait. Signal::Failed calls stop_listener, which calls interrupted and clears names.pending. The completed words disappear without a draft or Copy, even though capture and decoding succeeded before the failure. Distinguish explicit Off from a subsequent stream failure. Preserve already completed text for review and log safe failure classes without decoder content.

**Hygiene hunt, voice.**

- **Session failures are not isolated uniformly.** V/listening.rs push turns session.push errors into job None for just that recording. start uses voice.start(...)?, and endpoint VAD errors propagate out of run, causing G/listener.rs stop_listener to clear unrelated finals and pending corrections. A stream loss should invalidate affected capture but can also erase already complete words awaiting a match. Separate stream, recording and accepted-result lifetimes. Test a failed second start while the first final waits for names, keeping valid recovery text private.

- **Error channels already diverged.** G/worker.rs failure uses structured client.dictation with device and step for one-shot failures. load appends generic small-model installation advice before logging even for medium or large. G/listener.rs configure classifies formatted errors by "No such file", "unsupported", "silero_vad" and "SHA-256", then collapses all run errors to microphone advice. Event::MicrophoneLost falls through listener_event. V/listening.rs drops push, spawn, join and final errors. G/panel.rs try_phrase maps preparation failure, recording failure and cancellation to the same trial message. These paths cannot supply the chain promised in reference/voice/README.md. Introduce typed stages and safe causes, log once before rendering advice, use refusal/overload separately from engine faults. Test captured logs and UI outcomes for both capture modes and private trials. Existing scripts/check_structured_logs.py checks shape, not omissions.

**Design hunt, voice.**

GUI/worker.rs load formats the error and appends small-model installation advice even for a missing medium or large file. GUI/listener.rs configure reverse engineers the reason from "silero_vad", "unsupported", "SHA-256" and "No such file". Listening::run can emit MicrophoneLost(MicrophoneStep), which listener_event ignores, then the wrapper maps any run error, including wake inference failure, to microphone advice. The standalone worker already downcasts MicrophoneStep. Carry model role, path, failure class and capture stage through both adapters. Render guidance once, retaining a diagnostic source without audio or text.

## VOX-015 - A setup in flight can undo a newer language or microphone choice

**Defect hunt, voice.**

*A setup in flight can undo a more recent language or device change*

High confidence. During initial listener startup or a model-only replacement, loading is true and active is false. The speech panel guards loading, but the window language shortcut and the separate microphone picker in voice/bar.rs branch only on active. They change and persist the preference immediately. Ready later copies the older Choices over both fields and remember_voice can write the old value back. If both changed, it writes only the microphone, leaving the running language different from disk. Serialize all preference entry points or reject a stale candidate by preference generation.

**Hygiene hunt, voice.**

- **Three mutable copies of setup.** G/mod.rs Dictation stores device and english beside Choices, G/listener.rs Run stores another Choices, and Worker keeps the adopted model name. G/bar.rs and G/panel.rs separately implement microphone selection. switch_language and the bar test active but not loading. During initial preparation a shortcut can persist a new setting, then Ready copies the older candidate back over it. Ready calls remember_voice(mic) only once if both mic and language differ. Use one committed setup with generation-checked edits and one persistence operation per changed field. Test toggles during delayed Ready and failed replacement. Whole speech.json saves also overwrite unrelated edits from another window despite docs/config.md saying only changed values are written. Define that file as one preference or merge edits under a per-file lock and test two windows.

**Design hunt, voice.**

*One owner for setup, model facts and failure categories (high)*

GUI/listener.rs Choices, Run.choices and GUI/mod.rs Dictation all carry device and language. GUI/bar.rs microphone_menu and GUI/panel.rs Item::Device independently decide whether to configure a candidate or immediately update two copies, reset missing and save. They mostly agree. The panel rejects changes during loading, the quick picker and switch_language consult active and can still mutate preferences during an initial or offline load. Signal::Ready then installs the earlier snapshot. remember_voice(mic) persists only one field even if both compare unequal. Item::Listen calls remember(true) even when configure returned early, for example on lock refusal. Remembering desired listening independently of availability may be intentional. Make desired, pending and running explicit and route all edits through one transition. Keep the separate preference files for independent updates across windows.

## VOX-016 - A reconnected microphone is not picked up again

**Defect hunt, voice.**

*A missing microphone can remain on fallback indefinitely*

High confidence. docs/layout.md promises another check on each recording. microphone::open resolves the preferred name once per stream. Continuous holds, wakes and trials reuse that stream and Listening::start merely repeats self.fallback. Reconnecting the named device does not restore it on the next press. Ready also sets v.missing before the first Progress::Recording, suppressing the ordinary one-time warning, though the indicator does show Default mic. Document the stream lifetime or re-evaluate between recordings without switching mid-utterance.

## VOX-017 - Literal paths can be changed by folding, and match limits are scattered

**Defect hunt, voice.**

*Literal path protection can silently change an extension or duplicate a dot*

High confidence. server/headless/names/matching.rs resolve says a literal path must not silently change a named extension. It forbids fuzzy edits and requires a full alias, but fold removes separators from both sides. With just foo.rs indexed, "file f.oo.rs" and "file foo.r.s" both match the same foors key. The latter changes extension s to rs. With just .xyz987654 indexed, the untriggered literal .xyz987654 becomes ..xyz987654. The span starts after the leading dot, and the replacement includes it. Compare literal components and include the leading path punctuation in the original span.

**Hygiene hunt, voice.**

- **Matching policy is scattered.** N/matching.rs distance uses 64 and a 65-cell row, resolve uses thresholds 4/5/6/8, edit caps 1/2, a half-string prefilter and rank tuple. N has inline page size 256, vocabulary maximum 4096 versus GUI request 160, and independent cache/lane eights. Only some limits live in the respective limits.rs. Derive array dimensions and publish one named matching policy with table tests. Literal handling suppresses fuzzy matches but fold erases slash and dot. With only path a/bc.rs indexed, "file ab/c.rs" folds to the same full alias and can change a missing literal into an existing different path. Preserve component boundaries for literal comparisons and test punctuation collisions.

## VOX-018 - Name triggers are validated and matched by different rules

**Defect hunt, voice.**

*Trigger validation and matching use different equivalence rules*

High confidence. voice/panel.rs SaveWords compares lowercase strings across kinds. The server folds punctuation away and transliterates Norwegian letters. Add "fi-le" to folders while "file" is a file trigger. Settings accepts both, then resolve uses the first folded match for either spelling. A punctuation-only trigger can also be saved without a usable word. Share token validation and canonical comparison in the protocol vocabulary. The positional Query and Answer types themselves showed no independent defect.

**Hygiene hunt, voice.**

- **Trigger validation differs in three places.** G/panel.rs SaveWords lowercases and checks cross-kind duplicates before folding. G/names.rs Names::load accepts nonblank duplicates and multiword values. N/matching.rs resolve folds punctuation and Norwegian letters and takes the first equal trigger. "foo-bar" and "foobar", or "aa" and the Norwegian letter a with ring, can silently select one of two kinds. P Kind includes Deployment which GUI KINDS excludes. The GUI limit NAME_TRIGGERS, hard-coded 64 in its error, and server 64 currently agree. Server-only text 8192 bytes and 256 tokens silently bypass correction. Move a checked trigger set, normalization and wire budgets into shared code. Validate both storage and received requests. Test normalized collisions, empty folds and exact boundaries.

**Design hunt, voice.**

*Make trigger identity agree with matching (high)*

GUI/panel.rs Item::SaveWords splits on commas and whitespace, lowercases, deduplicates and checks other kinds by string equality. GUI/names.rs Names::load accepts any nonblank spelling of a selectable kind under the count limit. server/headless/names/matching.rs resolve folds away punctuation and transliterates Norwegian letters, then takes the first matching trigger. Thus "foo-bar" for File and "foobar" for Project pass the editor but select whichever kind is first. Saving a kind removes and appends its rows, so a save can change the winner. A punctuation-only key can also fold to empty. The GUI limit NAME_TRIGGERS and server literal 64 agree. GUI KINDS excludes Deployment but Operation::Match accepts it.

Define a shared TriggerSet constructor with one token grammar, folded nonempty unique keys, triggerable kind and count bound. Use it for defaults in shepr-protocol/src/names.rs triggers, preference load, panel save and request validation. Preserve original display spelling separately. Revalidate on decode. Put the shared spelling rules somewhere both sides can use without linking server code into the GUI. Keep fuzzy ranking server-side.

## VOX-019 - Naming a profile shares the correction matcher's loose rules

**Defect hunt, voice.**

*A profile can be authorized from across sentence boundaries*

High confidence. docs/drive.md and app/master/policy.rs require the owner to name the profile. names/matching.rs named_profile throws away all punctuation and concatenates up to 16 tokens across boundaries. With a sole profile "read-only", the order "Check the read. Only report failures." authorizes a proposed read-only profile. No such name or spoken equivalent appeared as a unit. The matcher also gives ordinary English "to" the numeric value 2, so "write to disk" can authorize write-2. The model still has to propose that profile. Preserve phrase boundaries and handle ambiguous number words in the appropriate language or require clarification.

**Hygiene hunt, voice.**

- **Authorization and correction share accidental policy.** N/matching.rs named_profile and resolve independently split on all but alphanumeric, dash and underscore and build raw/spoken keys. Both use NAME_WORDS and spoken, including mappings such as "to" to 2. shepr-server/src/app/master/policy.rs uses named_profile for launch authorization. A vocabulary tuning change can silently expand authorization. Share tokenization but give authorization its own explicit equivalence policy and regression fixtures, including collisions and ordinary words. Keep fuzzy matching out of authorization.

**Design hunt, voice.**

*Separate profile authority and filesystem scheduling from correction (high for coupling, medium for policy consequence)*

server/headless/names.rs owns DriveStart handling in profile_start, a Key::Launch(PathBuf) built from a project string, a keyed filesystem lane pool, inventory and correction. Index::load even has to account for a launch key. shepr-server/src/app/master/policy.rs calls back through server/headless.rs into names/matching.rs named_profile to decide if an owner named exactly one profile. That function and resolve separately tokenize and accumulate raw and spoken keys. They share fold and spoken, but intentionally differ on punctuation boundaries, longest matches, fuzzy distance, context and collisions. Preserve the stricter authorization question. Move it next to Master policy, share a pure tokenizer and spoken spelling library, and move profile_start to the drive handler. Give filesystem scheduling its own typed keys for a project name versus a cwd.

There is a subtle evidence boundary. resolve can accept a fuzzy Profile hit, GUI/names.rs supplies the original only for editor undo, and shepr-gui/src/master/mod.rs speech_with_original and send_at submit the corrected draft. named_profile later examines Event::Owner text. Exact matching there proves a name in the submitted order, not that the raw transcript named it exactly. If original wording is required as evidence, preserve provenance for automatically corrected spans or require review for that case. I did not establish that policy or exercise a launch. Do not silently broaden named_profile to use fuzzy matching.

## VOX-020 - Cached name matches bypass the limit on stuck readers

**Defect hunt, voice.**

*Warm matches bypass the server's limit on stuck filesystem readers*

High confidence. In server/headless/names.rs Service::lane caps live keys at eight and lookup keeps the guard in the worker after timeout. But name_query gives every cache hit a fresh Lane::default(). Index::answer still calls try_exists for paths. Warm a pane index, stall its mount, then request repeated matches for an existing indexed file. Each can leave a new OS thread behind after the client and server timeouts. NAME_MATCH_AGE permits this for ten minutes. Bound cached path verification separately from refresh so a stalled refresh need not delay ordinary matches.

**Hygiene hunt, voice.**

- **Cached matches bypass the worker bound.** N Service::lane caps live keys at eight, but name_query gives each ready match a fresh Lane::default(). lookup spawns a detached OS thread, and Index::answer can still block on root.join(...).try_exists(). Timeout drops the receiver only. Repeated cached matches on a stuck mount can accumulate threads and pin index generations. Even on the normal path, the lane limits keys, not waiting tasks. The bounded NAME_COMPLETIONS channel in S/headless.rs does not prevent spawned tasks waiting to send. Reserve a separate finite set of match permits before spawning, move permits into workers until actual exit and cap waiters. Test with latched filesystem calls through and beyond timeout, including cache hits.

**Design hunt, voice.**

The scheduling exception deserves a fix independently. Service::lane limits live keys to eight and lookup holds the guard inside the filesystem thread beyond timeout. HeadlessServer::name_query gives every warm Match its own Lane::default() to avoid waiting behind refresh. Index::answer can still call try_exists for a path on that thread. A stuck mount can leave one thread per warm match beyond the three-second timeout, outside the lane budget. The GUI gives up after 400 ms and the cached match index can remain eligible for 600 seconds. Keep fast reads independent of rebuilds, with a bounded pool for path probes whose permit lives until actual worker exit. Fall back unchanged on saturation. Test with a gated fake exists callback. No live filesystem stall was measured.

## VOX-021 - The clipboard guide says pane dictation never presses Enter

**Defect hunt, voice.**

*Two manual entries disagree with current behavior*

High confidence. docs/clipboard.md says successful pane dictation never presses Enter. docs/drive.md and try_send_dictation explicitly allow Enter, a material distinction before speaking. docs/config.md also lists toggle_speech and toggle_speech_master twice in consecutive rows. The two rows describe the same bindings.

**Defect hunt, tui-shell.**

*The clipboard manual gives an unsafe guarantee about pane dictation*

High confidence. docs/clipboard.md, Pasting, says successful native pane
dictation never presses Enter. docs/drive.md, Dictation in the window,
warns it can submit immediately. crates/shepr-server/src/server/pane_input.rs
in dictate passes a revision to try_send_dictation when the foreground
agent, state, prompt and screen checks permit submission. The test
dictation_has_one_queue_slot_and_redraw_revokes_enter illustrates the
conditional Enter. Someone relying on the clipboard page could dictate a
prompt expecting time to edit it and send it to a provider immediately.
Distinguish ordinary paste from final dictation and give the same warning
as the drive manual. I did not audit voice recognition or delivery itself.

**Defect hunt, agents-host.**

- High confidence. docs/clipboard.md says successful pane dictation never presses Enter. docs/drive.md and shepr-mux/pane/runtime/input.rs try_send_dictation explicitly allow it. This affects whether the owner expects a chance to review text. docs/config.md also lists toggle_speech and toggle_speech_master twice.

**Defect hunt, server-core.**

*Documentation and remaining coverage*

docs/clipboard.md says successful native pane dictation never presses
Enter. docs/drive.md and server/pane_input.rs dictate explicitly allow
automatic submission. High confidence. This can mislead someone relying
on a chance to review. Keep the ordinary paste guarantee and describe
dictation separately.

**Defect hunt, terminal.**

- docs/clipboard.md says successful pane dictation never presses Enter.
  docs/drive.md and shepr-mux/src/pane/runtime/input.rs try_send_dictation
  explicitly support conditional submission. The clipboard text is stale.

**Defect hunt, web-chat.**

- docs/clipboard.md says successful native pane dictation never presses
  Enter. docs/drive.md and docs/web.md describe conditional submission, and
  shepr-server/src/server/pane_input.rs dictate plus shepr-mux/src/pane/runtime/input.rs
  try_send_dictation implement it. High confidence that the clipboard
  guidance is stale. Ordinary Paste adds no Enter. Embedded newlines still
  go through in unbracketed mode.

**Defect hunt, window.**

- docs/clipboard.md says successful pane dictation never presses Enter. AGENTS.md and docs/drive.md allow a server-checked submission. This is a documentation conflict at the dictation boundary. I did not review the dictation implementation.

**Hygiene hunt, server-core.**

* docs/clipboard.md says successful native pane dictation never presses
  Enter. docs/drive.md, docs/web.md and pane_input::dictate allow a
  conditional Enter, implemented by shepr-mux/pane/runtime/input.rs
  try_send_dictation. Correct the clipboard page and point to one
  delivery contract. Test ordinary paste and each dictation disposition
  against identical prompts. A documentation check can flag the old
  absolute claim, but prose still needs review.

## VOX-022 - Foreground checks run blocking lookups on the server loop

**Defect hunt, agents-host.**

*A blocking path lookup runs on the server event loop*

High confidence in the call path. A stall depends on filesystem availability.

shepr-detect/lib.rs documents identify_agent_in_job as blocking. For an unrecognized path-shaped argv[0] such as /mnt/tools/editor it falls through to resolved_agent_from_path_token and std::fs::canonicalize. A relative script path can also enter the process's working directory through /proc. This is especially relevant when an agent has just handed the terminal to another program.

shepr-server/server/headless.rs and server/headless/endpoint_requests.rs call server/pane_input.rs dictate or interrupt synchronously. Their foreground_agent calls that blocking recognizer directly. A stale mount can therefore stop the server from servicing other panes and clients during the very check intended to refuse a changed target. The mux explicitly keeps filesystem probes off this loop in pane/process_probe.rs.

Use a bounded asynchronous probe with a final check of the original target and revision, or a conservative fast path that requires no filesystem resolution and refuses uncertain authorization. The ordinary background detector can still resolve aliases.

**Hygiene hunt, voice.**

- **Foreground probing happens on the server loop.** S/pane_input.rs foreground_agent calls platform foreground group helpers and shepr_detect::identify_agent_in_job synchronously. shepr-detect/src/lib.rs describes synchronous proc reads and the need for a blocking section. A missing group leader or inaccessible process causes paste only or interrupt refusal. A slow probe holds up unrelated panes. Hand in bounded observations, recheck generation and revision on return. Inject probes into dictate as interrupt already does. The test dictation_pastes_without_enter_even_before_the_dialog_state_tick separately checks detection, but a runtime without a foreground agent can short-circuit the actual submission branch.

## VOX-023 - A late phrase means different things in different phases

**Hygiene hunt, voice.**

- **Late phrase behavior depends on the location of a recording in the GUI.** G/listener.rs accepts a match against finishing but only handles cancel there, returning before interrupt, navigation and other actions. Against the same released control still in recording it can run them. V/listening.rs complete deliberately waits for matching checks. A second press can therefore change the meaning of the first check. Define one action-by-phase table, test identical late matches with and without a subsequent hold. Never reassign a target.

## VOX-024 - Listener overload looks like a cancellation

**Hygiene hunt, voice.**

- **Admission happens twice.** G/mod.rs can_start allows any new press behind an ending continuous recording. V/listening.rs command limits active plus finals to three, returning Finished(Cancelled) on overload, and push silently skips wake at capacity. The GUI treats refusal like intentional cancellation. Commands are drained only on a complete block, so rapid release before acceptance also disappears. Return a typed admission/refusal and show overload separately. Bound outstanding commands and test a stalled input and a fourth press.

## VOX-025 - An interrupt can be sent after its evidence changed

**Hygiene hunt, voice.**

- **Interrupt has a weaker last check.** S/headless/endpoint_requests.rs interrupt_agent drains events, checks focus and deduplicates state changes across clients. S/pane_input.rs interrupt compares the revision then calls apply_key after releasing the guard. A redraw can intervene during encoding or scroll reset. Unlike dictation there is no final guarded enqueue. Give mux a conditional key admission on the verified revision, refuse on change, and test a redraw between check and enqueue. Neither path can prove eventual processing by a child after queueing.

**Hygiene hunt, server-core.**

* Interrupt relies on last_agent_state_change_seq, which
  app/state/actions/events.rs record_agent_state_change_seq advances only
  on a change in presented state for sorting. A replaced job or new turn
  observed as Working throughout is indistinguishable if pane and agent
  kind stay the same. The interrupted map in headless/endpoint_requests.rs
  also suppresses a later operation under that sequence. In pane_input.rs
  interrupt checks the content revision then separately calls apply_key,
  which samples modes and resets scroll before enqueue. A PTY redraw can
  intervene, unlike the Enter path. Carry a runtime and work identity
  independent of presentation order, refuse uncertain identity and make
  the final revision check and key admission one mux operation. Test a
  same-kind replacement without an idle tick and a redraw at admission.
  Confidence medium on actual replacement timing. No screen-only check
  can prove process identity through PTY consumption.

## VOX-026 - Which agents and prompts take dictation is decided in several layers

**Hygiene hunt, voice.**

- **Prompt eligibility is split across presentation and detection.** shepr-gui/src/sidebar.rs builds queues from label strings claude/codex, prompt_agent excludes Blocked and stale, G/hold.rs samples that at finish, G/bar.rs recomputes it for display, S/pane_input.rs checks owner Idle/Working and screen_state != Blocked, and shepr-detect/src/manifest.rs agent_prompt_row implicitly supplies the supported agent set. GUI Unknown can present as Idle. The screen predicate also accepts Unknown/Skip if other evidence passes. I did not establish which unknown screens can also pass the row test. Express capabilities on typed agents and make the server evidence table exhaustive, with tests for missing/unknown, stale OSC, blocked, working and idle. Preserve separate release veto and authoritative server recheck. Derive the expected cursor column (currently 2) with the prompt row. The marker, space, dim hint and English "esc to interrupt" assumptions can silently downgrade to paste or refuse on changed or localized agents. Pin with captured fixtures when changing detection.

**Hygiene hunt, window.**

- **The speech affordance guesses queue support.** sidebar.rs Navigation::read sets queues by matching display labels "claude" and "codex", then prompt_agent checks non-stale and not Blocked. It has no empty-prompt or foreground evidence. docs/drive.md describes the owning server's stronger delivery checks. Use a typed agent capability or server-provided hint and make clear the hint is provisional. Test an agent-label change and missing prompt evidence. No claim that the GUI appends Enter itself.

**Hygiene hunt, server-core.**

* Agent UI knowledge crosses the detection boundary. pane_input.rs
  empty_agent_prompt fixes column 2 alongside shepr-detect/manifest.rs
  agent_prompt_row. interrupt independently searches the last 12 nonblank
  rows for the first substring " to interrupt" from the bottom and tests
  its preceding token. This can pick prose or a queued-message hint,
  separately from the Working evidence. Compare the structured patterns
  in shepr-detect/manifests/{claude,codex}.toml. The server also owns a
  second screen-only blocker pass when OSC is present. Return typed
  prompt, blocker and interrupt evidence from detection with the matched
  row and expected cursor position. Test captured controls, remapped
  keys, contradictory OSC and lookalike text. The actual installed UI
  was not inspected.

**Design hunt, voice.**

*Represent pane eligibility and the final queue decision separately (high)*

The read function in shepr-gui/src/sidebar.rs sets queues from a.agent.label() matching "claude" or "codex". prompt_agent checks that flag, freshness, destination and nonblocked presentation. GUI/hold.rs finish_voice freezes it as can_submit and GUI/bar.rs listening uses it for "Send". server/pane_input.rs dictate requires Idle or Working ownership, foreground agreement, current prompt evidence and no detected blocker. shepr-detect/src/manifest.rs agent_prompt_row independently selects Claude and Codex, then server empty_agent_prompt assumes column 2 for both. shepr-mux/src/pane/runtime/input.rs try_send_dictation gets Option<ContentRevision> and checks unchanged_prompt again under the terminal lock before admitting a single payload.

The supported composer set agrees today but depends on display labels in the GUI and typed variants in detection. Give shepr-agent a typed composer capability used by both, and return the expected input column with the row from detection. Keep interrupt key support separate even though check_interrupt currently lists the same two agents. A keyboard interrupt and a queueable composer can evolve independently.

The release veto and the server decision deliberately use different evidence. A client can forbid Enter, never authorize it. The bar can predict Send while the server sees a draft, foreground change or redraw. Express the former as PasteOnly or CheckForEnter, the latter as a server decision carrying a checked prompt revision or a typed paste reason. Couple the revision to the runtime that produced it. Let the mux report the actual queued disposition after the redraw check. A generic render revision alone says nothing about an empty prompt. Keep both native headless.rs single-event dispatch and observer headless/endpoint_requests.rs using the same dictate function. Consider taking the resolved ownership snapshot as one input instead of separately extracting effective_agent and state at each call.

## VOX-027 - The two dictation doors normalise and acknowledge differently

**Hygiene hunt, voice.**

- **Two transports spell admission.** S/headless.rs single-event dispatch and S/headless/endpoint_requests.rs observer input each extract owner agent/state and call dictate. The observer checks runtime generation and payload, desktop relies on the window destination and separate batch checks. G/mod.rs single_line spaces controls and whitespace, dictate drops controls, so "a\nb" becomes "a b" versus "ab" for direct wire input. A controls-only observer input returns Queued without a write. Mixed batches refuse only dictation. Use one validated single-line type and common server admission after transport checks. Test both callers including empty and mixed input.

**Hygiene hunt, server-core.**

* The two input doors also disagree on dictation shape and success.
  ShellPaneInput special-cases exactly one Dictation in headless.rs.
  Otherwise apply_client_pane_input_events applies neighboring events
  around an Other error, reported only to logs. observe_pane checks
  individual text lengths itself and calls dictate directly. dictate
  removes controls and returns success for blank text, which the observer
  calls Observation::Queued even if no bytes went to the PTY. Make a
  validated input sum type with standalone dictation, reject malformed
  batches before side effects and distinguish ignored from queued.
  Exercise mixed batches, blank input and boundary lengths on both doors.

**Design hunt, server-core.**

One concrete false acknowledgement is whitespace or control-only dictation.
shepr-web/fleet.rs::input accepts nonempty text within budget. dictate
strips controls and returns Ok with no change on a blank result.
observe_pane turns that into Queued. Distinguish ignored from queued.
The shell path also recognizes dictation only in a singleton slice.
apply_client_pane_input_event errors on it inside a batch while attempting
the other events. Make final dictation an alternative to a batch at the
protocol boundary and route both clients to the same owner-side decision.
Keep ordinary paste separate and retain all foreground and screen checks.

**Design hunt, voice.**

There is a smaller disagreement at the text boundary. GUI/mod.rs single_line joins controls and whitespace with spaces. server/pane_input.rs dictate deletes controls, so "a" followed by a newline and "b" becomes "ab" there. A controls-only nonempty observer input can become empty and return Ok(Unchanged), mapped to Observation::Queued although no bytes were queued. Use a checked nonempty single-line dictation value at ingress, with one normalization rule and an explicit empty rejection. Keep ordinary clipboard whitespace policy separate.

## VOX-028 - Voice threads have no owner for startup or death

**Hygiene hunt, voice.**

- **Worker startup and death lack a common owner.** G/worker.rs new, G/listener.rs configure and G/panel.rs try_phrase use thread::spawn which panics on spawn failure. The detached trial has no join owner. Failed Adopt sends and join failures disappear. If the listener thread panics the GUI retains its own events sender, so receiver closure cannot clear pending/run. Use fallible Builder spawn, a terminal status guard and acknowledged adoption. Test failure to spawn, dropped receiver and abnormal exit. In contrast V/listening.rs finish and V/phrases.rs Checks::submit use Builder but discard the cause.

## VOX-029 - Voice event queues are unbounded

**Hygiene hunt, voice.**

- **Unbounded real-time traffic.** G/listener.rs unbounded_channel carries one Event::Level per block even idle (50/s), ordered together with previews, actions and finals. Most levels are discarded at the window. Worker jobs and listening commands use unbounded std channels. G/names.rs refresh spawns a waiter and sends through shepr-gui/src/session.rs's unbounded action queue on route changes and starts. A stalled consumer can accumulate memory and stale actions. Move levels and previews to latest-value watches as in G/worker.rs, coalesce prompt refresh per route, bound reliable control and completion queues with explicit overload handling. Test paused consumers and ordering under saturation.

## VOX-030 - Recovered dictations are kept without limit and buttons act on the newest

**Hygiene hunt, voice.**

- **Recovery intentionally grows.** G/mod.rs recover retains every undismissed text and most distinct errors in saved for the lifetime of the window. Only consecutive identical empty failures collapse. This matches docs/drive.md but repeated unavailable destinations can retain unlimited private text. Make the policy explicit with a byte meter and refuse further capture at a chosen budget until the owner clears results. Test preservation and avoid silently evicting drafts. G/bar.rs Copy text and close act on the current last item at click while Copy error captures the rendered error. Risk of acting on a newer item than shown. Bind all three to the rendered result id.

## VOX-031 - Voice policy reads the clock directly

**Hygiene hunt, voice.**

- **Clock ownership.** V/pulse/connection.rs open_with/time_left, microphone.rs receive, phrases.rs decode_peak, G/hold.rs and G/names.rs query read Instant directly. The latter mixes wall elapsed monotonic time with GPUI timers. G/listener.rs interrupt starts its timer inside the spawned future, unlike names which starts at dispatch. CHECK_TIMEOUT starts after full phrase recognition and can only stop the retry, never the first peak pass. A hung check can hold up ordered finals. Keep actual socket clocks at IO edges, pass timestamps/deadlines into policy as input/gesture.rs already does. Extend brokkr.toml clock text rules to pure policy. Test queued time, first-pass expiry and cancellation with fake time. Real sleeps in microphone.rs tests and listening.rs replay_contention depend on scheduling. Use barriers for sequencing and keep real time only in explicit probes.

## VOX-032 - Shadowed sound-server settings can still fail

**Hygiene hunt, voice.**

- **Pulse fallback is eager.** V/pulse/discover.rs Server::discover reads PULSE_RUNTIME_PATH and XDG_RUNTIME_DIR even for explicit PULSE_SERVER, XDG_CONFIG_HOME and HOME even for explicit PULSE_COOKIE. shepr-core/src/env.rs rejects invalid UTF-8, padded paths and relative absolute-path variables before socket_paths/pulse_cookie_paths can ignore them. The helper test accepting relative XDG cookie roots cannot represent production. Empty Pulse values become unset, relative Pulse runtime is skipped, relative explicit cookie fails. Resolve a validated environment snapshot by precedence once, keep live source and file probing at open, and test the actual registry through IsolatedEnv with invalid shadowed variables.

## VOX-033 - Sound-server discovery drops the reason for each candidate

**Hygiene hunt, voice.**

- **Discovery assumptions and missing causes.** discover.rs looks in /etc/machine-id then /var/lib/dbus/machine-id, silently discards read/format failures and nonmatching tags, splits addresses on whitespace and assumes /run/user/<effective uid>/pulse/native then /run/pulse/native. A tagged address can yield a generic no-socket error. /run/user construction also lives in shepr-usage/src/agy/desktop.rs and shepr-web/src/deploy.rs. Share the conventional runtime path primitive in platform while keeping service-specific fallback order. Optional cookie failures are all swallowed, first readable 256-byte cookie wins, and Connection::open_with returns on the first connected socket even if login fails. No later cookie/socket is tried after refusal. Document the distinction, preserve bounded failure kinds per candidate without cookie or machine-id contents, test missing ID, malformed optional cookie and first-login refusal. The five-second setup budget cannot interrupt filesystem discovery before register.

## VOX-034 - The default microphone is a magic name and listing errors vanish

**Hygiene hunt, voice.**

- **Device identity.** G/devices.rs and V/microphone.rs encode system default as "default". V/pulse/device.rs accepts that literal as a named source. Such a selection silently opens the default. Use Default or Named(DeviceName) through storage and capture. G/bar.rs disambiguates duplicate descriptions by source, G/panel.rs Page::Devices shows just the label. Its detached scans can overwrite a newer scan, unlike the tracked menu task. devices::list returns only default on error so the menu says no other microphones were found. Share one generation-checked picker with explicit failed/empty states and duplicate-label tests.

**Design hunt, voice.**

*Preserve Pulse's device type at the GUI boundary (high)*

audio/pulse/device.rs has DeviceName, Target::Default or Named and Listed::Usable or Monitor. audio/microphone.rs capture_devices erases these to (String, String), GUI/devices.rs reconstructs source and label, GUI/preferences.rs persists a pair, and microphone::open interprets "default" as a sentinel. A source literally called "default" cannot be distinguished in that representation. I did not verify if a particular server exposes such a name. Connection::record returns the verified actual device, immediately discarded for a fallback bool. GUI/devices.rs list also turns discovery failure into a default-only list, so bar.rs can say no other microphones were found.

Expose a voice-level source choice and a resolved capture route with requested and actual source and fallback status. Keep label out of identity. Return a listing error to both pickers. Preserve the check of the actual route after enumeration. A server can choose a monitor or a source can disappear. Pulse's typed Sequence, Channel, Phase, verified Recording, deferred uncork audio and partial sample handling are good boundaries. I found no reason to replace that protocol implementation.

## VOX-035 - Voice preferences and model scans do blocking, unbounded IO

**Hygiene hunt, voice.**

- **Preference storage is doing synchronous filesystem work.** G/preferences.rs path resolves AppPaths and creates the GUI directory even on reads, read loads entire files, discards parse causes and conflates missing paths with missing files. Speech rows have no count or text limit on disk and listener::phrases scans pairs, repeatedly normalizing strings. G/panel.rs speech_panel scans the model directories on the GUI thread, repeats metadata, silently drops non-UTF-8 names and metadata failures, and can retain old lists on partial failure. Pass a resolved GUI root, separate reading from creation, bound bytes/rows before expensive validation and publish a complete asynchronous scan with errors. Test bad JSON, excess rows, disappearance and unreadable directories.

## VOX-036 - Model names, sizes and digests have several catalogs

**Hygiene hunt, voice.**

- **Model data has multiple catalogs.** reference/voice/install.py MODELS repeats the six size/digest pairs in V/lib.rs load_paths and V/models.rs check_stt/Wake::load. They agree by inspection. The bundled classifier digest is installer-only by design. Default filenames also occur in Voice::load, G/listener.rs Choices::load, G/panel.rs model/scan and G/worker.rs load. The panel repeats front-end filenames while V/models.rs uses roest constants. GUI worker::root and shepr-web/src/audio.rs Models::load compute the same rost/models suffix. Use a checked-in manifest consumed by the standalone Python installer and Rust, derive display names, default paths and pins, and check roest constants in a build test. Keep user classifiers distinct. Model verification opens a file and the parser reopens by path, so a concurrent replacement can defeat the verified-file assumption. Where supported pass verified bytes or an open handle and test replacement.

**Design hunt, voice.**

The model inventory is distributed across repository reference/voice/install.py MODELS and defaults, audio/models.rs check_stt and Wake::load, audio/lib.rs Voice::load and load_paths, GUI/worker.rs root and load, GUI/listener.rs Choices::load and GUI/panel.rs scan and model. The shared pins appear consistent. The installer pins the example wake classifier while runtime deliberately accepts other classifiers. Keep that distinction and support renamed STT files. Put canonical names, roles, default selections, sizes, digests and download metadata in one packaged data source consumed by Python and embedded by Rust. Keep consent and publication in the installer. The two verifications are necessary at different times.

## VOX-037 - The voice installer assumes a different host contract from the engine

**Hygiene hunt, voice.**

- **Installer host contract.** reference/voice/install.py writes into the shared rost config model tree with explicit consent. Path.home can use the account database without HOME where Rust xdg_config_home_with refuses, and Python can accept paths rejected by the Rust UTF-8/whitespace policy. install assumes hard links, follows existing paths and opens them before checking regular files. A FIFO can stall even before consent. urlopen's 60 second timeout is per blocking operation, with no total deadline. Check common path fixtures across Python/Rust, require regular inputs and report unsupported publication clearly. Keep temporary files beside the destination for no-overwrite publication. I found no incidental production writes into build output, other caches or ignored scratch directories. The shared model installation is intentional.

## VOX-038 - Voice probes depend on the owner's private fixtures

**Hygiene hunt, voice.**

- **Local test layout.** V/models.rs survey_models and V/listening.rs replay helpers assume a sibling checkout spelled r + U+00F8 + st. V/tests.rs and listening.rs read .reports/voice, and those files plus V/pulse/tests.rs open_to_first_samples use research/rost/brokkr.d/speech. These ignored tests fail without the owner's separate fixtures even with the documented installation, and filtered brokkr test includes ignored tests. missing_models_name_the_file assumes /nonexistent/voice is absent. Use an explicit owner-supplied read-only fixture manifest for probes and ScratchDir for missing paths. Check fixture dependencies statically. The 320-sample replay chunk and timing label also duplicate BLOCK.

## VOX-039 - Voice errors can expose local names and run long

**Hygiene hunt, voice.**

- **Privacy and size.** Pulse login formats full socket and tried cookie paths, open_with joins every failure, device and dispatch errors interpolate sound-server names or descriptions, worker::failure records the selected source and entire chain. These can expose usernames or personal device names and produce very long logs. No raw cookie, audio, draft or transcript logging found in the reviewed production calls. V/lib.rs final_text classifies decoder failures and P Debug prints only IDs, both good patterns. Limit structured fields, keep actionable local details in explicit diagnostics, and test sentinel paths, labels, decoder errors and text for redaction. Ignored replay timing eprintln calls are test-only.

## VOX-040 - Name lookup deadlines do not compose

**Hygiene hunt, voice.**

- **Lookup deadlines do not compose.** shepr-gui/src/limits.rs NAME_WAIT is 400 ms, VOICE_REPLY_WAIT is 3 s for both index and interrupt. shepr-server/src/limits.rs NAME_LOOKUP_TIMEOUT is independently 3 s. shepr-git/src/limits.rs GIT_COMMAND_TIMEOUT alone is 5 s and listing can run two probes. Both shepr-web/src/assets/app.js and fleet.js use 1000 ms for correction. Late cold work can still warm the cache, but expensive match work may continue long after fallback. Define distinct refresh, final, launch and interrupt budgets, transmit remaining work budget where relevant, use one browser helper, and test delayed queueing and useful late cache fill. No need to force phone and desktop UX waits equal.

## VOX-041 - Cached names can describe another directory

**Hygiene hunt, voice.**

- **Cache identities disagree.** G/names.rs keys prompts by WindowTarget and pane or host, with eight entries and no expiry. sync_prompt refreshes on route change and begin_voice refreshes after a wake has already used the prompt. N keys pane indexes by cwd, with 15 s refresh age and 600 s match age. A cd within one pane can use another project's vocabulary and a later correction can consult a different directory from the press. Index::answer rechecks only path existence, not type, uniqueness after additions or changed project metadata. Risk of stale correction even when transport identity is valid. Include a cwd/index generation in prompt and final evidence, refuse stale edits, and test cd, added duplicate basename and file-to-directory replacement. Cache insertion clears all eight entries even for refreshing an existing key. Replace in place and evict one key at capacity. Request time is used as insertion time even after queueing. Test delayed loads with injected time.

## VOX-042 - The names protocol carries an inventory nobody reads

**Hygiene hunt, voice.**

- **Protocol carries an unused catalog.** Repository consumers of Operation::Index reduce to G/names.rs refresh requesting offset zero and query reading vocabulary only. shepr-web/src/fleet.rs sends Match only. N Index::answer still clones up to 256 entries, next, host, project and unknown, including paths, deployment targets, profile comments, harness settings and checkouts. N/matching.rs skips Deployment aliases and vocabulary, and only path changed status affects matching from Details. Both clients ignore Candidate explanations, generated and sorted even on ordinary finals. GUI correction does use spans, and tests inspect candidate counts. Remove unused pagination, metadata and candidate lists from P, keep compact local matching entries and optional test evidence. Enforce with consumer searches, a codec size test and layer rules keeping catalog details server-side. This also removes the separate five-harness inventory in N profiles.

**Design hunt, voice.**

*Split names into a private index, a vocabulary and an edit plan (high)*

shepr-protocol/src/names.rs exposes paginated Index entries with project paths, checkouts, deployments, harness options, profile comments, observations, host, unknown strings and next offset. The only production Index request I found is GUI/names.rs refresh, always offset zero for 160 vocabulary bytes. query retains only vocabulary. shepr-web/src/fleet.rs requests Match only. server/headless/names.rs Index::answer clones up to 256 entries per refresh and shepr-client/src/endpoint/hub.rs clones the reply again. The server builds protocol Entry and Details as its own index storage. Entry.kind can contradict details, Profile.local duplicates project presence, and the server constructs Deployment entries that matching::aliases and vocabulary skip. Candidate.reason is formatted prose for data neither client uses.

Remove the inventory interface from this path. Give the server private indexed names containing spelling, project and a single classification with just the ranking facts required. Keep aliases and their entries in one immutable index so resolve cannot take a length map built for a different slice. Replace Index with a bounded vocabulary request. Remove unused details, pagination and candidate explanations from the wire unless another actual consumer is found. A local diagnostic can keep typed ranking evidence. Keep query ids opaque, with a NameRequestId distinct from shepr-gui/src/session.rs interrupt ids and endpoint RequestId. Preserve redacted Debug.

## VOX-043 - Name matching work is not bounded by its source limits

**Hygiene hunt, voice.**

- **Bounds do not cover derived work.** shepr-git/src/names.rs limits non-Git walk to 50000 entries, Git to runner output caps (8 MiB per stream). N Index::load generates all folder prefixes, matching::aliases allocates folded keys for every path suffix and possible stem, and resolve collects and sorts every hit with a reason string before taking NAME_CANDIDATES. Deep trees and many equal basenames can greatly amplify bounded source data. Eight cached indexes bound count only. Account bytes, alias count, depth and work, track best rank plus ties incrementally and return unavailable on exhaustion. Test a deep tree and dense collisions without accepting a false unique winner.

## VOX-044 - Clients accept corrections under different checks

**Hygiene hunt, voice.**

- **Client acceptance diverges.** G/names.rs correction checks original, UTF-8 ranges, reconstructed text and one-line form. shepr-web/src/fleet.rs forwards Match.text by id alone. GUI reconstruction also permits an empty source span with a replacement if it reconstructs exactly. No evidence the current server emits such spans. Put validation next to P ResultData with shared fixtures for both consumers. Preserve GUI ordered drain and original fallback. The server's offset casts with expect are protected by the original-length bound.

**Design hunt, voice.**

Match currently returns original, rewritten text and spans. server/headless/names/matching.rs resolve builds the rewritten string. GUI/names.rs correction reconstructs it from original byte ranges and rejects mismatches, empty or noncanonical text, invalid UTF-8 boundaries and overlaps. shepr-web/src/fleet.rs forwards text by id alone. The JS deliver functions check view or Master state, but lack the original and spans for the same validation. These clients disagree about what makes an answer usable. For instance a replacement containing consecutive spaces fails the desktop canonical form check. shepr-git/src/names.rs filters controls, not repeated spaces.

Have one checked edit applicator in the shared protocol or client library. Send accepted edits against the exact original and request identity. Keep the caller's original until application, verify identity and ordered nonempty ranges against it, and derive text and undo hints once. Keep ambiguity on the server. A malformed, stale or missing answer leaves words as heard. Preserve the live route recheck in GUI/names.rs drain_matches and each client's deadline. They address target changes and latency, separate from edit validity.

## VOX-045 - The common-word table has no build check

**Hygiene hunt, voice.**

- **Generated common words.** N/common.rs is a large prefix-coded byte string. NOTICE-frequency-words.txt pins upstream lists and describes the recipe, matching::common decodes into a process-global OnceLock with truncate and UTF-8 expect. This is trusted embedded input. No operator-triggered panic established here. Add a build check for prefix bounds, valid boundaries, normalized ordering and deterministic count/digest, and keep a reproducible local encoder with the recipe. I did not regenerate it.

## VOX-046 - A failed voice save is easy to miss

**Hygiene hunt, voice.**

- **Names and save errors.** G/listener.rs remember sets enabled even when saving fails. G/panel.rs clears listener.error on unrelated actions, and G/mod.rs remember_voice clears settings problems by filename substring. A failed Off save can lead to automatic listening next launch with only a transient warning. Preserve separate requested, running and persisted state with durable in-window errors keyed by preference until successful save. Test a failing publisher followed by unrelated navigation.

## VOX-047 - Voice preferences are keyed by repeated strings and labels

**Hygiene hunt, voice.**

- **Storage keys and labels.** G/preferences.rs and mod.rs repeat microphone.json, dictation-language, English and Norwegian, listener.rs repeats speech.json and listening, names.rs repeats names.json. Language bool-to-engine mapping repeats in Choices::language and begin_voice. G/panel.rs speech_button derives switch position from label == "On". Give each preference a typed key, codec and default, keep labels independent, and round-trip all choices. Brokkr's numeric-constant and environment rules do not catch these strings.

## VOX-048 - Phrase actions and scopes are tuples and string prefixes

**Hygiene hunt, voice.**

- **Phrase policy.** G/listener.rs Row encodes scope as usize with WHEN, parallel Scope array, panel defaults 1/2 and event checks 1/2. String actions are filtered by LOCAL/TRANSCRIPT, tested again at dispatch, and interrupt identity inferred by starts_with. G/listener.rs phrases and V/phrases.rs Monitor::new both check pairwise repetitions. Phrase::new copies the cleanup vocabulary and short-bracket rule from the pinned roest version. Use typed scope/action records and one validated phrase set for loading, editing, trials and listening. Keep a release check against roest cleanup for the unavoidable external boundary. Test safe action enumeration and repetitions. G/panel.rs defaults a manually typed first "stopp" to interrupt too, despite docs/config.md assigning this special default to the Add stopp button. Carry the creation intent explicitly.

**Design hunt, voice.**

The action and condition decisions also have several owners.

- GUI/listener.rs Row is (u64, String, usize, String). WHEN, phrases, GUI/panel.rs Item::When and Item::Save and listener_event encode scope by position or literal 1 and 2. audio/phrases.rs Scope::active answers the basic scope question again. Capture and execution both need checks, using the same predicate plus live execution constraints.
- shepr-gui/src/input/commands.rs LOCAL and TRANSCRIPT already own voice eligibility. GUI/listener.rs actions adds cancel and send, phrases checks membership, listener_event repeats the table lookup, classifies interrupts by string prefix and passes a string to local_command. Work::available and interrupt_work independently select Master versus agent. Their current explicit and combined choices agree, including no fallback to hidden Master. Work::available("") is also used for any busy work. The table flags are a good allowlist. The prefix and wildcard routing would silently classify a new action.
- Replace the tuple with a stable PhraseId, source spelling, Scope and SpokenAction parsed at the preference boundary. Keep the allowable window commands in the command registry and use a closed interrupt selector with one resolve(work) returning the pinned target or an unavailable reason. Dispatch that target directly. Keep a private trial reply incapable of invoking the action dispatcher.

## VOX-049 - Repeated phrases can match two entries

**Design hunt, voice.**

*Compile the accepted phrase language once (high)*

GUI/listener.rs phrases and audio/phrases.rs Monitor::new both reject duplicate ids and phrases where one matches the other. They agree and both miss overlapping repetitions. Phrase::accepts permits one through four copies. "go go" and "go go go" pass the pairwise test. Six occurrences match both, as three copies of the first or two of the second. Monitor::check takes the first active match. Changing row order can select a different action. Existing tests cover a simple doubled phrase.

Have audio construct a validated PhraseSet by inserting all four normalized forms per phrase into a lookup keyed by accepted utterance. Reject collisions, preserving the current across-scope uniqueness rule. Use it for preference load, editing, monitor construction and trial classification. A trial currently runs full dictation and Phrase::matches, while live monitoring uses segmentation, Cleaner and a special busy "stopp" peak pass. A trial match demonstrates a text match only. Either describe that limit or replay the live classifier privately with a selected context and no action sink.

## VOX-050 - Phrase detector geometry is inline and can go out of step

**Hygiene hunt, voice.**

- **Tuning hazards.** V/phrases.rs Segment::push and Monitor::release each require three speech frames and HISTORY. Monitor::peak hard-codes 21 and 10 while isolated_word indexes using PEAK and SPAN. A change to just one can move the filter or cause an out-of-range slice. Room history 1875, offsets 32/124, percentile 9/10, power window 6, thresholds 2.5/50/0.001, shoulder ratios, repetition count 4 and focus sample constants 1360/400/2560/800/1280 are inline. Derive windows from SAMPLE_RATE, FRAME_SAMPLES and one documented detector policy, assert geometric invariants at compile time and test exact onset, pause, release and peak boundaries. No need to expose all of them as user config.

## VOX-051 - Unrelated voice limits borrow each other

**Hygiene hunt, voice.**

- **Other accidental coupling.** G/meter.rs repeats 96 for type, initialization and drawing, G/worker.rs smooths with 6 and 0.82. G/panel.rs speech_text borrows FONT_QUERY (128) for phrases, triggers and word search, G/mod.rs notify_briefly uses SHOT_NOTICE / 2. Sensitivity starts at 50, clamps and validates 1..100 separately and divides by 100 in panel and listener. V/models.rs classifier has an inline 16 MiB cap. Give unrelated budgets separate names and units in limits.rs, derive meter geometry from its array and centralize calibrated cutoff validation including sidecar precedence. Test cutoffs and clipping. Existing brokkr.toml rules catch numeric const definitions and selected duration/capacity expressions, leaving inline arithmetic untouched.

## VOX-052 - Voice labels and guides disagree about what will happen

**Hygiene hunt, voice.**

- **Presentation drift.** G/mod.rs Target::label always calls a live pane Paste. G/bar.rs listening separately chooses Send or Paste, while G/panel.rs listen_indicator uses Target::label for wake. docs/clipboard.md says pane dictation never presses Enter, contrary to docs/drive.md and dictate. docs/drive.md calls the button Copy status or Copy err, G/bar.rs and docs/layout.md use Copy error. docs/config.md lists toggle_speech twice. docs/layout.md promises rechecking the source each recording, but continuous mode reuses one stream until setup changes. reference/voice describes a lock beside speech.json correctly but its blanket instruction to keep final text for Copy needs the local-submission exception in docs/drive.md. Share one intent formatter, add a duplicate shortcut-row check and assert UI labels in window fixtures. Prose meaning still needs review.

## VOX-053 - Recording state is spread over shared slots and parallel lists

**Design hunt, voice.**

*Replace the shared text slot and parallel lists with recording state (high)*

GUI/mod.rs Dictation owns recording, finishing, names.pending, text, saved and scroll. Recording has held, wake, hidden, ending, cancelled, can_submit, interrupted_jump, master_key and hold_key. A revoked pane is Pane(None, label), a Master draft is a tuple with a missing revision, and route is separately mutable. inactive, dialog_changed, interrupted, leave_pane, cancel, dismiss, idle, busy_for_jump and owner_input all need different knowledge of which collections contain live work. Some differences are intentional, such as retaining wake on deactivation.

The cost is visible in three paths.

- begin_voice moves an ending recording to finishing and clears the only preview. GUI/listener.rs temporarily takes the new draft to complete an earlier recording. GUI/names.rs drain_matches swaps it out again to deliver a correction. An earlier failure cannot recover its own preview this way.
- GUI/worker.rs remembers the last nonempty preview on failure and complete_voice can keep it for review. audio/listening.rs complete collapses failed jobs to DictationFailed. GUI/listener.rs turns the current failure into Cancelled, clearing even a displayed preview, or only shows a notice for an earlier failure. stop_listener clears text and interrupts pending work on a stream fault. Genuine cancellation, silence, incomplete recognition and a lost stream need different dispositions. No failed preview should become sendable.
- GUI/mod.rs begin_voice checks awaiting_restore and calls route. GUI/hold.rs Edge::Retarget recomputes a destination, assigns nav.name_route directly and skips those checks, including the enabled check. It cannot change the decoder prompt already supplied. The normal match_names recheck limits the consequences. The short Shift retarget window in input/gesture.rs is intentional. Both paths should use the same target constructor.

Use a GUI-owned coordinator with a recording identity, input origin (wake, modifier gesture, bound key, latched or toggle), pinned destination, preview and phase. Model release as a transition that freezes the client veto. Keep cancellation terminal. Move a completed recording into a FIFO of pending deliveries with its own original, correction status and recovery outcome. Pass text by value into delivery. Keep visual state such as the meter only for visible capture. Preserve the existing Arc identity or use a typed id, and distinguish a listener lifetime from a recording control. Avoid minting a fake query id of zero for a skipped correction.

Use a pure event reducer with effects for worker commands, name requests, dispatch and notices. Test the cross product that the current local tests miss, especially release A, start B, late cancel A, failed B, out-of-order names replies, dialog transitions and owner input during finalization. Keep the audio FIFO in Listening::complete and the GUI FIFO for network replies. They order different operations.

## VOX-054 - Interrupt answers can contradict themselves

**Design hunt, voice.**

For interrupts, headless/endpoint_requests.rs interrupt_agent, pane_input.rs check_interrupt and interrupt return static prose for changed work, duplicate interrupt, missing hint, foreground change and queue failure. shepr-protocol/src/command.rs InterruptReply permits sent with a refusal reason or failure without one. shepr-gui/src/session.rs synthesizes a refusal and GUI/listener.rs adds unknown on timeout. Replace the pair with Queued or Refused(reason), leaving unknown delivery to the transport. Preserve server-side once-per-sequence tracking and the explicit no-retry behavior.

# How each report spells its paths

**Defect hunt, agents-host.**

Static review only. I read the supplied brief, the relevant contracts, source and test fixtures. I did not build, run tests, start agents, inspect live screens or contact services. Examples below are source traces and proposed regression cases. Paths under a crate start at its src directory. I excluded drive project resolution.

**Defect hunt, panes-persist.**

Static review only. I followed the launch, input, observation, exit and save paths across crate boundaries and checked the local serde_json source pinned by Cargo.lock. I did not build, run tests, exercise a server, reproduce scheduler timings or inject filesystem faults. The sequences below are proposed regression cases. Paths below shepr-server, shepr-pty and shepr-mux are relative to each crate's src directory.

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

**Defect hunt, terminal.**

Static review only. I followed the Rust paths into the pinned
alacritty_terminal 0.26.0 and vte 0.15.0 sources and across the pane and
client boundaries. I did not build, run tests, start a terminal session or
query a host. The examples below are proposed regression cases derived from
the code, not observed runs. CSI stands for ESC followed by [.

**Defect hunt, tui-shell.**

Static review only. Paths beginning with shell/ and client_loop/ are under
crates/shepr-client/src/. I traced the relevant producer and consumer code
and read test cases. I did not build, run tests, start a client, measure
timing or exercise a real terminal, display server or SSH connection.
Confidence describes the code path, not how often the condition occurs.

**Defect hunt, voice.**

Static review only. I followed the capture, listener, GUI, Master, name and pane input paths, including the shared server gate used by observer input. I did not build, run tests, use a microphone, contact services or measure timing. Examples below are code traces and suggested regression cases. GUI paths are relative to crates/shepr-gui/src, engine paths to crates/shepr-voice/src and server paths to crates/shepr-server/src.

**Hygiene hunt, voice.**

Static review only. I traced desktop capture, recognition, settings, actions, correction and delivery, including the shared boundaries with Master, pane input and web. I read the voice reference and installer, relevant manual sections, repository rules and existing checks. I did not run builds, tests, the installer, hardware, a window, models or servers. I did not inspect local model data, the external roest implementation, real agent screens or deployment environments. I sampled tests and the generated dictionary rather than auditing the corpus or licenses. No live failures are claimed.

Paths below are relative to crates unless otherwise specified. V means shepr-voice/src, G means shepr-gui/src/voice, S means shepr-server/src/server, N means S/headless/names.rs and its names/ directory, P means shepr-protocol/src/names.rs. Confidence is high for code and literal comparisons. "Risk" marks an inferred outcome dependent on scheduling, input or host conditions, with medium confidence unless stated otherwise. Each item includes a way to enforce the change.

**Design hunt, voice.**

I would rewrite the window's recording and delivery coordinator. Keep the Pulse client, streaming transcription, ordered final jobs and server prompt checks. The biggest gains come from giving each recording its own destination, text and disposition throughout its life, giving microphone ownership to the component that opens it, and separating correction from inventory and authorization.

This is a static review. Paths below are relative to crates/ unless otherwise indicated. GUI means shepr-gui/src/voice, audio means shepr-voice/src, server means shepr-server/src/server. I followed the shared names and pane input contracts into other clients. I did not assess phone capture, run tests, load models, contact a sound server or exercise a live window. High confidence means the path or representation is visible in the source. Timing examples are possible interleavings, not observations of frequency.

**Defect hunt, web-chat.**

Static review only. I read the web service and embedded client, shared chat
parser, relevant user and implementation contracts, and the browser scenarios.
I followed the wire types into the client observer, pane input, drive reports,
Master page and command handling, native renderer and voice session boundary.
I did not run a build, test, browser, service, microphone or model, or contact
another host. The sequences below are deductions from the code. Paths like
assets/app.js and fleet.rs are relative to crates/shepr-web/src.

**Defect hunt, window.**

Static review only. I did not build, run tests, start a window, contact a server or exercise a compositor. The examples below are traces through the code, not observations from live runs. Paths are relative to crates/shepr-gui/src unless qualified. Confidence is high unless noted.

**Hygiene hunt, window.**

Static review of the native window, its layout worker, the example layouts and the layout guide. Paths below start at crates/shepr-gui/src unless qualified. Other crate names refer to crates/<name>/src. I followed shared contracts into client, server, platform, config, API, paths, web and the CLI. I looked at the preference helper used by Settings across the voice boundary. I did not audit dictation or the shared endpoint loop themselves.

These are independent findings in traversal order. Confidence is high about the source behavior unless marked conditional. Examples of failure sequences are reasoned from the code. I did not build, run tests, open a window, contact servers, inspect host settings or check the installed GPUI, SSH, Claude or filesystem behavior. Checks below are proposals. Existing tests named below were read only.

# What the hunters would keep, and what they did not check

**Defect hunt, voice.**

I found no independent discrepancy between reference/voice/install.py and the engine's size and digest constants for the three speech models, Silero and the shared wake networks. The installer-only bundled classifier digest matches the documented policy. I found no direct path from a private trial reply to normal delivery, no automatic fallback to another interrupt target in the server refusal path, and no separate failure in the protocol span reconstruction checks. I did not verify download availability, model accuracy, real Pulse server behavior, live agent screen layouts or GPUI event scheduling. Phone recording was outside this review.

**Hygiene hunt, voice.**

V/pulse/wire.rs uses one command mapping in both directions, bounded frame length, offset and flag checks. V/pulse.rs similarly centralizes refusal codes. The independent raw protocol fixtures are justified by the external Pulse boundary. Keep byte fixtures and captured source-list tests. I found no separate monitor-selection bypass in device.rs or record.rs, no lock held over socket shutdown in interrupt.rs, and no trial text event sent through the normal completion path. The server's ordinary paste path has no automatic Enter, and the mux queues bracketed dictation and its optional Enter together. I found no independent reason to change those structures.

**Design hunt, voice.**

- Keep audio/lib.rs final_text rejecting any failed piece and after_join checking cancellation again. Keep audio/listening.rs reserving final capacity, continuing capture during finalization and waiting for relevant phrase checks. These are distinct protections.
- Keep painted and current destination agreement, Master::speech_target at both press and delivery, and server foreground, blocker and revision checks. Rechecking changing evidence is necessary. The same applies to validating the actual Pulse route after a remembered choice was resolved.
- Keep the concrete Pulse fixture tests and the existing tests for cancellation during join, incomplete pieces, prompt hints versus drafts and redraw revocation. Add deterministic coordinator traces with fake clocks and effects. The existing audio/listening.rs replay tests exercise the audio component with model fixtures. They cannot prove what the GUI does with delayed events, which is where I would start.
- Prioritize the lease, wake snapshot, recovery through dispatch and phrase invalidation. Then shrink the names protocol and move model and preference decisions to their owners. No change to the two config files, status output or user-facing CLI is needed.
