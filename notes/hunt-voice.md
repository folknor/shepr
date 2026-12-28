# Desktop voice defect hunt

Static review only. I followed the capture, listener, GUI, Master, name and pane input paths, including the shared server gate used by observer input. I did not build, run tests, use a microphone, contact services or measure timing. Examples below are code traces and suggested regression cases. GUI paths are relative to crates/shepr-gui/src, engine paths to crates/shepr-voice/src and server paths to crates/shepr-server/src.

## Actions and delivery

### 1. A name match can manufacture a Master approval

High confidence. docs/drive.md limits a spoken decision to standalone yes, ja, no or nei. Give speilegg a directory named yes under Programs. With the last page of an approval visible and the draft empty, dictate "project yes". No recognition error is needed.

- server/headless/names.rs loads the host's projects. In names/matching.rs, resolve accepts an exact match after a trigger even for a common word. Its replacement span includes the trigger. The result is "yes".
- voice/names.rs drain_matches validates that edit and passes both versions to deliver_voice. master/mod.rs speech_with_original uses the original only to construct an undo step. The first insert binds the draft to the painted decision in master/editor.rs replace. Replacing the words preserves that binding.
- send_at runs decision on the corrected draft and can send Decide(true). The revision checks all succeed. The same problem applies to "project continue" with a project named continue and an expired session. That can release an order waiting on the server.

Parse decisions and session choices exclusively from the uncorrected final. Keep name edits outside both control paths. Test both directions, including a valid answer that a correction would change.

### 2. Speech captured in Settings can run a command after Settings closes

High confidence in the state transition. docs/config.md says Settings pauses wake and phrases. settings/panel.rs open_settings calls voice.interrupted, which cancels known recordings. It sends no pause to Listening. In listening.rs push still segments room audio, submits checks and detects wake edges. voice/listener.rs checks settings.open only when handling the resulting event.

Configure an Always phrase for Toggle Master. Speak it in Settings outside a trial, wait for the segment to close and leave before Whisper returns. With unchanged busy state, the result has the current run id and no recording, and passes every check. It toggles Master. A queued Wake can also be accepted after closing. Conversely, a rejected wake in Settings briefly occupies the capture slot and can cause a Try to be refused. An accepted Try itself uses a private result channel. I found no direct forwarding of its transcript.

Give pause/resume a generation that invalidates queued events, check jobs and partially accumulated segments. Allow only private capture while paused. Include the case where a new setup reaches Ready inside Settings.

### 3. The wake destination is selected after the wake edge

High confidence in the race, frequency unknown. docs/config.md promises the destination at the time the word is heard. Listening::start uses the worker's prompt and emits Event::Wake(control) on an unbounded channel. No target or display generation accompanies that event. In voice/listener.rs the GUI later calls begin_voice, which reads the then-current pane or Master revision.

Delay consumption of the wake event while switching from pane A to B and painting B. The worker may already be recording with A's vocabulary. B passes the painted and live checks, is pinned and can receive the final. Similarly, an approval painted after the wake can become eligible. Rechecking B at delivery cannot detect this. Pair a wake with the exact destination snapshot and prompt generation available at the edge. Refuse automatic delivery on disagreement.

### 4. A change of unrelated work can discard a spoken Cancel and release the final

High confidence. The declared While dictating scope depends on recording identity. In voice/listener.rs Work includes the entire ClientShellAgent, including terminal titles, plus the Master working revision. listen_events sends Busy(false) then Busy(true) even for a title change while work continues. In listening.rs Command::Busy calls Monitor::reset. In phrases.rs that calls checks.invalidate(true), stopping every running check and clearing the waiting slot regardless of scope.

Release a hold with a Dictating cancellation phrase under decode. Have a background Master turn end before that check completes. The change to Busy(false) removes the check from Checks::pending, even if the decoder has already returned the matching id but poll has not collected it. Listening::complete can now publish the text and the GUI can submit it. No skipped-check warning is set. This also clears partial segments. Preserve checks for unchanged scopes and controls. Bind interrupt eligibility to the actual work identity separately from phrase decoding.

### 5. Escape can leave an older dictation able to send

High confidence. docs/drive.md promises Escape even while finishing. With continuous listening, release A, start B before A finishes, then tap out of B with a quick Alt release or chord. begin_voice moved A into finishing. hold.rs abandon_hold removes B. A is now the sole outstanding recording. Dictation::idle, dismiss, cancel and voice/bar.rs dictation_feedback all overlook finishing. Escape can go to the pane while the listener_event branch for earlier finals still accepts A and calls complete_voice. The same state occurs if the newer hold is abandoned while A is decoding.

Track the latest uncancelled outstanding operation across capture, final decode and name matching. Show it and cancel that control on Escape. Also check the name wait. The bar disappears once the recording is moved to names.pending, and dismiss clears the entire queue, including unrelated finals. With a menu or usage detail open, voice_key can bypass cancellation of that wait entirely.

### 6. Login Escape can be followed by a Master send

High confidence in dispatch. docs/config.md says login dialogs own input and also promises Escape cancels wake dictation. main.rs content returns dialog before installing with_voice. login.rs consumes Escape to reject the login. voice/mod.rs dialog_changed deliberately preserves a wake to an idle Master, and deliver_voice allows it even during the dialog. Thus pressing Escape during that wake can dismiss the login and still send speech. Resolve the conflicting controls explicitly. A cancel gesture while a wake is live must revoke delivery, including the name wait.

### 7. Pending PTY input does not revoke the empty-prompt evidence

High confidence in the ordering, timing dependent in use. docs/drive.md says existing text leaves Enter to the owner. In server/pane_input.rs dictate and shepr-mux/src/pane/runtime/input.rs try_send_dictation the evidence is a screen revision. unchanged_prompt tests only content revision and synchronized output. Enqueuing user input does not change either.

Start from an empty recognized prompt. Queue ordinary text or a paste from either client, then deliver dictation before the child redraws. The same screen passes the check. The PTY receives the earlier draft followed by speech and Enter, submitting both. This can also happen with a slow child and a backlog. One queue slot for speech plus Enter only prevents interleaving within that write. Track input that invalidates prompt evidence across all producers and require fresh evidence before allowing Enter again. Test with the PTY consumer held back.

### 8. An empty first line and blank second line can hide a Codex draft

High confidence in the predicate, medium confidence in live occurrence. shepr-detect/src/manifest.rs agent_prompt_row for Codex inspects only the next line after the marker. Try a screen with the Codex composer marker, a blank line, then "  keep this draft", with the cursor at column 2 on the marker line. No later block marker is present. current_codex_prompt_start accepts it and shepr-vt/src/read.rs blank_or_faint_cursor_row reads only the cursor row. Given an eligible foreground Codex and idle owner, dictate requires only that screen_state is not Blocked. It can append Enter. The existing test covers an immediately adjacent continuation. Verify against a live multiline composer with two leading newlines and require evidence for the full composer extent.

### 9. A paste-only dictation can be routed to a newly opened editor

High confidence in the routing distinction. voice/mod.rs deliver_voice converts a pane final to WindowInput::Paste when can_submit is false. shepr-client/src/shell/window.rs checks the target, restore card and pane on dispatch, but only the Dictation branch checks terminal mode and absence of overlays. Paste goes through ordinary raw paste routing. A rename or other text overlay opened after the last GUI snapshot but before dispatch can still have the same focused pane. shell/input/mod.rs route_committed_text will insert into the overlay. This breaks the pinned pane contract even without Enter. Preserve the dictation identity with a separate submit permission through the session check. A local rejection currently has no way to return the words for Copy.

## Capture and worker ownership

### 10. The microphone lease covers only continuous listening

High confidence. AGENTS.md says one window at a time holds the microphone. voice/listener.rs configure takes listener.lock only when on. A second window denied that lock still has listener.active() false. Its begin_voice uses Worker::start and its panel.rs try_phrase opens a standalone Voice::record. Neither takes the lease. Both windows can process the same speech, including the first window's background commands during a private trial in the second. Two standalone captures can also overlap. The narrower continuous-only guarantee in reference/voice/README.md is implemented. Apply the same ownership rule to every actual capture, preserving same-window handover.

### 11. Setup can replace a good run before processing a known stream failure

High confidence. pulse/dispatch.rs Phase::defer queues moves, kills, suspensions and overflow during create, verification and uncork. pulse/connection.rs next does not drain pending during setup. pulse/record.rs record returns after the uncork reply. Listening::run publishes Ready before receive encounters the deferred failure.

Send a move for the created channel while its source is being verified, followed by a successful uncork reply. The GUI processes Ready first, adopts and persists the candidate and drops the good run. Failed then shuts down the new one. This violates the failed-candidate guarantee in reference/voice/README.md. Check all already-deferred notifications for that channel before publishing readiness, retaining valid early audio in order. The existing Pulse tests exercise errors on subsequent reads, which is too late for handover.

### 12. Release can miss an already buffered loss notification

High confidence in the read sequence. The same reference says a gap or overflow invalidates the press. For standalone capture let one socket read contain an audio packet followed by Overflow. Recording::append returns as soon as it decoded samples from the first packet. Release during the block callback. microphone::receive exits the loop and check_tail checks only the partial float, ignoring the complete second frame in Connection.buffer. Session::finish can return a clean transcript. The same applies to messages in pending. The test overflow_and_incomplete_samples_cannot_end_a_clean_press explicitly calls next again to observe overflow. Real release need not do that. Establish a capture boundary and validate buffered events through it. This case needs no inference about silent drops.

### 13. The GUI thread joins setup and decoder threads synchronously

High confidence. voice/listener.rs Run::drop cancels and joins. stop_listener drops pending before taking the active run. A setup thread may be in engine.recv(), loading and hashing a large model through worker.rs, or loading the wake networks. None observes life cancellation during that work. Switching Off while loading can stall the window for the rest of the load. Ready also drops the previous run on the GUI thread. A stuck file read makes the wait unbounded. This conflicts with the immediate stop control. Revoke callbacks and cancel promptly, with a reaper retaining the lease through actual shutdown.

### 14. Continuous capture loses the diagnostic chain and can erase a completed result

High confidence. reference/voice/README.md requires logging the cause before adding advice and docs/drive.md points to client.dictation. worker.rs does that for standalone capture. In listener.rs configure, run errors become a fixed microphone message without logging. MicrophoneLost is ignored, and even wake inference failure gets microphone advice. listening.rs also converts final worker errors to None. A bad decoder piece and a duration overrun both lose the cause.

Separately, after Finished has delivered a good final to names.pending, disconnect the microphone during the 400 ms wait. Signal::Failed calls stop_listener, which calls interrupted and clears names.pending. The completed words disappear without a draft or Copy, even though capture and decoding succeeded before the failure. Distinguish explicit Off from a subsequent stream failure. Preserve already completed text for review and log safe failure classes without decoder content.

### 15. A setup in flight can undo a more recent language or device change

High confidence. During initial listener startup or a model-only replacement, loading is true and active is false. The speech panel guards loading, but the window language shortcut and the separate microphone picker in voice/bar.rs branch only on active. They change and persist the preference immediately. Ready later copies the older Choices over both fields and remember_voice can write the old value back. If both changed, it writes only the microphone, leaving the running language different from disk. Serialize all preference entry points or reject a stale candidate by preference generation.

### 16. A missing microphone can remain on fallback indefinitely

High confidence. docs/layout.md promises another check on each recording. microphone::open resolves the preferred name once per stream. Continuous holds, wakes and trials reuse that stream and Listening::start merely repeats self.fallback. Reconnecting the named device does not restore it on the next press. Ready also sets v.missing before the first Progress::Recording, suppressing the ordinary one-time warning, though the indicator does show Default mic. Document the stream lifetime or re-evaluate between recordings without switching mid-utterance.

## Name resolution and related findings

### 17. Literal path protection can silently change an extension or duplicate a dot

High confidence. server/headless/names/matching.rs resolve says a literal path must not silently change a named extension. It forbids fuzzy edits and requires a full alias, but fold removes separators from both sides. With just foo.rs indexed, "file f.oo.rs" and "file foo.r.s" both match the same foors key. The latter changes extension s to rs. With just .xyz987654 indexed, the untriggered literal .xyz987654 becomes ..xyz987654. The span starts after the leading dot, and the replacement includes it. Compare literal components and include the leading path punctuation in the original span.

### 18. Trigger validation and matching use different equivalence rules

High confidence. voice/panel.rs SaveWords compares lowercase strings across kinds. The server folds punctuation away and transliterates Norwegian letters. Add "fi-le" to folders while "file" is a file trigger. Settings accepts both, then resolve uses the first folded match for either spelling. A punctuation-only trigger can also be saved without a usable word. Share token validation and canonical comparison in the protocol vocabulary. The positional Query and Answer types themselves showed no independent defect.

### 19. A profile can be authorized from across sentence boundaries

High confidence. docs/drive.md and app/master/policy.rs require the owner to name the profile. names/matching.rs named_profile throws away all punctuation and concatenates up to 16 tokens across boundaries. With a sole profile "read-only", the order "Check the read. Only report failures." authorizes a proposed read-only profile. No such name or spoken equivalent appeared as a unit. The matcher also gives ordinary English "to" the numeric value 2, so "write to disk" can authorize write-2. The model still has to propose that profile. Preserve phrase boundaries and handle ambiguous number words in the appropriate language or require clarification.

### 20. Warm matches bypass the server's limit on stuck filesystem readers

High confidence. In server/headless/names.rs Service::lane caps live keys at eight and lookup keeps the guard in the worker after timeout. But name_query gives every cache hit a fresh Lane::default(). Index::answer still calls try_exists for paths. Warm a pane index, stall its mount, then request repeated matches for an existing indexed file. Each can leave a new OS thread behind after the client and server timeouts. NAME_MATCH_AGE permits this for ten minutes. Bound cached path verification separately from refresh so a stalled refresh need not delay ordinary matches.

### 21. Two manual entries disagree with current behavior

High confidence. docs/clipboard.md says successful pane dictation never presses Enter. docs/drive.md and try_send_dictation explicitly allow Enter, a material distinction before speaking. docs/config.md also lists toggle_speech and toggle_speech_master twice in consecutive rows. The two rows describe the same bindings.

## Other checks

I found no independent discrepancy between reference/voice/install.py and the engine's size and digest constants for the three speech models, Silero and the shared wake networks. The installer-only bundled classifier digest matches the documented policy. I found no direct path from a private trial reply to normal delivery, no automatic fallback to another interrupt target in the server refusal path, and no separate failure in the protocol span reconstruction checks. I did not verify download availability, model accuracy, real Pulse server behavior, live agent screen layouts or GPUI event scheduling. Phone recording was outside this review.
