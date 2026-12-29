# Findings: the native window and its layout worker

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

## WIN-001 - Commands can release a waiting order without showing it

**Defect hunt, window.**

*Commands can send a waiting order without showing it*

AGENTS.md binds a session choice to the displayed revision. Under Sessions in docs/drive.md, choosing a session releases the waiting message once, and the owner is told to check what is waiting first.

Open Commands from a terminal and leave it open. On the phone submit a message to an expired Master session. The desktop polls Status even with Master closed. Master::update in master/mod.rs updates summary and runtime, then clears the closed chat's page. Nothing in the command list displays the incoming order.

In menus/mod.rs, Menus::matching appends New session after the actual command array. Desktop::disabled returns None at the array lookup for this index. The menu checks a terminal destination, which the phone submission has not changed. Desktop::run_command calls show_master(true) and master.new_session() in the same handler. In master/session.rs new_session takes the revision from the current summary. choose_session allows an idle conversation with runtime.held and does not require a displayed page. The queued refresh does not get a chance to show the user anything before the choice is made.

In crates/shepr-server/src/app/master/mod.rs the Session branch records NewSession and advances an Owner event with the held text. The revision check succeeds precisely because the handler picked up the new revision. This can start work the owner never saw in this window. The same problem applies if the message was already waiting when Commands opened.

Give New session an explicit conversation and revision captured with the presented choice. If an order is waiting, take the owner to the session review and require a choice there. Test both a menu left open across a phone submission and a menu opened afterwards.

**Hygiene hunt, window.**

- **New session from Commands can release an unseen order.** menus/mod.rs Menus::matching appends a synthetic row at commands.len(). disabled returns None because commands.get(index) fails, and run_command calls show_master(true) and master.new_session immediately, even from a pane. master/session.rs new_session reads the latest summary at invocation, not a captured displayed choice. choose_session allows new while idle with runtime.held set. shepr-server/app/master/mod.rs Command::Session records the choice then turns that held text into Owner. If another client submitted while the menu was open, the GUI can supply the newly polled revision before showing the waiting text. The server's stale-revision check cannot catch that. Make this a real command bound to a displayed conversation and revision, require the visible choice for a held order, and test a second client creating a held order while Commands is open. master/view.rs session buttons capture revision but not conversation ID, unlike approval buttons. Bind both in the same token.

**Design hunt, window.**

*The command menu can choose a session for a revision the owner never chose*

High confidence. In menus/mod.rs, Menus::matching appends "New session" with index commands.len(). Desktop::disabled uses commands.get(index)?, so this row always gets no disabled reason. It bypasses Run::allowed_in_master and the master_only_allows_reviewed_commands test. Desktop::run_command checks the terminal destination, opens Master and calls Master::new_session. In master/session.rs that function takes the current summary revision at invocation. No conversation or revision was captured with the menu. An open menu can span a poll and a different client's new held order. The same pane can still be focused. Choosing the old row can now release that order into a new session. See shepr-server/app/master/mod.rs, Command::Session, which checks the supplied revision and appends Owner if there is held text. That server check passes for the newly sampled revision.

The expiry buttons in master/view.rs capture end and recheck expired. Ctrl+1/2 in Master::key checks latest and takes end. Master::speech_with_original checks its captured target. choose_session checks summary revision, state, submission and error, but has no evidence of which conversation produced the supplied number. The menu is the outlier. Give every row a real action. Offer a SessionChoice bound to a displayed conversation id, revision and choice kind. If the menu opens outside chat, show the current choice before acting when there is waiting text. Invalidate the offer on change. Keep the server check. Exercise a held order arriving while the menu stays open, including replacement by another conversation at the same revision.

## WIN-002 - The session choice hides the end of a long waiting order

**Defect hunt, window.**

*The ordinary session choice can hide the important part of the order*

In master/view.rs, message_row discards every Event::Held. The only presentation of the waiting text in chat is the single truncated flex child after the cost and two buttons in Desktop::chat. There is no way to expand it or inspect the rest of a long message there. Two orders with identical opening paragraphs and different instructions at the end can have identical presentations. The controls and Ctrl+1/2 still release the complete text. Status supplies the full string, so the loss happens in the GUI.

This defeats the instruction in docs/drive.md to check what is waiting, even without a race. Provide a readable, scrollable copy tied to the same conversation and revision as the buttons. Unlike the approval path, the keyboard choice in Master::key also takes the latest in-memory end without recording which session bar was painted. I did not measure the gap between polling and painting.

## WIN-003 - A refused or uncertain typed approval loses its text

**Defect hunt, window.**

*A refused or uncertain typed approval loses its text*

docs/drive.md promises that refused messages return ahead of subsequent typing and that uncertain ones retain a separate copy. It explicitly allows a typed yes or no.

In master/mod.rs, Master::send_at on a blocked chat calls decide, then clears the draft and editor as soon as the local channel accepts the command. Only the ordinary Say branch puts text in chat.submitted. The worker treats Decide as a mutation in the same completion path. If the phone answered first, a stale refusal calls recover with no saved text. If the response was lost, update sets a delivery-unknown warning but the Restore control in master/view.rs requires submitted.is_some(). Neither case retains the typed answer. This concerns answers supplied in the editor, not button clicks.

Keep the editor submission and its proposal identity through settlement. A recovered answer must remain unarmed for any different proposal. No automatic retry.

## WIN-004 - Selecting transcript text across a scroll drops the beginning

**Defect hunt, window.**

*Selecting transcript text across a scroll silently drops the beginning*

master/selection.rs stores logical endpoints but Selection::set clears the entire copied string on each drag update and rebuilds it only from the supplied targets. Document::register adds targets during paint. master/navigation/mod.rs creates a fresh document each frame and virtualizes the rows.

Start a selection in one message, scroll with the button held until that message leaves the painted list, then drag over a later message. The anchor still points at the original event. The next set can only collect rows still painted. On release Primary receives that suffix, and Ctrl+C in Master::key copies the same suffix. Scroll back and Selection::range can still highlight the omitted rows because it uses the original span. This breaks the selection's own logical-text contract. Confidence is high in the reconstruction error, medium in the exact drag sequence across desktop input backends.

Use the logical transcript to materialize a range, including intervening events, with paint providing hit locations only. If part is unavailable, avoid advertising a complete selection.

**Hygiene hunt, window.**

- **Two selection vocabularies and a partial document.** master/editor.rs unit classifies grapheme clusters and includes the line terminator. master/selection.rs unit classifies Unicode scalar values and stops before the newline. A decomposed accent can split in the transcript but not the draft. Document::register collects just painted targets, Selection::set rebuilds text from those targets while retaining an event span. A drag across a scroll can therefore highlight a larger range than the copied text. Conditional on GPUI scroll during drag. Use shared grapheme boundaries, decide line terminator semantics, and obtain text by stable document range or limit the displayed selection to what was collected. Test combining marks, emoji and scrolling with earlier rows no longer painted. Keep shepr-chat's explicit copy formatting.

**Design hunt, window.**

*Written text and shaped text have different boundaries*

High confidence. master/editor.rs class, word and unit group graphemes by identifier, whitespace or symbol. Triple-click includes the terminating newline. master/selection.rs unit groups individual chars and treats a newline as its own class on triple-click. Double-click on the base of a decomposed accented letter can leave its combining mark behind in the transcript. Use a shared written-text unit function with explicit line terminator behavior. Keep motion, hit testing and Markdown separators separate.

Selection::Position is a nested tuple of event, part and byte. Document::text shifts link and highlight ranges into a string containing extra slots. Target::logical maps back. Selection::set rebuilds copy text from the current paint's targets while range can continue to cover earlier keys. If scrolling replaces rows during a drag, selected text outside the current document can be omitted. This last effect needs a GPUI test. Give logical and displayed offsets separate types and let a logical range walk retained document parts or explicitly constrain selection to available parts. Preserve the current strike delimiters, code terminator and link-button exclusion. The existing shepr-chat parser and master/markdown.rs adapter are a good boundary.

## WIN-005 - The documented latest-page restriction is not enforced

**Defect hunt, window.**

*The documented latest-page restriction is ineffective*

docs/drive.md describes Earlier messages and Back to latest and says only the latest page takes orders. master/navigation/mod.rs now uses a virtual list over a live page and cached history. Ctrl+Home can leave the reader at event zero with tail following stopped. Chat::latest in master/mod.rs only compares the live end with the summary revision. The Send button and send_at both accept that state, then nav.latest() moves the reader to the bottom. The actual control is Latest and there is no Earlier messages pager.

This is a contract mismatch. The navigation module explicitly intends to keep the live page usable. Decide which behavior is intended and align the guide and both submission paths. Do not conflate being current with looking at the tail. The automatic jump code already distinguishes them.

## WIN-006 - Review paging and Send readiness disagree after a resize

**Defect hunt, window.**

*Resizing a review can make Back appear broken*

In master/review.rs Desktop::review recomputes the last page for the current window, but clamps only the local page used for display. Chat::turn_page(false) decrements the old stored review_page. Reach page 10 of a long edit and enlarge the window until there are three pages. The display now reads 3 of 3. Back decrements stored index 9 to 8, still displayed as 3 of 3. Multiple clicks or Page Up presses do nothing visible. A resize in the other direction can also change which lines the same index covers. Settings reflow resets this state, ordinary viewport resizing does not.

Clamp the stored position before stepping or track the first visible position in the proposal. The decision still checks the painted final page. I found no evidence of a server revision bypass in this path.

**Hygiene hunt, window.**

- **Visibility is represented several ways.** master/review.rs clears painted_approval and records a revision at canvas paint if the text bounds fit, the final page is selected and several overlays are absent. master/view.rs chat computes Send readiness separately using review_page >= review_last, while master/mod.rs send_at and decide check answer syntax, decision_revision and actual paint. The button always has a click handler even when aria_disabled. A too-small or clipped proposal can advertise a ready Send that does nothing. Conversely after a resize review displays min(review_page,last) but turn_page decrements the old unclamped index, so Back can take repeated clicks. Centralize eligibility with reasons and clamp or rebase the page when wrapping changes. Test shrink, expansion, overlay, non-answer and stale revision. I found no path through decide that omits the painted revision check.

**Design hunt, window.**

*Approval paint, draft intent and submission eligibility need one model*

High confidence in the predicates. In master/view.rs Desktop::chat computes Send readiness from marked text, held state, error, review page number, submission, latest, working state and trimmed draft. It can advertise an oversized message, an invalid decision, a draft bound to an older proposal or a final page that did not fit. The click listener checks only marked text before calling send. Master::key also calls send. Master::send_at independently decides ordinary order, decision or refusal. Master::decide checks painted_approval, id, revision, latest, state and error. Master::speech_target and Chat::replace in master/editor.rs each reconstruct when a painted proposal can be used. The different empty-draft and closed-chat speech rules are real. Preserve those as inputs.

master/review.rs Desktop::review clears the paint flag, computes the last page and installs a canvas that records the revision only after a mask check. This is good evidence. But Chat::turn_page, Chat::page, clear_page and Master::reflow each have pieces of its invalidation. Desktop::content in main.rs can return the login dialog without calling review at all. show_master changes open and schedules a refresh without immediately clearing the paint flag. I did not establish an unauthorized decision through these transitions. A stale value can survive until another path clears it.

Make review own its pagination and a paint token carrying conversation, revision and view generation, revoked when covered, closed, changed or reflowed. Make the draft carry its initial proposal token through undo. A single prepare operation can return Order, Decision or a typed reason, including NeedsReview, StaleDraft and TooLong. Derive enabled state and feedback from it and run it again at dispatch. Keep the actual paint check independent. Test clipped and covered review, closing and reopening between polls, undo across a proposal change and an oversized paste.

## WIN-007 - Shift+Insert does not paste into the terminal

**Defect hunt, window.**

*Shift+Insert does not paste into the terminal*

docs/clipboard.md names Shift+Insert alongside Ctrl+Shift+V. The default paste binding in crates/shepr-config/src/keybinds/window.rs is only Ctrl+Shift+V. The pinned Linux GPUI platform maps Keysym::Insert to "insert" and XF86_Paste to "paste". In input.rs Desktop::keyboard the fallback paste branch recognizes only the latter and modal Ctrl+V. Shift+Insert becomes Code::Insert, goes through WindowInput::Key in crates/shepr-client/src/shell/window.rs and never reads the desktop clipboard. The shared modal shortcut also only recognizes V. This is observable with default bindings and a nonempty clipboard.

Add the advertised fallback after configured shortcuts, preserving their priority. Verify both a terminal and a prompt, plus an explicit binding of Shift+Insert to a different action.

**Hygiene hunt, window.**

- **Paste documentation has drifted.** docs/clipboard.md promises Shift+Insert. shepr-config/keybinds/window.rs defaults paste only to ctrl+shift+v. input.rs key translates insert to Code::Insert and keyboard special-cases modal Ctrl+V and the named paste key. I found no Shift+Insert conversion in the shared Rust path. GPUI or a desktop could intercept it first, which I did not verify. Bind and test it explicitly or qualify that guarantee. The same paragraph says successful pane dictation never presses Enter, conflicting with docs/drive.md and docs/web.md on conditional server submission. Cross-check examples against the default resolver and keep delivery policy in one guide.

## WIN-008 - Layout recovery keys can be swallowed or missing before attach

**Defect hunt, window.**

*A configurable recovery shortcut can be swallowed in Master*

docs/layout.md promises recovery in chat and terminal view. The window key syntax allows special keys. In input.rs Desktop::keys intercepts every Tab without Control while Master is open and returns before keyboard checks reset_layout. For example, a direct reset_layout = "alt+tab" received by GPUI, or a prefix followed by Tab, never reaches the recovery check in chat. The latter avoids any desktop Alt+Tab reservation and also leaves the prefix armed for the following key. The same interception affects other window actions bound this way. Check reserved recovery before the focus workaround.

There is a separate availability problem before the first frame. The comment in main.rs Desktop::panes says recovery must work then. It installs the handlers, but window_binding requires display.nav.bindings. session.rs starts with a default Navigation and populates bindings only in Navigation::read on a session redraw. If attachment stalls before that, even the default shortcut has no binding. Publish validated client keys independently of the first server presentation.

**Hygiene hunt, window.**

- **Recovery keys depend on a connected shell.** input.rs window_binding and shortcut_label read Display.nav.bindings. Only sidebar.rs Navigation::read supplies them, after a session redraw. session.rs starts with empty navigation and clears it on exit. main.rs panes explicitly installs keys before the first frame, but no binding can match then. with_layout_error suggests Commands when the label is empty, yet input/commands.rs and menus/mod.rs open_commands need a terminal destination and focus. A broken layout during slow or failed attach has neither route. Give Desktop the validated keys independently of Navigation and separate local commands from commands needing a destination. Test default and remapped recovery, including prefix recovery, with no snapshot, after loss and during the intentionally modal login.

## WIN-009 - Recovery checks a layout that was not on screen

**Defect hunt, window.**

*Collapsing the sidebar defeats the recovery promise to open chat*

In main.rs Render uses menus::compact_layout when destination.collapsed is true. That removes Master as well as the lists and usage. In live.rs Desktop::accept checks the old unpruned layout with Plan::new to decide whether reset must also open chat. On a normal-sized default window, collapse the sidebar then use Ctrl+Shift+L. The check finds the hidden 40 pixel Master slot, leaves chat closed and does not change the collapsed flag. The new layout is pruned again. docs/layout.md says recovery opens chat when the previous layout left no usable Master slot.

Use the actual previous rendered slot or share the effective layout calculation. Plan::new also assumes tabs were visible, which matters if the view calculation changes.

**Hygiene hunt, window.**

- **Recovery predicts visibility from a different plan.** live.rs Desktop::accept checks Plan::new on the full old layout, with hard-coded 80 by 28 for a usable Master slot. main.rs render may first apply menus::compact_layout, and main.rs content has additional visibility rules. With sidebar toggled off, the old tree can contain a large Master slot that was never shown. Recovery then need not reveal chat as docs/layout.md promises. Use the actual displayed plan and a shared usability test. Cover hidden sidebar, omitted slot and tiny layouts.

**Design hunt, window.**

*Recovery and ordinary rendering disagree about the visible layout*

High confidence. main.rs Desktop::render optionally calls menus/mod.rs compact_layout when the destination is collapsed, then Plan::for_view. compact_layout removes Master along with the lists and usage. live.rs Desktop::accept checks a fresh Plan::new over the unpruned previous layout to decide whether recovery must reveal chat. A collapsed default layout at normal width can therefore have no visible Master button while recovery concludes that it has one. The collapse state survives a layout reset. Desktop::content also rewrites the default sidebar and usage slots after planning and replaces the plan for startup prompts. The worker never sees these choices.

Move compact filtering out of menus. Supply layout.rs with a named view description including collapse, content mode, usage, notices and layout origin. Resolve visibility in the existing present/place traversal. Represent the measured default rail as one placement with children. Let recovery query the effective previous plan for a usable Master entry. Preserve the small-pane fallback and Rust-owned recovery. Test a collapsed default, hidden rail, tiny Master slot and custom strip with and without usage. The three examples are useful inputs. shepr-layout/tests/layout.rs shipped_layouts_and_styles checks evaluation at several sizes. It never checks the resulting native placements.

## WIN-010 - One failed status write removes a live window from discovery

**Defect hunt, window.**

*A single failed layout status write permanently removes a live window*

live.rs Desktop::watch_layout stores a Result from writer.report() outside the loop. Each publish consumes it with and_then. If Report::publish fails once, the question mark drops the Report, removing the window file and lock. All later iterations run and_then on the same Err. Even successful layout changes after the filesystem recovers cannot recreate the report. Initial acquisition failure is equally permanent.

As a result Files::windows omits a still-running GUI. Check skips its size, apply can claim success with no live window, and shot and meters cannot select it. These all use the live window list documented in docs/layout.md and docs/config.md. A transient write failure followed by a resize suffices. Retain the live guard through publication errors, retry failed acquisition and publication, and republish the current state on recovery.

**Hygiene hunt, window.**

- **One failed status write retires a live window.** watch_layout stores report.and_then(...publish...?). On error the Report drops, removes its files and the Err persists forever. New edits still run but never register again. Another process can now report "saved ..., no live window". The same live.error is used for worker rejection and status transport failure, so main.rs with_layout_error recommends layout reset for a reporting failure. Reacquire and republish with bounded backoff, retain distinct health and evaluation outcomes, and test failure then recovery without another edit. Files::local failure in watch_layout also returns silently.

## WIN-011 - An unreadable backup blocks every layout edit through Master

**Defect hunt, window.**

*A reset of unreadable source can disable all subsequent Master edits*

docs/layout.md explicitly suggests reset for a broken file. Files::reset in live.rs renames the original to previous.lua even when oversized or invalid UTF-8. The test bad_edits_are_bounded_and_reset_keeps_the_original confirms this. The GUI can now be running the valid default. In live/command.rs, however, LayoutTool::Inspect propagates any error reading previous.lua and returns no current source or revision. In crates/shepr-server/src/app/master/policy.rs layout_order requires a successful inspection in this order for Check, Apply, Reset and Undo. Even a new edit of the valid default is impossible through Master. Status alone cannot satisfy that check.

Report the bad backup separately and withhold Undo while still returning the valid source and revision. Preserve the original for manual recovery.

**Hygiene hunt, window.**

- **A bad backup blocks unrelated inspection.** reset deliberately preserves invalid bytes in previous.lua, covered by bad_edits_are_bounded_and_reset_keeps_the_original. live/command.rs master Inspect propagates read(previous.lua) failure, so after resetting an oversized or invalid UTF-8 override even the valid active layout and guide cannot be inspected by Master. master also reads active source before matching Status or Reset, whereas CLI status uses the unreadable revision and CLI reset can move the file aside. Return independent active and backup results, preserving refusal of unchecked revisions. Test inspect, status and available recovery following that existing reset fixture.

## WIN-012 - Layout undo history can be lost while the change succeeds

**Defect hunt, window.**

*Undo history can be lost or left inconsistent after a partial failure*

The shared undo steps in docs/layout.md span apply and reset. In live.rs Files::reset treats every hard_link failure as absence of a previous backup. If a previous.lua exists and the link fails, for example at the filesystem link limit, a successful rename over it discards the prior step and returns success. Files::publish_pair distinguishes NotFound correctly at this stage.

There is a second failure point after publication. publish_pair replaces both active and previous before remember rotates undo files. If a rotation fails, the cleanup still removes the staging directory containing saved, the old previous. The caller receives a generic error even though the new layout is installed. For example, an existing undo-6.lua file and a directory at undo-7.lua cause the first rotation rename to fail. Similarly an undo installs its target before pop_backup can fail. The existing rollback test covers staging and active rename failures only.

Treat history and active source as one recoverable change. Distinguish a committed change with damaged history from a rejected edit and preserve recovery files if rotation fails. I did not inject filesystem failures.

**Hygiene hunt, window.**

- **Reset and apply have different backup guarantees.** live.rs Files::reset uses hard_link(...).is_ok() to retain previous.lua. Any failure, including permission, filesystem or link-count failure, looks like no backup and rename can overwrite the only prior step. publish_pair only treats NotFound as absence. reset also collapses symlink_metadata errors into "not a directory". Both assume hard links and rename work in the state directory. Share a staged history transaction, distinguish absence, and explicitly choose whether emergency reset can continue with a reported loss of history. Inject link and metadata failures. Existing failed_second_publish_preserves_both_scripts covers staging and the second rename only.
- **An error can mean the change already happened.** publish_pair calls remember after replacing both scripts, then removes the staging directory even if rotation failed, potentially deleting saved. reset can leave retain-* on remember failure. change restores or removes the active script before pop_backup can fail. Rotation itself is several renames with no recovery marker. A failed undo can leave the restored script at the top again. Return committed state and history outcome separately or publish a single generation with an atomic pointer. Exercise failure at every rename, cleanup and restart boundary. replace and stage_file also skip sync, unlike the shared publish_private used for preferences. Atomic visibility is documented, crash durability is not. Decide that guarantee explicitly.

**Design hunt, window.**

*Saved, acknowledged and rolled back are different outcomes*

High confidence. In live.rs Files::publish_pair stages two files and rolls back previous.lua if the active rename fails. That is valuable. After the active rename succeeds, remember can fail rotating older entries. The method returns Err and cleanup can delete saved. Undo calls pop_backup after modifying the active file. Reset ignores every hard_link failure via is_ok and can replace the previous backup even if retention failed for a reason other than absence. A caller sees an ordinary failure after a real mutation or no indication of lost history.

live/command.rs status also returns Err on a window timeout or rejection after publication, and success for a save with no windows. shepr-server/app/master/process.rs layout parses JSON only for successful Inspect. All other operations reduce to exit status and prose. A caller cannot reliably answer whether the file changed, whether undo advanced, or whether any window applied it.

Make the file store own a commit result with the resulting revision, backup disposition and any recovery path. Preserve staged evidence on a post-commit rotation failure. Represent window acknowledgement separately, including no windows, pending, rejected and accepted per window. Return a typed JSON result on the private Master path and format it at the human CLI. Exercise faults at each rename and after commit, including a failed undo pop. Existing failed_second_publish_preserves_both_scripts covers the earlier failure window.

## WIN-013 - A tab drop mixes two workspace orders

**Defect hunt, window.**

*A tab drop mixes two different workspace orders*

tabs.rs promises that dropping on a tab moves the dragged workspace to that tab's position. Drag stores the source index at drag start. Desktop::tab uses that old index against the destination index and successor from the current render. The target guard pins the connection, which survives reordering by another client.

Start dragging A in A B C D. Another client moves A to the end, yielding B C D A. Drop on C after the refresh. The old source index 0 is less than the current C index 1, so the GUI asks to move A before D. The result is B C A D. Moving A to C's position should give B A C D. Resolve both indices by id in one current order or cancel on an intervening reorder. Confidence is medium because I did not drive a live GPUI drag across a refresh.

**Hygiene hunt, window.**

- **Sidebar and tabs rely on cached positional information.** tabs.rs Drag stores a source index at drag start, then tab uses that index with the destination index and successor from another render. A simultaneous reorder by another client can reverse the intended before/after choice while WindowTarget remains the same. Resolve both IDs against one current ordering or refuse a stale generation. Test reorder and removal during drag. sidebar.rs collision_names uses one minimum common suffix depth per label group. With /a/x/app, /b/x/app and /c/y/app it emits the same x clue twice. Public IDs still distinguish them. Test three-way groups and compute the shortest useful distinguishing components if unique clues are wanted.

## WIN-014 - Opening Master drops the selected machine's accent

**Defect hunt, window.**

*Master loses the selected machine's default accent*

docs/config.md and docs/layout.md say the selected machine supplies the default accent. sidebar.rs Desktop::accent reads only display.surface and falls back to blue. Opening Master moves that surface to display.parked in session.rs. The selected machine has not changed, but on the next update a red or green machine's native accents turn blue. Display::destination already knows to consult the parked surface. Carry the accent with the selected machine's chrome, independently of terminal visibility. An explicit Lua accent masks the issue.

## WIN-015 - The window reads Claude effort settings itself and drops ultracode

**Defect hunt, window.**

*A valid local Master effort disappears*

docs/config.md and crates/shepr-config/src/model.rs accept ultracode. If Claude omits its effort and the launch flag is ultracode, master/effort.rs Settings::resolve picks the flag then returns None at rank(level) because the list ends at max. This occurs even with no maximum configured. With no environment override and readable server settings, the local window omits a level that the remote branch in master/mod.rs displays as requested. Keep display of a known request separate from any ordering used to infer caps. I did not check provider behavior.

**Hygiene hunt, window.**

- **Effort resolution is a second host configuration reader.** master/effort.rs fallback takes a PID from BootId and independently obtains a ProcessInstance, reads raw CLAUDE_CODE_EFFORT_LEVEL, CLAUDE_CONFIG_DIR and HOME via shepr-platform/proc_environ.rs, joins relative paths to runtime.directory and reads settings.json without a cap or regular-file check. The platform checks live process and filesystem view during the read. It cannot prove a PID already reused before lookup was that boot. Missing proc access, HOME, bad UTF-8 or a failed parse can silently lose evidence. An empty effort variable masks the flag. Missing HOME without an override prevents even resolving an available flag. Empty HOME yields a relative .claude. Compare shepr-core/env.rs resolve (empty unset, whitespace and non-UTF-8 rejected for interpreted paths) and shepr-integration/env.rs claude_dir. The GUI accepts raw path bytes and uses a display string for the base directory. Reading a FIFO or stalled file can hold the whole poll.
- **Effort vocabulary has already diverged.** shepr-config/model.rs accepts ultracode, master/effort.rs Settings::resolve ranks only low through max. With no reported level, the flag alone can show remotely via master/mod.rs poll and disappear locally. poll already handles a reported level before fallback, so the reported branch inside Settings::resolve is redundant in the current production path though directly tested. The model family/version heuristic and user settings precedence are unverified assumptions about Claude. Move bounded effort observation to the owning server at the launch boundary and expose only level, provenance and availability. Use one typed vocabulary, distinguish requested from inferred, and test all configured levels, empty overrides, missing files and denied proc access. Update docs/config.md if moving this responsibility.

**Design hunt, window.**

shepr-config/model.rs master_effort accepts ultracode. shepr-server/app/master/process.rs passes the flag and the server exposes requested_effort. GUI master/effort.rs Settings::resolve ranks only low through max and returns None on an unranked level. With no report or overriding environment, local fallback drops ultracode while master/mod.rs poll on a remote window displays the requested string. The GUI also interprets server process environment, settings paths, model naming and caps, with a cache keyed on Runtime changes. Move resolution to the Master host near launch. Expose an effort observation with source Reported, Requested or Inferred. Share the configured vocabulary and preserve an unranked request without guessing its rank. Keep user settings and environment values local to that host. I did not verify Claude's external precedence rules.

## WIN-016 - A partly tiled window loses part of a resize edge

**Defect hunt, window.**

*A partially tiled window loses part of a free resize edge*

docs/layout.md promises dragging an untiled edge to resize. In frame.rs handles always shortens each edge by `INSET` at both ends. A corner is installed only when both adjoining edges are untiled. With the left edge tiled and the top free, Frame::new reserves the top six pixels all the way to x = 0, but the top handle starts at x = 6 and there is no top-left handle. The first six pixels are dead. Extend each free edge to the end where the adjoining corner is absent. Confidence is high in the geometry, compositor-specific behavior was not exercised.

## WIN-017 - The retired voice widget is still accepted

**Defect hunt, window.**

- The layout validator still accepts the unlisted voice widget in crates/shepr-layout/src/decode.rs. layout.rs intentionally hides it and tests the behavior. This is a surviving compatibility exception, not evidence that a voice slot is promised.

**Hygiene hunt, window.**

- **Retired Voice is still legal and can never draw.** shepr-layout/lib.rs Widget::Voice, decode.rs widget, layout.rs Plan::for_view and main.rs content accept then always hide it. The unknown-widget list and docs/layout.md omit it. legacy_voice_and_hidden_tabs_collapse_with_their_gaps and shepr-layout/tests/layout.rs duplicate-voice fixture explicitly exercise compatibility. This is live parsing for a dead slot, not proof no personal script still names it. Remove it and change the fixtures to rejection if dropping that compatibility. Derive the diagnostic names and a guide roster check from the accepted set.

## WIN-018 - An invalid config leaves an open window and a clean exit

**Hygiene hunt, window.**

- **Failed launch can look successful.** main.rs opens GPUI, starts layout and picture services, loads local settings and creates Desktop before session.rs connect calls load_client_validated. An invalid client.toml becomes Display.status on the worker's error path. The window stays open and main returns success after close. This conflicts with docs/config.md, "Errors fail the launch". main also expects open_window to succeed, fonts.rs expects add_fonts to succeed, session::start uses the panicking thread spawn, and main discards worker.join errors. A desktop startup failure or exhausted thread quota can panic, while a worker panic can leave a frozen display with no explanation. Validate once before building Desktop, pass ValidatedClientConfig in, and give main a fallible startup and worker completion channel. Test bad TOML, failed thread creation, failed window creation and premature worker exit for process status and one useful diagnostic. Keep the standalone CLI and askpass paths ahead of desktop setup.

## WIN-019 - A failed session leaves old readings on screen

**Hygiene hunt, window.**

- **Partial teardown leaves stale readings.** session::start clears nav, surface, question and dialog but leaves parked, accounts, codex_reset and split_cursor. Display::destination explicitly falls back to parked. On an error while in Master there can still be a former destination and old usage after all machines disappear. main.rs only closes usage detail on an empty account list or a dialog/question. Rebuild a disconnected Display from an explicit set of retained fields. Test a parked session ending with a reset announcement and usage detail open.

## WIN-020 - Window action queues have no limit

**Hygiene hunt, window.**

- **The action queue has no pressure limit.** session.rs Sender and start use unbounded_channel for keys, mouse movement, resize, full pastes, receipts, RPCs and Close. connect can be busy with startup and drive processes one action at a time. main.rs and input.rs ignore most send failures. A slow or dead worker can accumulate arbitrary bytes or silently discard an input. master/mod.rs Master::new has another unbounded queue, including redundant Status refreshes while a poll is waiting. Pending guards on Say do not bound these other producers. Coalesce replaceable state, budget reliable input by bytes and count, reserve shutdown and receipt delivery, and report refusal before accepting text. Test with a stalled consumer and a closed one. The login prompt channel is also spelled unbounded, but forward_questions waits for each answer, so I found no analogous backlog there.

## WIN-021 - Huge scroll deltas can flood or stall the event loop

**Hygiene hunt, window.**

- **Scroll expansion assumes small finite deltas.** input.rs interactive clamps Lines, but expands pixel deltas one event per integral line with a floating point decrement. Large deltas can flood that queue. For sufficiently large f32 values subtraction of one makes no progress. Host delivery of such a value is unverified. Fractional scroll and pressed state also live on Desktop across surface destination changes where main.rs only clears marked text. Bind gesture residuals to a destination, bound finite steps per event and test outliers, focus loss and switching panes mid-gesture.

## WIN-022 - Clipboard and receipt slots are locked during desktop calls

**Hygiene hunt, window.**

- **A clipboard payload shares a lock with desktop I/O.** main.rs Desktop::new takes the slot in an if-let chain and keeps its MutexGuard through both GPUI writes. The paint callback likewise sends Drawn under the receipt guard, which session.rs also checks to defer composition. No await found under either guard, and the current send is nonblocking. Extract owned values in a short scope before side effects, especially before introducing backpressure. Poison currently means silently skip. Test single consumption across cloned Display values and make a failed receipt observable.

**Design hunt, window.**

High confidence in storage behavior. session.rs Display carries a replaceable watch snapshot plus clipboard as Arc<Mutex<Option<String>>>. main.rs takes it once. This prevents duplicate delivery on cloned displays, but two clipboard updates before the consumer runs replace the first slot. If latest clipboard wins is intended, document that policy in the type and test it. A receipt is different. It belongs to the exact Surface and only paint may consume it. Keep that association and the hidden-pane early exit.

## WIN-023 - Offers and prompts are identified by their wording

**Hygiene hunt, window.**

- **Local restart logic uses prose as identity.** session.rs connect trims the literal "[y/N] " from shepr_launch::guidance::local_offer, stores the resulting String as the prompt and matches Action::Decide by that String. main.rs repeats the comparison. login.rs request separately authors remote restart wording. Changes to terminal formatting leak into the GUI, and identical words are not an offer identifier. Return a typed offer with its identity and separate renderings. Test two equal-looking prompts and a delayed answer. I did not establish a wrong-boot stop in the underlying conditional stop protocol.

**Design hunt, window.**

Local restart offers in session.rs connect and main.rs use formatted question text as the token in Action::Decide. login.rs Dialog::answer already uses the exact current dialog and a take-once reply. Its own Waiting, Secret, Trust, Restart and Error kinds all share Option<String>, with yes standing for a positive non-secret answer. Use an offer with a typed responder for restart, trust and secret input. Keep the local offer's captured server and the existing remote conditional boot stop in shepr-remote/server_lifecycle.rs. I found no evidence that identical local prompt text alone currently stops the wrong boot.

## WIN-024 - Login recognises SSH questions by text and loses errors

**Hygiene hunt, window.**

- **Login assumes a particular SSH question.** login.rs question classifies by "(yes/no" anywhere in the prompt. A differently worded confirmation becomes a masked secret prompt. An unrelated matching question gets a Trust key button. shepr-remote/ssh.rs window_command_with_config discards stderr, serve_login reduces any bad exit to "SSH login failed.", request adds the same credentials and host key advice even for local setup faults, and main loses the helper's error. Keep explicit consent, carry prompt kind where supported, preserve stage, target and exit status, and use bounded sanitized diagnostics. Test alternate prompt texts and setup, child and socket errors. Never log answers or raw challenge text. No silent host-key acceptance demonstrated.

## WIN-025 - Askpass can point at a replaced executable

**Hygiene hunt, window.**

- **Askpass uses the old executable spelling.** login.rs authenticate passes std::env::current_exe directly to SSH. shepr-platform/host.rs launch_executable and its replacement test explicitly handle the Linux deleted suffix after install. An open window can hand SSH a path it cannot execute. layout.rs evaluate also uses current_exe, though replacing the basename there discards that suffix. Use one executable resolver and restrict raw current_exe with the existing disallowed-methods pattern. Check helper and sibling paths after replacement.

## WIN-026 - Askpass messages have no size or cleanup policy

**Hygiene hunt, window.**

- **Askpass has no message budget.** login.rs helper and forward_questions both read to EOF into Vec, the secret editor accepts an arbitrary clipboard string and masked caps only display. A stuck partial prompt can hold the one login slot until cancellation. A large answer can allocate repeatedly. Bound each direction, distinguish user think time from transfer time, and test short reads, oversized input, cancellation and child termination. Socket::drop and serve_login discard unlink and child.kill failures despite the reaping comment. Record unexpected cleanup failures without prompt data.

## WIN-027 - The window logs almost none of its own failures

**Hygiene hunt, window.**

- **There is a log sink but almost no local event trail.** main.rs initializes shepr-gui.log. I found no structured_log calls in the non-voice GUI sources. Session termination, layout publication loss, listener exit, history read failure, child verification failure and settings save failure are examples where UI-only strings or discarded Results leave no durable cause here. Lower layers can log their own failures. Use shepr_platform::structured_log with the existing client or appropriate subsystem from scripts/check_structured_logs.py, once per transition, with operation, window, machine or revision and error kind. Avoid per-frame, per-poll and per-glyph spam. Test captured events with sentinel secrets. The existing script checks emitted calls, not missing events. Keep the standalone stdout handoffs, especially the server's layout command protocol and SSH answer pipe.

## WIN-028 - Layout undo forgets whether the default was in use

**Hygiene hunt, window.**

- **Undo loses the meaning of default.** Files::change stores `DEFAULT` bytes for an absent override. Undo infers absence by comparing to the current build's `DEFAULT`. After a default change it can install the old shipped text as a permanent override. A deliberate override byte-identical to the default is indistinguishable. Conversely applying exported default text creates an override. main.rs content uses Live::is_default to stack usage and pad the indicator, so an exported and reapplied script can render differently from the embedded one. Store default as a tagged history entry and give default-only layout behavior a defined owner. Test upgrade, explicit identical override and export/apply with usage. docs/layout.md should explain any intentional distinction.

**Design hunt, window.**

*The undo stack loses the origin of the default*

High confidence, observable even without an upgrade. live.rs Source distinguishes Ok(None) from Ok(Some(text)). revision calls one default and hashes the other. Desktop::content in main.rs gives only the default a measured stack for usage and reserves indicator space. Files::change passes old.as_deref().unwrap_or(`DEFAULT`) to publish_pair and undo reconstructs absence by next == `DEFAULT`. Applying an explicit copy of default.lua, applying another layout, then undoing removes layout.lua and changes the rail policy. Conversely, after the bundled source changes, an old backup of absence can come back as a pinned custom file. Files::reset retains an existing file by rename but the same undo inference applies.

Store BuiltIn or Custom(source) in each history entry and derive revision from that identity. Reset should retain a recoverable unreadable original where possible. Keep the active layout.lua directly editable. Replace change(Option<String>, Option<(&str, Option<&str>)>) with apply and undo intents carrying the appropriate base and backup evidence. Keep the compare under the edit lock and the reread after evaluation. Those checks cover real races. Test explicit identical bytes, a changed bundled version and reset of a broken file.

## WIN-029 - Layout revisions cannot tell builds or failures apart

**Hygiene hunt, window.**

- **Ambiguous revision and snapshot ownership.** live.rs revision maps all read failures to one token, all embedded defaults to "default", and custom source to DefaultHasher. Report has no build or process generation. Files::guard_revision, Files::change and live/command.rs master checked implement overlapping guards. Inspect reads active, backup and reports separately. change checks backup and window revisions before a potentially long check, then rereads only the active file. Direct editors do not share edit.lock. A direct replacement can invalidate that snapshot, including between the last read and rename. Distinguish observations from editable revision tokens, include build and source kind, and compare one snapshot under a common commit operation. Test races with direct edits and old windows. A lock cannot enforce cooperation from an outside editor. Document that residual race.

## WIN-030 - The layout edit lock is held while workers run

**Hygiene hunt, window.**

- **Lock spans worker launches.** Files::change holds edit.lock while scanning reports and running one synchronous supervised worker per distinct size in Files::check. Each gets 500 ms, no overall check budget. Recovery uses FailIfHeld, so Ctrl+Shift+L can lose persistent reset during a long check. Move evaluation out of the critical section and revalidate the staged inputs before commit. Test delayed evaluator plus concurrent reset. live/command.rs status starts its two-second clock only after this operation. That matches the guide's acknowledgement phase, not a bound on the command.

## WIN-031 - A layout reset can be lost or credited to the wrong file

**Hygiene hunt, window.**

- **Reset intent can be lost or attributed to the wrong source.** watch_layout takes live.reset before background work. A resize discards an obsolete Update, including reset_error and the reveal-chat action. In Files::poll, if a new override arrives after reset and before the first read, it evaluates `DEFAULT` but returns the new source as previous. accept labels it default and the next unchanged poll skips that new override. A failed persistent reset also falls back only until the next resize reevaluates the old source. Model reset completion separately from viewport-dependent evaluation with a generation and an explicit local fallback policy. Test edit between reset and read, resize during reset, and lock contention.

**Design hunt, window.**

*Reset is a side effect inside a discardable evaluation*

High confidence in the paths. watch_layout takes live.reset before Files::poll. poll calls reset(None), reads the file and evaluates `DEFAULT` even when reset failed. It can discard the update on a changed file. The UI can also discard it on resize. In either case the consumed reset request and its error are gone. On an accepted failed reset, accept records the actual custom source as previous and marks default active. A later resize runs that unchanged custom source again. If another writer puts a custom file between successful reset and the first read, poll can acknowledge that source as requested while evaluating the default and suppress another poll of the same bytes.

Split a one-shot store operation from repeatable evaluation keyed by source identity and viewport. Record its result once regardless of resize. A local recovery override should have an explicit lifetime, for example until the next file change or explicit retry. Supersede only stale evaluations. Keep the last good plan on failure and the existing settle delay. Test a resize while resetting, failed lock acquisition, and a competing publication between reset and read.

## WIN-032 - Window records reuse process ids and remove their lock files

**Hygiene hunt, window.**

- **Lock files and identifiers assume one local namespace.** Report::drop and Files::windows unlink PID.lock under the guard. shepr-platform/ipc.rs acquire_flock_lock explicitly leaves lock paths in place so racing openers lock the same inode. Unlinking can split that guarantee. PID-only filenames in persistent XDG state also assume no shared home across hosts or PID namespaces. A foreign report can be mistaken for a local window or removed as stale. replace uses create_new with a PID-only temporary suffix, so a crash can block a reused PID. Use stable registry locking, unique registration and staging tokens, host-local runtime storage owned by the GUI for live records, and leave scripts and history in client state. Preserve SSH shot discovery. Test PID reuse, stale files and overlapping scans. Shared-home exposure is conditional.

## WIN-033 - Window status is a positional sentence

**Hygiene hunt, window.**

- **Status is a multi-consumer positional sentence.** Report::publish writes width, height, requested, active and free text. check parses two floats, change checks token four, command::status splits again and requires literal ok. NaN or infinity can parse and be saturated to integer dimensions in layout.rs. The generic read applies the Lua source limit and UTF-8 advice to window reports too. A malformed report can block every check or undo. Use a bounded typed report with finite dimensions, revision fields and a result enum, render text only at the CLI. Validate corrupt, missing and extra fields, and distinguish stale from live invalid data.

**Design hunt, window.**

*Window discovery depends on a layout diagnostic string*

High confidence. live.rs Report::publish writes width, height, requested, active and either ok or free text. Files::windows returns pairs of Strings. Files::check parses the first two words as floats, Files::change checks word four for guarded undo, live/command.rs status skips two and requires exactly requested, active, ok. Master Inspect passes through raw pairs. The checks intentionally ask different questions, but each owns a piece of the grammar. Files::windows even uses the Lua source reader and size limit. A diagnostic exactly equal to ok is indistinguishable from success.

Desktop::watch_layout stores Result<Report, _> and reassigns report.and_then(... r.publish(...) ...). One write failure drops the Report, removes its registry files in Drop and leaves an Err that can never return to Ok within that loop. The window can keep rendering and polling while invisible to check, status, tree, meters and shot. Discovery can then report a save with no live window. The registry is also created after startup, and status enumerates a fresh set each retry. A disappearing pending window can turn a wait into a no-window success. Decide explicitly how to report departure during a wait.

Extract a window registry independent of layout editing. Keep the live lease through a failed publication, retry status separately and expose a live window with missing or stale status. Use a typed WindowId, logical viewport, requested and active revision variants including Emergency, and evaluation result. live/shot.rs select and live/tree.rs command independently require a sole window or matching --window PID. They agree on selection, differ on diagnostics and share no owner. Put selection in the registry. Keep human status formatting at the edge.

## WIN-034 - Layout file names and history depth are repeated

**Hygiene hunt, window.**

- **The path and history inventory is distributed.** live.rs path, remember, pop_backup, reset, change and publish_pair and live/command.rs Inspect repeat previous.lua, undo-N.lua, edit.lock and the 7 older slots behind the documented 8. main.rs owns the log basename, live/shot.rs owns shots, and Settings uses string preference keys. Introduce a GUI paths type rooted once in AppPaths::gui_directory, with history depth and one slot iterator. Extend brokkr.toml profile-file-paths-come-from-shepr-paths or seal the basenames locally. The history walk test already verifies the current count. Keep user-specified shot output and candidate paths caller-owned.

## WIN-035 - Layout files behave differently behind symlinks and without procfs

**Hygiene hunt, window.**

- **Read behavior depends on procfs and symlinks.** live.rs read uses platform open_regular_file, which pins and reopens through /proc/self/fd. Missing procfs causes a contextual refusal even for plain source. A symlink is followed for read but replaced or moved as a link by apply or reset. A relative target can subsequently change underneath history. is_symlink in the NotFound guard also hides stat errors. Document or explicitly reject unsupported override kinds and test dangling links, link target changes and reopen errors. The platform helper already protects against blocking FIFO opens.

## WIN-036 - The layout command mixes output channels and trims data

**Hygiene hunt, window.**

- **The CLI has inconsistent result channels.** live/command.rs cli emits all errors on stdout, trims trailing whitespace even from default source and actual shot paths, and omits meters from the unknown-command hint. shot accepts OS byte paths but display() is lossy. A valid path ending in spaces is printed incorrectly. master needs stdout on failure because shepr-server/app/master/process.rs layout reads it. Separate machine, raw source/path and operator output contracts. Test byte round trips, trailing spaces and failure streams. The private master reader uses take(EDIT_BYTES) with no sentinel byte, so a valid prefix ending at the cap can hide trailing data. Test a padded valid prefix plus another byte and refuse overflow explicitly.

## WIN-037 - The window accepts any sibling layout worker

**Hygiene hunt, window.**

- **Matching sibling is assumed.** layout.rs evaluate derives shepr-layout on each call and shepr-layout/lib.rs accepts any compatible JSON Result from that path. shepr-layout/main.rs has BUILD_ID for --version but no handshake. A window surviving installation can evaluate with a different worker, and CLI acknowledgement can compare identical tokens across builds. The parent deserializes public Node, Size and Style without rechecking decoder invariants. Give the private worker request and reply a build identity and refuse mismatches before consuming the result, retaining the last good layout. Test a mismatched fixture. No cross-build compatibility layer needed.

## WIN-038 - Layout limits live in several places

**Hygiene hunt, window.**

- **Limits are only partly centralized.** shepr-layout/limits.rs owns most budgets, but lib.rs embeds ChildBudget 2, main.rs diagnostic takes five extra lines, decode.rs clips labels to 64 bytes and repeats 9..28 and 0..24. layout.rs owns 960 by 600 and 160 by 84 separately from main.rs minimum window 360 by 240. docs/layout.md repeats source, depth, nodes, cost, deadline, memory, dellingr version, style ranges, geometry, undo and timing. The version agrees with the exact Cargo.toml pin. Move semantic bounds into named policies and check the guide against them. Existing layout_manual_runs_at_both_sizes and shipped_layouts_and_styles execute example branches, not the prose constraints. No separate defect found in the three example scripts, their deliberate breakpoints, or frame.rs decoration handling.

## WIN-039 - The layout worker can panic on its arguments

**Hygiene hunt, window.**

- **The worker's private argument contract can panic.** main.rs checks --version with args_os then run uses std::env::args, which panics on non-UTF-8 argv, and ignores surplus arguments. The GUI emits exactly two decimal integers, so this concerns direct or erroneous invocation. Parse two OsStrings fallibly and reject extras. Test invalid bytes and wrong arity.

## WIN-040 - Layout failures are attributed by guesswork

**Hygiene hunt, window.**

- **Time and failure attribution.** shepr-layout/lib.rs evaluate fixes its own Instant deadline and labels any unsuccessful exit a possible memory limit. Its timeout hint picks the first loop word, including comments. main.rs diagnostic has a second heuristic for returned values. Startup or supervision overhead can look like a script fault. shepr-layout/tests/layout.rs layout_limits_do_not_poison_the_next_run waits on a real free loop and checks literal 500ms. Keep one actual containment test, inject a runner and deadline for classification tests, and distinguish observed termination from speculative script advice. live.rs initial also retries the same embedded source if there was no override and the first evaluation failed, and discards the second cause when both fail. Test the fallback chain and show which layout is active.

## WIN-041 - Shot and tree implement the same socket twice

**Hygiene hunt, window.**

- **Two local socket implementations.** live/shot.rs and live/tree.rs independently hash the state path, format Linux abstract addresses with PID, select a window, bind, accept and implement errors. shot lists candidates, tree gives a generic selection message even to meters. Aliases of the same state directory can discover the same reports but hash differently. Abstract sockets require a shared network namespace. Both listeners silently return on bind or accept failure and ignore response write failures. Use a common GUI request service with typed operations, shared selection and address identity, explicit listener health and retry of transient accept failures. Test ambiguous selection, aliased roots, collisions and failed writes. The Linux-only transport itself is intentional.

## WIN-042 - Shot and tree requests lack deadlines and byte limits

**Hygiene hunt, window.**

- **Timeouts and size bounds are one-sided.** Both clients call blocking connect_addr before setting timeouts. SHOT_TIMEOUT also controls tree. A per-read timeout does not impose a whole-response deadline. tree reads arbitrary JSON to a String, shot reads an arbitrary reply, and both listeners service clients sequentially. shot captures the frame before reading or validating the requested output path. Saving on a slow mount can outlive the CLI timeout. The shortcut's live.saving and socket listener serialize only their own callers, allowing two readbacks despite the module comment. Give each operation a byte budget and deadline, admit one readback per window after parsing, and distinguish unknown save completion. Test stalled clients, slow writes and simultaneous shortcut and CLI requests.

## WIN-043 - Reading meters exports the whole window tree

**Hygiene hunt, window.**

- **A meters read exports the whole desktop to the client process.** live/command.rs invokes tree::command then extracts meters. live/tree.rs snapshot includes accessibility data, startup, layout errors, status and every terminal cell symbol. It ignores the `HIDDEN` flag checked in terminal.rs Tile::paint and clipping. A synthetic hidden cell is sufficient to show the difference. I did not verify which real programs produce such cells or what GPUI includes from private output. A snapshot error becomes JSON with error, accepted as successful tree output and misreported by meters as missing samples. Give meters a narrow response, type success and error, and test with sentinel terminal and draft text. Document tree alongside the shot privacy warning, and test concealed and clipped cells. I found no direct logging of login answers, private output or drafts in this scope. Full pictures on explicit request are documented.

**Design hunt, window.**

meters.rs observe formats every sample into a String before crossing the watch channel. Meters::start stores a spawn failure in the same sample field. figures wraps either in the text mode. menus/mod.rs disabled sees either as copyable figures. live/tree.rs snapshot embeds the string in the accessibility tree. live/command.rs meters fetches and parses the entire tree, including visible terminal text, to extract it. tree::listen sends a JSON error object on snapshot failure, while tree::command accepts any JSON value as success. A meters request can then report "Enable performance meters" for an unrelated snapshot error.

Give the observation socket a typed request and result for tree and meters. Preserve Disabled, AwaitingSample, Failed and Sample, including independent GPU and VRAM scopes and lost journal intervals. Format once for overlay, copy and CLI, and avoid collecting terminal text for a meters read. Keep the demand-driven screenshot worker and the sampler's separation from drawing. Move shot and tree out of the layout watcher once the registry is independent.

## WIN-044 - Painted cells, clicks and the tree use different geometry

**Hygiene hunt, window.**

- **Tree geometry mixes frames.** live/tree.rs uses a stored painted frame and origin but computes a new Grid from current settings and window scale. terminal.rs paint rounds physical origin while tree multiplies without rounding. input.rs mouse similarly takes current Grid, self.grid and an independently stored painted origin. Fractional scale, font change or resize can disagree near edges. Store the snapped transform, clip, destination and frame together at paint and use the same conversions for inspection and hit testing. Test fractional scales and a settings change before the next paint.

**Design hunt, window.**

*Paint should publish one terminal coordinate transform*

High confidence in inconsistent arithmetic. terminal.rs Grid::paint rounds logical origin times scale to a device pixel. main.rs Desktop::panes stores the original logical bounds origin separately from painted Surface. input.rs mouse subtracts that unsnapped origin, constructs a new Grid, floors the scaled delta and sends one-based x and y with self.grid. live/tree.rs snapshot multiplies the unsnapped origin by the current scale and reconstructs cell size from current settings. A device origin of 10.6 paints at 11. At the boundary 11 plus one cell this particular rounding direction still floors to the expected cell, but an origin of 10.4 paints at 10 and a pointer at 10 plus one cell floors to the previous cell. Fractional scaling can expose this. I did not measure compositor coordinates.

Publish PaintedTerminal containing the exact snapped origin, scale, cell and frame extent alongside the displayed destination. Use it for hit testing, IME position and accessibility bounds. Keep the requested next HostGeometry separate. Reuse shepr-core geometry and the existing HostPixelExtent conversion in shepr-client/shell/window.rs native_input. Test fractional origins on both sides of half a pixel and a font change before the next frame. Keep terminal/palette.rs theme and indexed sharing the same palette, the per-cell advance discipline and the paint-time receipt. Those already have the right owners.

## WIN-045 - Approval paint evidence can outlive its view

**Hygiene hunt, window.**

- **Paint evidence can outlive the view.** show_master(false) changes open and requests refresh but does not itself clear painted_approval. clear_page does that later in Master::update if still closed. main.rs content can also replace chat with a login dialog without calling review. speech_target checks open and the stored revision, not the current visible frame. Conditional risk during rapid transitions, since other recording checks can also intervene. Invalidate on leaving or obscuring review and grant a new token only on a visible paint. Test close and reopen before poll completion and login over a proposal. I did not test speech delivery.

## WIN-046 - Mutation answers wait behind transcript loading

**Hygiene hunt, window.**

- **Acknowledgement, index and live page share a serial poll.** master/mod.rs poll waits for Status, all Turns chunks and Recent or Read before returning the mutation result to Master::update. A later error interrupts follow even if Say succeeded. Master::new cannot receive another command during that sequence. On initial load and after clear_page it indexes the entire transcript, and navigation/mod.rs retains every Owner index in turns despite a 12-page event cache. A long history increases memory and delays even the newest page and interrupt. MASTER_REPLY is per request, not per refresh. Split acknowledged commands and live state from cancellable paged history work. Test a huge sparse transcript and delayed Turns with immediate interrupt and new live reports. Keep page cache and turn-index budgets separate.

## WIN-047 - Master pages are validated inconsistently and mix coordinates

**Hygiene hunt, window.**

- **Page validation is inconsistent.** master/navigation/mod.rs fetch checks id and checked_sub before admitting a page. master/mod.rs poll checks a revision lower bound, update checks equality, Chat::page directly subtracts events.len() from end. An impossible length can panic in checked arithmetic or produce an invalid start. A wrong variant in a page response can also just produce no page and repeated polling. Turns order and range are assumed by partition_point in navigation. A matching healthy server should satisfy these assumptions. Introduce a checked page constructor parameterized by the requested cursor, separate historical before from current conversation revision, and validate ordered turn indices. Test malformed and concurrently advanced replies.

**Design hunt, window.**

*Separate a live conversation, a page range and an editor*

High confidence. master/mod.rs Chat owns id, optional summary, end, parallel events and times, stream, turn navigation, parsed answers, private output, draft, caret, decision revision, editor, submission, review and jump. Poll.page is (usize, Page) where the number is an exclusive end. Navigation.pages is VecDeque<(usize, Page)> where the number is a start. Page.conversation.revision can be newer than a history page's end. Chat::page subtracts lengths directly, fetch uses checked_sub, Chat::history and Chat::requested reconstruct start again. Navigation::resize adds a synthetic streaming row. rail.rs Rail.hover is an index into turns, while Navigation.step is an event row. These are different coordinates.

Give a conversation a typed revision and an indexed page with a checked range and timestamp lookup. Keep a live head separate from the bounded historical cache. Put turn offsets, answer cache eviction, history loading and stale completion checks with that cache. Navigation should own ListState, the rail, follow mode and measured positions. In particular Chat::load currently checks only id and row on completion. Clearing and reopening the same chat can reuse both. Give outstanding loads a visit generation. Preserve the good separation that a history page never replaces the head used for decisions. Keep private output out of the shared event and Markdown model.

Move draft, caret, anchor, decision binding and history into a real draft editor. Most methods in master/editor.rs are on Chat while Editor owns only part of a snapshot. Chat::recover, send_at and speech_with_original all perform their own multi-field edits. Have the editor return effects for cancellation, primary selection and repaint. One concrete edge is that speech_with_original inserts original through replace, which contracts CRLF, then uses original.len() to replace the inserted range. If CRLF reaches this API, the range can exceed the inserted bytes or consume a neighbor. I did not check whether the dictation producer can emit it. Return the actual normalized range from insertion.

## WIN-048 - One failed history read blocks unrelated rows

**Hygiene hunt, window.**

- **History errors lose the reason and block unrelated rows.** navigation/mod.rs Chat::load sets failed to Some(row) on any Err, losing the actual error. All future loads, including rail previews, stop until Retry history clears the flag. A hover failure can block scrolling at a different row. Master/navigation/rail.rs looks for a reply only among cached events in the next 31 positions, while fetch initially asks up to row + 16 and the server uses recent(before,32) with byte trimming. A blank preview can mean an unloaded reply. Keep a scoped failure with a cause, use a typed preview read or expose missing data, and test failed hover then unrelated scroll and a long turn.

## WIN-049 - Draft, undo and expanded rows have unrelated limits

**Hygiene hunt, window.**

- **Recovery copy and history each have limits with different lifetimes.** master/editor.rs History::push bounds snapshots, but replace accepts a clipboard or IME string of any size, and snapshots clone the whole active draft before trimming. oversized_paste_can_be_shortened_and_sent explicitly requires editing over the send limit. Keep that behavior with a distinct working-memory bound and refusal before replacing the selection. Chat::recover in master/mod.rs also prepends to existing typing. Test a large paste, a recovery merge and undo memory. master/view.rs expanded report indices survive page eviction, since navigation/mod.rs evicts cached answers only. They can grow with visited history until clear_page or a changed live start. Tie purely page-local display state to eviction or document its lifetime.

## WIN-050 - A corrected dictation can replace the wrong range

**Hygiene hunt, window.**

- **Original and normalized lengths can disagree.** master/mod.rs speech_with_original inserts original via Chat::insert, then uses start + original.len() in replace. master/editor.rs replace normalizes CRLF to LF. An original containing CRLF followed by a correction can overrun the new draft or consume following text. I did not prove a current decoder supplies CRLF. Have the insertion return its actual byte range and test a normalized insertion before non-ASCII text.

## WIN-051 - Transcript times are ambiguous local times

**Hygiene hunt, window.**

- **Displayed time comes from ambient local settings.** master/view.rs local_time calls TimeZone::system for each conversion and suppresses unrepresentable timestamps. navigation/rail.rs separately formats previews without offset, while the full time tooltip includes it. A remote server's events can display as a different local day and repeated daylight-saving hours can be ambiguous. This may be the desired local display. Inject a display zone and shared formatter, test a repeated hour and an out-of-range epoch, and specify the convention in the guide.

## WIN-052 - Window commands are matched as strings in several tables

**Hygiene hunt, window.**

- **String dispatch is replicated.** shepr-config/keybinds/window.rs `DEFAULTS`, input/commands.rs `LOCAL`, `TRANSCRIPT`, master_command and local_command, input.rs keyboard, menus/mod.rs Run, disabled and master_only_allows_reviewed_commands each carry part of the roster. master_command currently lists every `LOCAL` and `TRANSCRIPT` item. Its default refusal is useful for future additions, not a reason to delete the safety check. The test keys policy by English labels and misses synthetic New session. Use an exhaustive command enum with binding name, scope, eligibility, label and speech permission. Test roster parity against defaults and the documented table. docs/config.md already lists toggle_speech and toggle_speech_master twice.
- **Keyboard and menu authorization differ.** input.rs keyboard dispatches allowed prefix workspace navigation from Master and menus/mod.rs dispatches allowed workspace commands, but the direct shell binding branch in Master only consumes them. Ctrl+Tab can therefore be reserved without doing what the menu label suggests. Ctrl+Shift+Z has a literal Zoom exception for redo. Ctrl+1/2 in master/mod.rs are hard-coded session choices that a configured shell binding can consume first. Drive all paths through one context-aware resolver and test direct, prefix, menu and remapped collisions. If differing behavior is intentional, expose it in key hints.

**Design hunt, window.**

*A command should carry its identity, scope and availability*

High confidence. shepr-config/keybinds/window.rs `DEFAULTS` names window actions and window_label looks them up. input/commands.rs `LOCAL` and `TRANSCRIPT` independently enumerate names, labels and a spoken flag. master_command repeats every current name. Desktop::local_command and master/navigation/mod.rs target and navigate_transcript dispatch strings with catch-all cases. input.rs keyboard resolves names again. menus/mod.rs Command::list turns them into Run variants. The menu test master_only_allows_reviewed_commands reproduces policy using English labels and misses the synthetic session row. The listed local and transcript names agree today. The shell already has typed KeybindAction and WindowCommand generated from keybinding_rows.

There is an actual difference for workspace navigation. In Master, keyboard allows master_navigation for prefix actions. For direct shell shortcuts it consumes even PreviousWorkspace and NextWorkspace without dispatch. The command palette allows those actions and indexed workspace switches. Default Ctrl+Tab is direct. The comment says direct shortcuts are reserved. Preserve that distinction explicitly if intended and avoid advertising a key as executable in a mode that only reserves it. Desktop::disabled and local_command also independently decide limits, meters, next-machine and attention availability. Attention already uses next_blocked in both places. Next-machine scans twice. Run::Local("commands") is disabled in its own menu, while the keyboard path requires a terminal destination and open_commands additionally requires focus.

Define typed native and transcript actions in the binding vocabulary, parse TOML names once, attach presentation metadata in the GUI and use an exhaustive resolver taking input source and current view. Return executable action, reserved key, or unavailable reason. Keep spoken eligibility explicit and default closed. Pass a named CommandContext in place of sidebar.rs command_counts returning three usize values unpacked into shepr-client/shell/window.rs disabled_reason. Include the session action in the same inventory. Test the matrix of direct, prefix and palette behavior, including reset and Master redo.

## WIN-053 - Panels, popups and input disagree about who has the keyboard

**Hygiene hunt, window.**

- **Paint and command policy live in several overlays.** Desktop::pane_input, main.rs render modal, content, input.rs commit and EntityInputHandler::paste, master/jump.rs jump_obstructed and master/review.rs ready enumerate overlapping but different sets of panels, login, usage, settings and composition state. For example commit checks usage, settings and menus before Master but never checks login itself. Ordinary terminal input has a separate pane_input guard. A delayed IME commit during a dialog depends on GPUI routing. Use one modal state projection with named capabilities, then table-test transitions including composition while login appears. I did not reproduce misdelivery.

**Design hunt, window.**

*Local popups have keyboard ownership but can pass other input to the pane*

High confidence in the different gates, medium confidence in which GPUI event sequences reach them. main.rs pane_input excludes Master, settings, usage, command menu and login/restart. Menus::open means a command destination exists. A local sidebar popup instead lives in menus.popup.local. menus/popup.rs popup_open includes it and shell context menus. menu_key consumes popup keys. Desktop::render considers a popup modal for title gestures, Desktop::content cancels jumps for it and master/review.rs excludes it. pane_input omits it. input.rs EntityInputHandler::paste and commit also omit it and can reach send_input with a painted surface. Focus may remain on the underlying terminal. Shell-owned panels intentionally need a path to their own input.

Represent the local input owner explicitly. Resolve keyboard, IME commit, paste, mouse, focus reporting and review visibility from that owner and the painted shell destination. Give separate capabilities to local popups and shell dialogs. Keep reset outside Lua. Exercise primary paste and compose completion during a local popup and a server context menu. Also replace popup.rs rows guessing every disabled panel row means "Zoom needs at least two panes" with a reason supplied by shepr-client's WindowButton producer. Today the button preserves enabled but loses why.

## WIN-054 - Font sizes, families and colours are repeated

**Hygiene hunt, window.**

- **Typography and palette have repeated baselines.** settings/mod.rs Role::default_size defines 16, 14 and 15, heading, ui and chrome_title repeat divisors or offsets, Style::default in shepr-layout/lib.rs repeats 14 and 12, usage.rs details scales from 12. Body 10 yields implicit small 8 while explicit Lua minimum is 9. That follows the current guide but is easy to confuse. "shepr Emoji Set" occurs in fonts.rs symbols, settings/mod.rs load and terminal.rs Tile::layout. GUI chrome repeats colors including 0x78d5bd in main.rs, sidebar.rs and terminal/palette.rs, and default hover 0x334253 in tabs.rs drag. Some fixed colors intentionally keep native controls independent of Lua. Name the baseline sizes, bundled families and fixed roles, keep explicit overrides distinct and test minimum, default, independent overrides and missing families. The ANSI theme and painted indexed colors already share indexed(). No separate issue found in terminal/strokes.rs.

## WIN-055 - Font checks and fallbacks can miss glyphs silently

**Hygiene hunt, window.**

- **Font coverage and failures are inferred.** settings/mod.rs fixed samples M, i, W, 0, space and dot at 32 px with exact advance equality. A partially proportional face can pass, or a missing glyph can exclude a family. terminal.rs Grid::new silently substitutes a 0.6 advance, snapped uses 1.4 line height, and Tile::glyphs drops every paint result. Tile::layout reshapes bundled substitutions using the originally selected face, including the emoji face. A missing symbol can stay missing on a minimal host. Centralize metrics and fallback selection with explicit final bundled face, test a sparse and a proportional face, and count or rate-limit rendering failures without logging glyph text. Actual platform fallback is unverified.

## WIN-056 - Window settings use the voice preference store

**Hygiene hunt, window.**

- **Settings storage crosses the wrong boundary.** settings/mod.rs imports voice::preferences for all font sizes, families and flags, including vector-text and meters. The helper resolves paths and creates the directory on every read, uses unrestricted fs::read and writes synchronously via publish_private. A malformed large preference or slow state mount can block Desktop construction or an input handler. Flag keys are repeated for load and save. Errors are retired by substring matching human text with contains(key). Move the common preference store above both features, inject its root, use typed keys with bounded regular-file readers and keyed errors, and serialize saves away from the UI. Test independent bad values, special files, overlapping saves and preservation of unrelated errors. The documented per-preference fallback is intentional.

**Design hunt, window.**

High confidence. settings/mod.rs imports voice::preferences for font families, sizes, vector text and meters. Role::file uses a boolean for size versus family. save_flag and set_font clear old problems by substring search over rendered errors. Extract a window preference store with typed keys and keyed problems, retaining requested versus fallback faces and the incremental terminal font scan. Let voice consume that store. main.rs also constructs voice::Root around Desktop. The application composition root belongs with window startup. I did not review the voice implementation.

## WIN-057 - Meter labels can overstate their data

**Hygiene hunt, window.**

- **Meter labels can overstate precision.** meters.rs observe prints "last / worst 5s" independently of limits::METER_HISTORY and docs/config.md. A journal loss suppresses FPS only, leaving incomplete peak figures labeled as usual. resolve_for_client().ok().flatten() conflates invalid path policy with no server sample. Meters::start installs Running even on spawn failure and a terminated collector can leave the last sample indefinitely. Expose sample age, partial data and startup failure explicitly. Derive the label from the duration and test a lost batch, collector death and failed spawn with a fake sampler. shepr-platform/meters already uses sysconf for page size and ticks. I found no fixed core-count assumption in the CPU calculation.

## WIN-058 - Window timing reads the clock in decision code

**Hygiene hunt, window.**

- **Timing is scattered despite limits.rs.** live/command.rs status samples Instant and sleeps, live.rs poll sleeps for settle, master/editor.rs replace samples typing time, master/markdown.rs copy_button samples expiry, master/navigation/rail.rs flash polls elapsed using terminal BLINK_STEP, meters.rs observe samples several instants and session.rs dispatches freshly sampled times. main.rs uses four blink phases while terminal.rs interprets halves and parity. Session runtime worker_threads(2), popup drag threshold 5 px in menus/popup.rs and review reserve and minimums in master/review.rs are examples of tunables outside the numeric-const gate. Keep real clocks at I/O owners, pass now or scheduled events into decisions, separate rail expiry from terminal blink and name the tuning policies. Extend brokkr.toml client-clock-is-injected to cover GUI logic and elapsed reads. Use virtual-time tests for settle, ack, copy expiry, typing grouping and blink transitions. The existing numeric-const and duration rules cannot catch arbitrary inline arithmetic or prose.

## WIN-059 - A queued mutation has no displayed target and any reply settles it

**Design hunt, window.**

*A queued mutation has no route, and a successful transport reply can erase a draft*

High confidence in code, conditional impact for malformed responses. In master/mod.rs Master::new queues bare API Commands. The loop samples Route::current when it picks up a command, possibly after a long poll. Route::send pins one WindowTarget for that exchange. session.rs drive and the endpoint hub validate that target. They cannot compare it to the connection on which the decision was displayed. Master::update records only boot and uses a boot change to stop a jump. A reconnect to the same boot has a new generation. The TUI in shepr-client/shell/master/mod.rs pump_master, reroute and master_status invalidates readiness on a target change. Both clients also independently find HOST by case-insensitive label, in that module and sidebar.rs Navigation::master_target. They agree on the lookup.

In poll, every Ok(reply) sets sent even if the result is unrelated. Master::update then drops submitted. A subsequent Status failure is independent. The TUI Chat::receive requires a MasterPage for the same id, an advanced revision and matching Owner or Held text for a submitted order. shepr-web/master.rs handle requires a MasterPage but checks only the first event kind for following. All three distinguish InvalidRequest from ambiguous response errors. The native path also maps failure to enqueue or a dropped oneshot to EmptyResponse, losing the distinction between definitely unsent and possibly sent. Chat::page later clears an uncertain submitted tuple on matching text at an index. That tuple lacks conversation id, and update deliberately retains it across an id change. A matching event in another conversation can thus consume the restore copy. Even within one conversation identical text from a different sender is weak evidence. It does not arm a follow here.

Give shepr-client a Master route lookup over endpoint views and a pure exchange model. Queue a mutation with its displayed target, conversation and revision. Allow reads to refresh after reconnect. Require fresh evidence for a mutation on a different route. Separate NotDispatched, Refused, Unknown and Acknowledged from the next read result. Bind the local restore copy to a submission identity. Return that identity from the server on acceptance and use it for reconciliation. Preserve the current draft independently while a send is pending. Test disconnect before enqueue, disconnect after dispatch, malformed success, accepted send followed by lost Status, and an identical order in another conversation. No automatic replay.

## WIN-060 - An automatic pane visit forgets which order it belongs to

**Design hunt, window.**

*An automatic pane visit forgets its order during verification*

High confidence in the state loss. The observable race depends on timing. In master/jump.rs Chat::requested checks the latest owner index against nav.turns.last(), scans Running plus Report and checks tail following. Desktop::visit replaces Follow::Order(index) with Follow::Opening. The callback checks navigation generation, obstructions and target. sidebar.rs Opening and check_chat_pane then carry a navigation number, target, pane, two flags and a timer. Neither phase retains the order. master/mod.rs Master::update can install a newer Owner in the same conversation without changing navigation. A delayed successful check or paired frame can therefore take focus after another client starts a new order. A new session without a new Owner also leaves the previous index last. shepr-server/app/master/history.rs Thread::push indexes only Owner. The TUI Follow::candidate in shepr-client/shell/master/follow.rs rejects subsequent Owner, Held and NewSession in the visible suffix and checks the candidate again after its probe. shepr-web/assets/app.js followRequest and update invalidate on later owners via navigation. The three answers differ. An independent receipt advancing the revision should leave the same order eligible.

There is a second race in master/mod.rs. If Status advances but Recent returns a still newer revision, update requests another read. If a draft-only Read races a new event, poll can instead leave out.page empty. Preserve the distinction between an inconsistent read and a consistent page with no candidate in the model. The recent page is bounded. The turn index can establish the last owner but cannot supply an evicted action/report pair.

Move Opening, arrival and the frame handoff from sidebar.rs into master/jump.rs. Use a visit with Manual or Automatic(order identity) origin and phases Verifying, WaitingForSnapshot, WaitingForFrame, Failed. Preserve the single send and frame-boundary checks. Check that the same turn is still current on every automatic transition, including the final callback. Keep manual history links separate. Tests should interleave a second client's new order, held message, session boundary, receipt-only progress, local typing and pane removal at each phase. Existing jump tests exercise sender ownership and cancellation. Add a case that changes only the transcript during Opening.

## WIN-061 - The layout document can represent invalid layouts

**Design hunt, window.**

*Make the worker return a validated layout and a structured diagnostic*

High confidence in the representation. shepr-layout/decode.rs Tree verifies depth, count, nonempty groups, one panes leaf, stretching ancestry, exclusivity of combined and split lists, bounds and RGB. shepr-layout/lib.rs exposes freely constructed and deserialized Node, Content, Size, Layout and Style. A root carries a meaningless size. A zero weight, two pane leaves or an empty group are representable. layout.rs Plan::place assumes those invariants for weight accumulation, residue and the unique pane rectangle. The current worker is trusted. I found no Lua path around Tree. The opportunity is to keep future Rust producers and transformations honest.

Put a checked document constructor and read-only traversal in the library. Use a root content and sized children, bounded weights and lengths, and an explicit panes-only constructor for emergency startup. Let the VM adapter attach paths to construction failures. Make worker dimensions one named logical size and take the existing shepr-core AbsolutePath for the worker executable if the dependency edge is admitted. The GUI currently converts GPUI dimensions to adjacent u32 arguments and evaluate checks &Path at runtime. Keep VM operations, global restrictions and resource limits in the supervised process.

decode.rs emits anyhow prose. shepr-layout/main.rs diagnostic splits that prose on punctuation and searches for English fragments to guess a field or widget. lib.rs evaluate maps distinct ChildEnd cases to String and guesses a timeout line from loop words. live.rs poll then treats workers busy like a stable invalid script and may never retry unchanged input. Carry failure kind, tree path, optional offending literal and exact or candidate location separately. Preserve budget exhaustion as retryable with bounded backoff. Keep timeout attribution explicitly approximate. The deadline, process isolation and last-good-layout behavior are sound boundaries.

## WIN-062 - Layout style mixes overrides with resolved values

**Design hunt, window.**

*Style has two meanings and four representations of font intent*

High confidence. shepr-layout/lib.rs Style stores font, small and two explicit flags. decode.rs style sets the pairs independently. settings/mod.rs Settings::apply mutates the worker result in Desktop::new, Desktop::accept, set_font and the review style path. chrome_title still consults explicit_font after resolution and settings/panel.rs displays overrides. A literal font equal to the default must stay distinguishable from omission. The worker and GUI already have tests for that distinction. An inherited small size can be 8 when Body is 10, while an explicit Lua small must be at least 9. Applying the worker's range to resolved sizes would break this.

Keep optional overrides in a layout specification and produce a distinct resolved native style with title policy, body, small and usage orientation. Derive it from immutable layout and settings. Keep the independent override cases in the tests. The retired Voice widget is still parsed in decode.rs, absent from the diagnostic vocabulary, hidden by layout.rs and handled in main.rs. Remove the dead slot at the grammar boundary if old Lua support is intentionally dropped. Otherwise consume it there with an explicit collapse rule.

## WIN-063 - The sidebar module also owns pane transitions and shared drawing

**Design hunt, window.**

*Sidebar is a fleet projection, a row builder and a pane transition controller*

High confidence. session.rs drive builds a tuple cache key over presented endpoint, snapshot identity, target, status, machine, preview and diagnostic. sidebar.rs Navigation::read traverses endpoints again, maps agent snapshots by endpoint and pane, then joins session.agents() back to those maps. shepr-client/shell/window.rs window_agents already iterates ordered rows with row.agent. Expose the needed agent evidence with that projection if available, and place its invalidation key next to the projection. Keep collision labels and formatting native. Do not rebuild on surface-only updates.

Navigation::reveal independently counts machine and workspace rows and adds one for the `AGENTS` header. Desktop::sidebar builds that sequence with the same widget conditions. They agree today. Produce a single ordered row model including headings and derive reveal offsets from it. Space.directory is populated only for collisions. sidebar labels, tabs.rs tab width, tooltip and Strip.shown's count of wide tabs all infer collision from presence of a path. Use an explicit disambiguation variant and a named strip measurement key. tabs.rs Drag captures an index at drag start and compares it to the drop target's current index. A concurrent reorder on the same WindowTarget can change which side is chosen. Resolve both IDs against one current ordering or cancel an obsolete drag. This needs a concurrent-client test.

Move pane arrival to the visit controller described above. Move shared native primitives line, title, muted, dot and Hint out of sidebar so Master, usage, tabs and settings need no sidebar dependency for typography. Navigation::read also determines queues from a.agent.label() matching claude or codex. shepr-detect/manifest.rs agent_prompt_row recognizes those two by Agent variant. Use a typed agent capability for the client hint. Keep the separate foreground, prompt and blocker checks in shepr-server/server/pane_input.rs dictate. A hint cannot authorize Enter.

## WIN-064 - The session bridge keeps three untyped request maps

**Design hunt, window.**

session.rs drive also multiplexes three request maps with bare u64 keys. Master allocates a local counter and retains WindowTarget, names and interrupts use caller ids and keep only senders. Only Master prunes on target loss. The hub already checks connection and request identity. Keep those checks. Give the bridge typed pending requests with target and cancellation, distinguish failure before dispatch from a lost answer, and let the bridge own completion on disconnect. I did not find a demonstrated cross-map collision.

# How each report spells its paths

**Defect hunt, window.**

Static review only. I did not build, run tests, start a window, contact a server or exercise a compositor. The examples below are traces through the code, not observations from live runs. Paths are relative to crates/shepr-gui/src unless qualified. Confidence is high unless noted.

**Hygiene hunt, window.**

Static review of the native window, its layout worker, the example layouts and the layout guide. Paths below start at crates/shepr-gui/src unless qualified. Other crate names refer to crates/<name>/src. I followed shared contracts into client, server, platform, config, API, paths, web and the CLI. I looked at the preference helper used by Settings across the voice boundary. I did not audit dictation or the shared endpoint loop themselves.

These are independent findings in traversal order. Confidence is high about the source behavior unless marked conditional. Examples of failure sequences are reasoned from the code. I did not build, run tests, open a window, contact servers, inspect host settings or check the installed GPUI, SSH, Claude or filesystem behavior. Checks below are proposals. Existing tests named below were read only.

**Design hunt, window.**

I would change three boundaries first. Bind Master actions to what the window showed, carry the identity of a submitted order through pane arrival, and separate saving a layout from proving which windows accepted it. All three currently discard evidence and try to recover it later.

Paths below start at crates/shepr-gui/src unless qualified by crate. Other crate paths start at their src. This was a static review of the native window, the layout worker and the three Lua examples. I followed selected questions into the client, API, server, web assets, configuration and detection code. I did not run anything, inspect live files, audit dictation internals, verify third-party behavior or exhaustively review the other clients. High confidence means the branch or representation follows directly from the source. Timing and user-visible effects that need a running window are called out separately.

# What the hunters would keep, and what they did not check

**Defect hunt, window.**

- I found no additional definite defect in the supervised evaluator's cost, depth and size checks, the three example scripts, terminal glyph and palette drawing, the font picker, meter calculations, or picture file creation. I did not exercise real fonts, GPU timing, SSH dialogs, worker timeouts, or the wire transport. I followed shared client, server and local GPUI code only where needed to check window behavior.

**Hygiene hunt, window.**

I found no production write into another tool's cache, another checkout or a build output directory in the reviewed paths. The intended writers are the client GUI state owner for settings, log, scripts, history and default shots, the platform/remote runtime owner for the temporary login socket, and the caller for explicit image output. Existing file tests use ScratchDir. I found no reason to move the example files or bundle additional layouts. I did not establish a lock held across an async suspension, a raw process-environment mutation, a need for another platform abstraction, or another retired widget beyond Voice. No claim of exhaustive dead-code detection without a build or runtime coverage.

**Design hunt, window.**

1. Add transition tests for the session menu, stale automatic visit, ambiguous delivery and recovery races. Extract the Master exchange and visit state machines before changing presentation.
2. Give the layout store explicit source origin and commit outcomes. Separate window discovery and acknowledgement, then unify effective layout planning. Preserve the supervised worker boundary.
3. Introduce the command and input models, the painted terminal transform and the typed report/page model. Move the remaining UI pieces behind those boundaries. Keep the shared endpoint loop, Markdown parser, usage account selection, terminal palette and worker supervision in place.

These are source-based recommendations. The timing-sensitive cases need isolated window scenarios, especially paint masking, fractional scale, popup IME handling, dragging across virtual rows and concurrent pane arrival. No runtime reproduction is claimed.
