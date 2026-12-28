# Native window defect hunt

Static review only. I did not build, run tests, start a window, contact a server or exercise a compositor. The examples below are traces through the code, not observations from live runs. Paths are relative to crates/shepr-gui/src unless qualified. Confidence is high unless noted.

## 1. Commands can send a waiting order without showing it

AGENTS.md binds a session choice to the displayed revision. Under Sessions in docs/drive.md, choosing a session releases the waiting message once, and the owner is told to check what is waiting first.

Open Commands from a terminal and leave it open. On the phone submit a message to an expired Master session. The desktop polls Status even with Master closed. Master::update in master/mod.rs updates summary and runtime, then clears the closed chat's page. Nothing in the command list displays the incoming order.

In menus/mod.rs, Menus::matching appends New session after the actual command array. Desktop::disabled returns None at the array lookup for this index. The menu checks a terminal destination, which the phone submission has not changed. Desktop::run_command calls show_master(true) and master.new_session() in the same handler. In master/session.rs new_session takes the revision from the current summary. choose_session allows an idle conversation with runtime.held and does not require a displayed page. The queued refresh does not get a chance to show the user anything before the choice is made.

In crates/shepr-server/src/app/master/mod.rs the Session branch records NewSession and advances an Owner event with the held text. The revision check succeeds precisely because the handler picked up the new revision. This can start work the owner never saw in this window. The same problem applies if the message was already waiting when Commands opened.

Give New session an explicit conversation and revision captured with the presented choice. If an order is waiting, take the owner to the session review and require a choice there. Test both a menu left open across a phone submission and a menu opened afterwards.

## 2. The ordinary session choice can hide the important part of the order

In master/view.rs, message_row discards every Event::Held. The only presentation of the waiting text in chat is the single truncated flex child after the cost and two buttons in Desktop::chat. There is no way to expand it or inspect the rest of a long message there. Two orders with identical opening paragraphs and different instructions at the end can have identical presentations. The controls and Ctrl+1/2 still release the complete text. Status supplies the full string, so the loss happens in the GUI.

This defeats the instruction in docs/drive.md to check what is waiting, even without a race. Provide a readable, scrollable copy tied to the same conversation and revision as the buttons. Unlike the approval path, the keyboard choice in Master::key also takes the latest in-memory end without recording which session bar was painted. I did not measure the gap between polling and painting.

## 3. A refused or uncertain typed approval loses its text

docs/drive.md promises that refused messages return ahead of subsequent typing and that uncertain ones retain a separate copy. It explicitly allows a typed yes or no.

In master/mod.rs, Master::send_at on a blocked chat calls decide, then clears the draft and editor as soon as the local channel accepts the command. Only the ordinary Say branch puts text in chat.submitted. The worker treats Decide as a mutation in the same completion path. If the phone answered first, a stale refusal calls recover with no saved text. If the response was lost, update sets a delivery-unknown warning but the Restore control in master/view.rs requires submitted.is_some(). Neither case retains the typed answer. This concerns answers supplied in the editor, not button clicks.

Keep the editor submission and its proposal identity through settlement. A recovered answer must remain unarmed for any different proposal. No automatic retry.

## 4. Selecting transcript text across a scroll silently drops the beginning

master/selection.rs stores logical endpoints but Selection::set clears the entire copied string on each drag update and rebuilds it only from the supplied targets. Document::register adds targets during paint. master/navigation/mod.rs creates a fresh document each frame and virtualizes the rows.

Start a selection in one message, scroll with the button held until that message leaves the painted list, then drag over a later message. The anchor still points at the original event. The next set can only collect rows still painted. On release Primary receives that suffix, and Ctrl+C in Master::key copies the same suffix. Scroll back and Selection::range can still highlight the omitted rows because it uses the original span. This breaks the selection's own logical-text contract. Confidence is high in the reconstruction error, medium in the exact drag sequence across desktop input backends.

Use the logical transcript to materialize a range, including intervening events, with paint providing hit locations only. If part is unavailable, avoid advertising a complete selection.

## 5. The documented latest-page restriction is ineffective

docs/drive.md describes Earlier messages and Back to latest and says only the latest page takes orders. master/navigation/mod.rs now uses a virtual list over a live page and cached history. Ctrl+Home can leave the reader at event zero with tail following stopped. Chat::latest in master/mod.rs only compares the live end with the summary revision. The Send button and send_at both accept that state, then nav.latest() moves the reader to the bottom. The actual control is Latest and there is no Earlier messages pager.

This is a contract mismatch. The navigation module explicitly intends to keep the live page usable. Decide which behavior is intended and align the guide and both submission paths. Do not conflate being current with looking at the tail. The automatic jump code already distinguishes them.

## 6. Resizing a review can make Back appear broken

In master/review.rs Desktop::review recomputes the last page for the current window, but clamps only the local page used for display. Chat::turn_page(false) decrements the old stored review_page. Reach page 10 of a long edit and enlarge the window until there are three pages. The display now reads 3 of 3. Back decrements stored index 9 to 8, still displayed as 3 of 3. Multiple clicks or Page Up presses do nothing visible. A resize in the other direction can also change which lines the same index covers. Settings reflow resets this state, ordinary viewport resizing does not.

Clamp the stored position before stepping or track the first visible position in the proposal. The decision still checks the painted final page. I found no evidence of a server revision bypass in this path.

## 7. Shift+Insert does not paste into the terminal

docs/clipboard.md names Shift+Insert alongside Ctrl+Shift+V. The default paste binding in crates/shepr-config/src/keybinds/window.rs is only Ctrl+Shift+V. The pinned Linux GPUI platform maps Keysym::Insert to "insert" and XF86_Paste to "paste". In input.rs Desktop::keyboard the fallback paste branch recognizes only the latter and modal Ctrl+V. Shift+Insert becomes Code::Insert, goes through WindowInput::Key in crates/shepr-client/src/shell/window.rs and never reads the desktop clipboard. The shared modal shortcut also only recognizes V. This is observable with default bindings and a nonempty clipboard.

Add the advertised fallback after configured shortcuts, preserving their priority. Verify both a terminal and a prompt, plus an explicit binding of Shift+Insert to a different action.

## 8. A configurable recovery shortcut can be swallowed in Master

docs/layout.md promises recovery in chat and terminal view. The window key syntax allows special keys. In input.rs Desktop::keys intercepts every Tab without Control while Master is open and returns before keyboard checks reset_layout. For example, a direct reset_layout = "alt+tab" received by GPUI, or a prefix followed by Tab, never reaches the recovery check in chat. The latter avoids any desktop Alt+Tab reservation and also leaves the prefix armed for the following key. The same interception affects other window actions bound this way. Check reserved recovery before the focus workaround.

There is a separate availability problem before the first frame. The comment in main.rs Desktop::panes says recovery must work then. It installs the handlers, but window_binding requires display.nav.bindings. session.rs starts with a default Navigation and populates bindings only in Navigation::read on a session redraw. If attachment stalls before that, even the default shortcut has no binding. Publish validated client keys independently of the first server presentation.

## 9. Collapsing the sidebar defeats the recovery promise to open chat

In main.rs Render uses menus::compact_layout when destination.collapsed is true. That removes Master as well as the lists and usage. In live.rs Desktop::accept checks the old unpruned layout with Plan::new to decide whether reset must also open chat. On a normal-sized default window, collapse the sidebar then use Ctrl+Shift+L. The check finds the hidden 40 pixel Master slot, leaves chat closed and does not change the collapsed flag. The new layout is pruned again. docs/layout.md says recovery opens chat when the previous layout left no usable Master slot.

Use the actual previous rendered slot or share the effective layout calculation. Plan::new also assumes tabs were visible, which matters if the view calculation changes.

## 10. A single failed layout status write permanently removes a live window

live.rs Desktop::watch_layout stores a Result from writer.report() outside the loop. Each publish consumes it with and_then. If Report::publish fails once, the question mark drops the Report, removing the window file and lock. All later iterations run and_then on the same Err. Even successful layout changes after the filesystem recovers cannot recreate the report. Initial acquisition failure is equally permanent.

As a result Files::windows omits a still-running GUI. Check skips its size, apply can claim success with no live window, and shot and meters cannot select it. These all use the live window list documented in docs/layout.md and docs/config.md. A transient write failure followed by a resize suffices. Retain the live guard through publication errors, retry failed acquisition and publication, and republish the current state on recovery.

## 11. A reset of unreadable source can disable all subsequent Master edits

docs/layout.md explicitly suggests reset for a broken file. Files::reset in live.rs renames the original to previous.lua even when oversized or invalid UTF-8. The test bad_edits_are_bounded_and_reset_keeps_the_original confirms this. The GUI can now be running the valid default. In live/command.rs, however, LayoutTool::Inspect propagates any error reading previous.lua and returns no current source or revision. In crates/shepr-server/src/app/master/policy.rs layout_order requires a successful inspection in this order for Check, Apply, Reset and Undo. Even a new edit of the valid default is impossible through Master. Status alone cannot satisfy that check.

Report the bad backup separately and withhold Undo while still returning the valid source and revision. Preserve the original for manual recovery.

## 12. Undo history can be lost or left inconsistent after a partial failure

The shared undo steps in docs/layout.md span apply and reset. In live.rs Files::reset treats every hard_link failure as absence of a previous backup. If a previous.lua exists and the link fails, for example at the filesystem link limit, a successful rename over it discards the prior step and returns success. Files::publish_pair distinguishes NotFound correctly at this stage.

There is a second failure point after publication. publish_pair replaces both active and previous before remember rotates undo files. If a rotation fails, the cleanup still removes the staging directory containing saved, the old previous. The caller receives a generic error even though the new layout is installed. For example, an existing undo-6.lua file and a directory at undo-7.lua cause the first rotation rename to fail. Similarly an undo installs its target before pop_backup can fail. The existing rollback test covers staging and active rename failures only.

Treat history and active source as one recoverable change. Distinguish a committed change with damaged history from a rejected edit and preserve recovery files if rotation fails. I did not inject filesystem failures.

## 13. A tab drop mixes two different workspace orders

tabs.rs promises that dropping on a tab moves the dragged workspace to that tab's position. Drag stores the source index at drag start. Desktop::tab uses that old index against the destination index and successor from the current render. The target guard pins the connection, which survives reordering by another client.

Start dragging A in A B C D. Another client moves A to the end, yielding B C D A. Drop on C after the refresh. The old source index 0 is less than the current C index 1, so the GUI asks to move A before D. The result is B C A D. Moving A to C's position should give B A C D. Resolve both indices by id in one current order or cancel on an intervening reorder. Confidence is medium because I did not drive a live GPUI drag across a refresh.

## 14. Master loses the selected machine's default accent

docs/config.md and docs/layout.md say the selected machine supplies the default accent. sidebar.rs Desktop::accent reads only display.surface and falls back to blue. Opening Master moves that surface to display.parked in session.rs. The selected machine has not changed, but on the next update a red or green machine's native accents turn blue. Display::destination already knows to consult the parked surface. Carry the accent with the selected machine's chrome, independently of terminal visibility. An explicit Lua accent masks the issue.

## 15. A valid local Master effort disappears

docs/config.md and crates/shepr-config/src/model.rs accept ultracode. If Claude omits its effort and the launch flag is ultracode, master/effort.rs Settings::resolve picks the flag then returns None at rank(level) because the list ends at max. This occurs even with no maximum configured. With no environment override and readable server settings, the local window omits a level that the remote branch in master/mod.rs displays as requested. Keep display of a known request separate from any ordering used to infer caps. I did not check provider behavior.

## 16. A partially tiled window loses part of a free resize edge

docs/layout.md promises dragging an untiled edge to resize. In frame.rs handles always shortens each edge by INSET at both ends. A corner is installed only when both adjoining edges are untiled. With the left edge tiled and the top free, Frame::new reserves the top six pixels all the way to x = 0, but the top handle starts at x = 6 and there is no top-left handle. The first six pixels are dead. Extend each free edge to the end where the adjoining corner is absent. Confidence is high in the geometry, compositor-specific behavior was not exercised.

## Other observations and limits

- docs/clipboard.md says successful pane dictation never presses Enter. AGENTS.md and docs/drive.md allow a server-checked submission. This is a documentation conflict at the dictation boundary. I did not review the dictation implementation.
- docs/config.md lists toggle_speech and toggle_speech_master twice in the window shortcut table.
- The layout validator still accepts the unlisted voice widget in crates/shepr-layout/src/decode.rs. layout.rs intentionally hides it and tests the behavior. This is a surviving compatibility exception, not evidence that a voice slot is promised.
- I found no additional definite defect in the supervised evaluator's cost, depth and size checks, the three example scripts, terminal glyph and palette drawing, the font picker, meter calculations, or picture file creation. I did not exercise real fonts, GPU timing, SSH dialogs, worker timeouts, or the wire transport. I followed shared client, server and local GPUI code only where needed to check window behavior.
