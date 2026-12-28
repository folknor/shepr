# Findings: the terminal client's shell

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

## TUI-001 - A question can be confirmed before it is shown

**Defect hunt, tui-shell.**

*A restart can be confirmed before the question appears*

High confidence. Potential loss of all running pane processes on a machine.

docs/config.md promises that choosing Restart asks first. In
shell/navigation/workspace_navigation.rs, accept_navigate_selection opens
the restart overlay through activate_machine_entry. With Restart selected,
deliver two Enter presses in one StdinInput. The first opens the dialog.
The second reaches Overlay::on_key in shell/overlays/mod.rs. Although that
function receives the last drawn overlay, it passes only the key to
ConfirmRestartOverlay::on_key. Enter immediately produces RestartMachine.
confirm_machine_restart checks that Restart is still offered. The hub
receives the action before client_loop/mod.rs gets to present the frame.
There was never a question on screen. This needs two presses, not necessarily
a terminal reporting a Repeat event.

Even separate input batches work on a five-row terminal. widgets::popup
subtracts two rows and requires at least four remaining. Layout returns
None but the dialog still owns Enter. A held unpaired surface can likewise
suppress composition. ConfirmCloseOverlay has the same problem with the
workspace close command. The ledger describes confirmation as exclusively
client-owned. A server-side conditional boot check cannot establish that
the user saw a question.

Require a committed confirmation for this particular opening and subject
before accepting Enter or an affirmative click. Matching just the dialog
kind could reuse a previous dialog. Keep Esc available when it cannot fit.
Test a double press in one batch, a refused frame, and an undersized screen.

**Hygiene hunt, tui-shell.**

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

**Design hunt, tui-shell.**

*An open confirmation and a displayed confirmation have different lifetimes*

High confidence in the behavior. Requiring a visible destructive confirmation would change the current small-screen behavior and deserves an explicit decision.

shell/overlays/mod.rs route_overlay_key passes the last view to Overlay::on_key, which ignores it for ConfirmClose and ConfirmRestart. Both confirm_close.rs and confirm_restart.rs accept Enter by key code alone. shell/view/draw.rs explicitly leaves keys working when the popup cannot fit and only the enlargement hint is visible. shell/input/mod.rs handle_host_input processes a whole batch before presenting. An opener and Enter in one batch, a failed frame write, or a tiny terminal can therefore confirm before the question has reached the host. The mouse path checks a button rect but matches the overlay kind, without a particular question identity. open_confirm_close_overlay freezes the label and pane count as prose while WorkspaceClose later acts on the workspace as it stands.

Use a confirmation instance with a typed subject and the facts being confirmed. Issue its displayed token on commit, require the matching token for affirmative input, and always allow cancellation. If pane membership is part of the question, refresh the question on a change. The model to copy is shell/master/view.rs Painted and shell/master/input.rs submit. Test failed output, tiny geometry, two inputs in one batch and cancel/reopen for the same subject.

There is a related native boundary. shell/window.rs WindowDestination::eq compares panel subject, terminal state, pane, connection and restore state. Subject::Workspace covers the menu, rename and close for one workspace. window_action's Host arm checks connection, focused restore flag and, except for mouse, pane. It never checks the painted panel against the current owner. shepr-gui/src/input.rs send_input attaches the painted destination and session.rs dispatches it asynchronously. A second editor key or paste arriving after the first key closed the panel can be routed into the pane. press_button does rebuild and check enabled rows, but subject, choice and label can recur on a reopened dialog. Carry a specific input owner with queued native events. Preserve release delivery to an existing lease and deliberate prefix sequences. I did not establish how often GPUI queues this sequence.

## TUI-002 - Restore input can reach a shell while its card is still on screen

**Defect hunt, tui-shell.**

*Restore input can reach a shell while the restore card is still on screen*

High confidence in the failure path. I did not induce a host write failure.

shell/restore_choice.rs explicitly promises that input for a painted card
cannot reach a shell another viewer just started. route_restore_choices
looks up pane_surface(), backed by PaneSurfaces::presented(), and bypasses
all filtering when no pane in that surface has restore_buttons.

Have another client choose New shell while this client displays the card.
Let the new snapshot and full surface pair, then have the host refuse the
new frame. shell/transitions.rs has already installed the new pair.
terminal_output.rs::present_frame skips commit_frame and schedules a retry,
so the old card can still be visible. Before a successful repaint, Enter,
Ctrl+Delete or pasted text for the same focused pane passes through
shell_runtime.rs as normal input. The server now has a runtime to receive it.
The reverse mismatch can also interpret Enter as a choice on an unseen card.

Keep restore state, focus and button geometry with the committed pane hits.
Suppress input when the displayed choice and current runtime state disagree.
Test with the refused writer used by terminal_output.rs and a replacement
surface for the same pane ID.

**Hygiene hunt, tui-shell.**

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

**Design hunt, tui-shell.**

*Restore input needs a committed target*

High confidence in the mismatch, medium in user impact.

shell/restore_choice.rs route_restore_choices says it binds to the painted card. It runs from shell_runtime.rs finish_client_shell_input after input became wire events and consults ClientShellState::pane_surface in shell/state.rs. That returns PaneSurfaces::presented, which advances on pairing before terminal_output.rs present_frame knows whether the write succeeded. PaneHit::from_wire drops restore_buttons. A card still visible after a refused replacement frame can have its Enter routed as ordinary input if another viewer has already restored the runtime. A card press can also leave a pane mouse gesture behind because the generic mouse router ran first. The native focused_restore_card guard in shell/window.rs helps for a focused card only.

Carry a painted PaneInputTarget with either a live pane or a restore choice and named primary/close rectangles. Today shepr-server/src/server/pane_surface.rs, shepr-protocol/src/surface.rs PaneSurfacePane and route_restore_choices agree by position on [SurfaceRect; 2]. Resolve the choice before acquiring a pane lease or constructing a wire batch. If painted and live ownership differ, consume the old card input. Keep the server's own check. Verify with a failed card-to-runtime write, a delayed native click on an unfocused card and a mouse release after restore. The existing test in restore_choice.rs uses one unchanged card.

## TUI-003 - Ctrl+C can interrupt a pane instead of copying a double-clicked word

**Defect hunt, tui-shell.**

*Ctrl+C can interrupt a pane instead of copying a double-clicked word*

High confidence. With copy_on_select false, docs/clipboard.md assigns
Ctrl+C to copying and clearing the selection. On a quiet focused pane,
double-click a word, release, then press Ctrl+C before the row read returns.

shell/input/mouse.rs clears the old range on the second press.
shell/input/word_selection.rs records a word_gesture and requests a row.
finish_word_selection marks it released but update_word_selection returns
until anchor_bounds exists. In shell/input/mod.rs, route_key_press drops
word_gesture before testing for a visible retained selection. There is no
range yet. With default bindings Ctrl+C goes to the pane and the eventual
row reply fails its ticket check. A slow connection changes a copy into a
possible SIGINT. With automatic copy enabled, ordinary typing immediately
after release can similarly cancel the promised copy.

Record the copy request on the released gesture until the matching read
completes or is invalidated. Consume the copy chord there even on failure.
Cover both orderings of the row reply and the key.

## TUI-004 - Row patches skip the reactions a full surface runs

**Defect hunt, tui-shell.**

*A row patch can bypass word-selection invalidation*

High confidence. shell/input/selection.rs::surface_presented explicitly
invalidates a word gesture when the pane's content revision changes.
The test double_click_release_ignores_reply_after_focus_or_content_changes
checks a full surface. Repeat its content-change case with a paired,
unobscured terminal and a retained row patch while the initial word read
is outstanding. At this point word_gesture exists but selection is absent.

shell/presentation/surface_patch.rs::fast_path_blocker checks only a visible
selection and the copy session for this purpose. The fast path installs the
new metadata and updates hits and scroll targets without calling the
selection reaction. The original ticket survives. A reply can now select
the replacement word or supply boundaries that no longer match the live
buffer used for the final read. The server can send this metadata in
server/headless/retained_surface.rs in shepr-server, where it applies the
collected metadata and pushes the changed pane.

Run the content-dependent invalidation for changed panes independently of
how the pixels will be drawn. Ordinary live ranges deliberately survive
output and should retain that behavior.

**Design hunt, tui-shell.**

*Separate patch bookkeeping from the decision to repaint*

High confidence. This is a correctness issue even though the decoder and shell agree on legal patches.

shell/transitions.rs surface_presented invalidates changed selections and word reads, settles scroll targets and refreshes CopySession. Full pairs and slow patches use it. shell/presentation/surface_patch.rs apply_pane_surface_patch_from has two more paths.

- With Master open it applies the patch and returns Held even for a paired surface. In shell/presentation/surfaces.rs apply_validated mutates the paired surface in place. shell/master/input.rs open_master clears mouse selection and resets the pointer, but keeps copy state and scroll lanes. Leaving Master does not replay the skipped transitions. History can move, a target can be shown or an alternate screen can replace the old rows while the pane is hidden. A full pair during Master still runs the reactions.
- fast_path_blocker checks a *visible* selection. shell/input/word_selection.rs request_word_selection creates a word gesture before there is a visible range. A content change on that pane can take the row path, which updates hits and scroll targets only. MouseSelection::surface_presented in shell/input/selection.rs would have cancelled the read by content revision. complete_word_selection_row checks the ticket and pane but cannot recover that missed invalidation. A plain anchor before the first drag has a similar exposure to screen changes. shepr-surface/src/decode.rs pane_geometry_matches permits screen changes with unchanged rects and focus.

Make installation of a paired change produce the same feature reactions regardless of occlusion or output strategy. Capture only the old facts needed for affected panes before mutation. Use updated metadata to settle lanes and invalidate selections, then choose hidden, compose or rows. Keep unpaired baselines inert. Preserve the immediate mouse-mode update on a failed patch write. Compare state after identical full and patch sequences with a pending double click, an anchor, a parked copy search and Master open. The gutter-change test in presentation/surfaces.rs covers a geometry change promoted to full, a different case.

## TUI-005 - A bracketed paste falls out of the copy-mode queue

**Defect hunt, tui-shell.**

*Bracketed paste falls out of the copy-mode input queue*

High confidence. shell/input/mod.rs::handle_key promises to preserve
input order through an outstanding read. shell/copy/pipeline.rs stores
only TerminalKey. RawInputEvent::Paste instead goes directly through
route_committed_text.

Start a server-backed word motion in Copy, press q, paste from the terminal
and press Enter before the reply. The queue holds q and Enter. The paste
arrives while Copy is still active without a search prompt and is silently
discarded. shell/copy/keys.rs::dispatch_queued_copy_input then exits Copy
and delivers Enter to the pane. This can execute text already at the prompt
without the intended pasted addition. Similarly, queue the search opener
then paste and the search opens empty. Ctrl+V as a key takes a different
path from a terminal paste.

Queue ordered editor and pane input together, with a byte bound as well as
an event bound. Replay through the normal routing rules and retain the
existing cancellation when the owner pane changes.

**Hygiene hunt, tui-shell.**

* shell/input/mod.rs handle_key queues keys behind copy work, but RawInputEvent::
  Paste goes to route_committed_text immediately. While a motion is outstanding,
  typing the search opener then bracketed pasting the query queues the opener
  and loses the text before the prompt exists. Ctrl+V as a key follows the
  queue. Use an ordered bounded copy input enum for committed text and keys,
  charging bytes as well as entries. Test both paste routes before a delayed
  motion reply, abandonment and overflow. Keep the bound inside CopyPipeline
  in shell/copy/pipeline.rs, whose push_key and put_keys currently trust callers.

## TUI-006 - Visiting Master can lose a keyboard selection

**Defect hunt, tui-shell.**

*Visiting Master can lose a keyboard selection or leave copy state stale*

High confidence for the selection loss. Medium confidence for the duration
of stale scroll state, which depends on subsequent server traffic.

Select text in keyboard Copy, use the prefix and m, then Esc and immediately
y on a quiet pane. The prefix branch in shell/input/mod.rs restores Copy
before opening Master. shell/master/input.rs::open_master clears
mouse_selection but retains the CopySession and mode. Chat::leave does
not restore the projected range. shell/copy/keys.rs::exit_copy_mode uses
the visible mouse_selection as its copy source. Without an intervening
snapshot or cursor move, y exits without copying, or copies a current
search match instead. A later snapshot can make this appear intermittent
because shell/copy/mod.rs::reconcile_snapshot reprojects the range.

Also, apply_pane_surface_patch_from returns Held whenever Master is open,
even for a paired surface. It mutates the baseline but skips the effects
in shell/transitions.rs::surface_presented. Output scrolling history off
the top can therefore leave the parked session's scroll metrics, cursor
and matches unpruned. Closing chat composes the updated surface without
running that reconciliation. A later full surface can repair this.

Keep the keyboard range authoritative in CopySession. Reconcile the
session as paired pane data advances, even while Master owns the display,
and restore the projection on return.

## TUI-007 - The configured cwd token gets no columns

**Defect hunt, tui-shell.**

*The configured cwd token always gets zero columns*

High confidence. crates/shepr-config/src/default-client.toml even gives a
layout using cwd. shell/sidebar/agent_sidebar.rs selects the foreground
directory or pane directory and shortens it against the host home.
token_definitions.rs resolves Cwd with the actual text. In
sidebar_tokens.rs::resolved_token_spans both width tables put Cwd in
the zero-width catch-all. The budget starts at zero and the growth loop
only grows positive budgets. The rendering branch calls truncate_end
with zero and gets an empty string. Even a wide sidebar with only
rows = [["cwd"]] cannot display a normal path. Mixed rows can retain
a separator for the missing text.

Derive the flexible width from the same text accessor used for rules,
or exhaustively classify every variant. Test the final spans with a real
path. The agent token list in docs/config.md also omits cwd.

## TUI-008 - Fixed keys shadow accepted bindings

**Defect hunt, tui-shell.**

*Two accepted bindings are shadowed by fixed keys*

High confidence. docs/config.md describes prefix actions and says a
direct Master shortcut also closes the chat. The binding registry in
crates/shepr-config/src/keybinds.rs accepts both of these configurations
with the usual Ctrl+A prefix.

- Set help = "prefix+esc". In shell/input/mod.rs the Prefix branch
  unconditionally cancels on KeyCode::Esc before resolve_prefix_binding.
  The configured help action cannot fire. Modified Esc chords with that
  code have the same problem.
- Set master = "ctrl+v". This opens Master from Terminal. In chat,
  route_key_press calls handle_modal_paste_shortcut_with first. With a
  normal Ctrl+V event it consumes the chord even when reading the clipboard
  returns nothing. It can insert clipboard contents instead of closing.
  The direct toggle check in master_key never sees it.

Make precedence explicit and reject unreachable bindings or honor the
configured actions. Test the complete route with a validated config.

**Hygiene hunt, tui-shell.**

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

## TUI-009 - An older program copy can overwrite a newer manual copy

**Defect hunt, tui-shell.**

*An older program copy can overwrite a newer manual copy*

High confidence in the ordering race. I did not measure helper latency.
This is a concurrency observation. The manual specifies coalescing among
program copies but does not define precedence between producers.

client_loop/dispatch.rs sends program copies to HostEffect::Clipboard.
clipboard_forwarding.rs has one background worker and a replaceable
pending slot. Manual copies, including Master F7, instead go through
HostEffect::Copy synchronously in terminal_host.rs. An older program
copy can be waiting in the worker when a manual copy completes, then
run afterward and replace it. The SharedHostWriter mutex serializes
individual writes but does not order submissions. Local helpers can also
interleave the clipboard and primary steps and leave different texts,
contrary to the two-selection behavior in docs/clipboard.md.

Use one ordered owner for both sources. Preserve explicit manual copies
when coalescing pending program writes. A gated helper can test the order
without touching a desktop clipboard.

**Hygiene hunt, tui-shell.**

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

## TUI-010 - Two clients overwrite each other's remembered sidebar

**Defect hunt, tui-shell.**

*Concurrent TUIs overwrite unrelated remembered sidebar changes*

High confidence for clients sharing a preferences path. docs/config.md
says manual width and collapse changes are remembered when unconfigured
and the agent sort is always remembered. Start two clients with the same
defaults. Change the sort in A, then drag the width in B.
shell/sidebar/preferences.rs::persist_chrome_preferences writes B's entire
snapshot, including its old or absent sort. On the next launch A's choice
is gone. These writes need not overlap. The concurrent store test checks
complete files, which atomic rename provides, but independent edits are
still lost. Merge only the changed fields under a serialized read and
replace operation. I did not test separate profile or socket paths.

**Hygiene hunt, tui-shell.**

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

## TUI-011 - A sidebar line with no tokens still takes a row

**Defect hunt, tui-shell.**

- High confidence. docs/config.md says a line with no remaining tokens
  takes no space. Configure an agent row containing only machine on a
  single-server client. token_definitions.rs removes the line, but
  shell/sidebar/layout.rs reserves at least one row and agent_sidebar.rs
  substitutes a state icon. The same occurs when rules hide every token.
  This may be an intentional minimum to keep agents reachable. Document
  the exception if so.

## TUI-012 - Restore buttons are matched by position in three places

**Hygiene hunt, tui-shell.**

* The restore contract also has two necessary representations. RestoreCard::new
  in crates/shepr-server/src/ui/restore_card.rs puts resume or shell first, close
  second and spells Enter and Ctrl+Del in labels. crates/shepr-protocol/src/surface.rs
  carries an anonymous pair. shell/restore_choice.rs knows the indices and
  separately matches keys. The coordinates agree today. Use named button fields,
  shared choice identifiers and a test driving both buttons and advertised keys
  against real card geometry, including the compact labels.

**Hygiene hunt, server-core.**

* ui/restore_card.rs hardcodes Enter and Ctrl+Del and positional button
  order. shepr-client/shell/restore_choice.rs route_restore_choices
  independently maps those keys, modifiers and indices 0 and 1. The
  spellings agree today. Compact labels use byte length as cell width,
  safe only for current ASCII labels. Share an ordered restore action
  description with shortcut and label, serialize named hit targets and
  test a drawn card through the actual input router. The tiny-pane
  geometry test alone cannot detect swapped meanings.

**Design hunt, server-core.**

Two related representation problems:

- ui/restore_card.rs associates labels and rectangles by index.
  server/pane_surface.rs re-creates the card to publish
  Option<[SurfaceRect; 2]> and sets mouse_reporting even with no child.
  shepr-client/shell/restore_choice.rs independently maps 0 to restore and
  1 to discard. They agree. These two rects are content-relative whereas
  neighboring fields in shepr-protocol/surface.rs are surface-relative.
  Use named primary and close targets with a content-relative hit method.
  Settle them once on the pane description used to draw and emit metadata.
  Represent the card separately from child mouse demand. Cover a nonzero
  pane origin and clipped buttons where confusing the two actions matters.

## TUI-013 - Navigator Enter can act on a row that was never drawn

**Hygiene hunt, tui-shell.**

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

## TUI-014 - Keys, commands and pastes in one batch are reordered

**Hygiene hunt, tui-shell.**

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

**Design hunt, tui-shell.**

*Make effect order and time explicit in the loop*

High confidence in the ordering. I did not verify a user-visible reversal on a live transport.

shell/state.rs ClientShellInput::merge preserves order within requests and actions separately. shell/input/events.rs push_target_event can merge pane events across an intervening action because it inspects only requests.last_mut(). shell_runtime.rs finish_client_shell_input gives detach precedence, translates restore choices, resizes, runs host work, dispatches all actions, processes clipboard writes, then sends requests. A key, an endpoint command and a second key for the same pane can become one pane batch behind the command. Copy replay and timer settlement can each produce a mix. This is a local ordering fact, independent of when the server actually executes a queued command.

Keep coalescible invalidations separate from a sequence of ordered effects. Give the batch builder the current pane and charge, and close it on an ordering boundary. Restrict Shown(ClientMessage) to messages that can actually use that route. Make detach and any deliberate phase priorities explicit. Test the effect trace at the host/hub boundary, including a command between two keys and queued copy input behind a timeout. No extra server acknowledgement is necessary to preserve local order.

The clock also has two sources. client_loop/mod.rs handle_event sets shell.now, as do handle_host_input and WindowSession::dispatch. ClientLoop::step calls reconcile(loop_now) before waiting, and reconcile can present and service Master without setting shell.now. shell/view/mod.rs commit_frame starts notice lifetimes and records composition using shell.now. terminal_output.rs note_refused_output schedules retries from that field. A pre-wait composition can therefore use the prior event's sample, especially after slow host work. Supply one turn context to reconcile, dispatch, timers and commit, or update the stored clock at every entry and remove the duplicate arguments. Test with widely separated synthetic samples.

## TUI-015 - Replies are not tied to the pane that was asked

**Hygiene hunt, tui-shell.**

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

**Design hunt, tui-shell.**

*Make the command and its continuation one value*

High confidence in the design gap. I found no evidence that a normal server sends a foreign selection.

shell/ledger.rs submit accepts any EndpointCommand beside any Work. Ledger::open keeps CommandKind and Work separately. The command-to-wire-result contract belongs to shepr-protocol/src/command.rs CommandKind::accepts_reply. Work::accepts_reply contains a second table for selection, scroll, motion and search, followed by decode_reply using the protocol's TryFrom implementations. The two checks serve different purposes today because nothing proves the command was paired with the right consumer. Plain and Focus accept any command-compatible success. A construction error is detected late or silently loses the feature reaction.

There is a real difference in what counts as success. answer_request calls notices.command_succeeded before the feature checks the returned pane. answer_pane_scroll, complete_word_selection_row and complete_copy_motion/search compare IDs. Work::SelectionCopy drops the requested pane altogether and uses PaneSelectionReply { text, .. }. A right-shaped foreign success can clear timeout suppression, and in the latter case copy unrelated text.

Make feature request constructors own the command parameters and derive both the wire command and pending work from them. Save the expected pane with a selection request. Decode and correlate once before reporting success, then pass a typed result to the feature. Retain generation, boot, ticket and row checks where they protect different things. Keep Ledger's one-shot take and Rollback's restricted borrows. Move the feature-specific completions, especially clipboard handling, out of this central match. Test a valid reply variant with the wrong pane for each kind of read.

## TUI-016 - Text editors accept unlimited input

**Hygiene hunt, tui-shell.**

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

**Hygiene hunt, terminal.**

- **The editor has no aggregate bound.** shepr-termio/src/text_editor.rs insert normalizes into another String, appends and rescans graphemes from the start in repair_caret. Repeated small inputs can grow text indefinitely with quadratic cumulative caret work. The kill buffer can retain a second large string through clear. A per-message pane budget does not constrain this. Give each editor a destination-owned total byte budget and a typed full result that callers surface. Decide whether clear across a draft boundary should retain yank. Test incremental typing, paste, replace-on-type and yank against small budgets. I did not audit every editor's later submission checks.

## TUI-017 - Word selection assumes grapheme width equals grid width

**Hygiene hunt, tui-shell.**

* shell/input/word_bounds.rs text_cells maps a plain row back to columns using
  graphemes. crates/shepr-term/src/width.rs explicitly distinguishes per-codepoint
  terminal grid units. The heart plus VS16 test assumes two columns and col_of
  repeats the production measurement. A joined emoji occupying multiple cells
  in the underlying grid can shift the following word. Medium confidence, no
  real VT round trip checked. Have the terminal owner return the cell ranges
  or test word selection against actual VT row extraction for VS16, ZWJ,
  combining marks and wide characters, using grid coordinates as the oracle.

## TUI-018 - The clipboard route is a process global beside launch settings

**Hygiene hunt, tui-shell.**

* launch.rs installs both a settings route and clipboard_forwarding.rs
  CLIPBOARD_ROUTE. The OnceLock keeps the first route on repeated setup.
  shell/input/mod.rs reads and shell/ledger.rs helper advice use that global,
  terminal_host.rs and ClipboardWriteWorker use launch settings. A second loop
  can read a different selection route than it writes. The one-loop production
  assumption is documented in code. The read busy flag is process-wide too.
  Hand one clipboard service to the terminal host, with a distinct native host
  implementation. Test successive loops with opposite routes in one process.
  A dependency or text rule can forbid platform clipboard calls from shell/.

## TUI-019 - Copy notices claim success before the copy runs

**Hygiene hunt, tui-shell.**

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

**Design hunt, tui-shell.**

*Put clipboard delivery and preferences I/O behind the host boundary*

High confidence in the flows. I did not test clipboard helper behavior or filesystem latency.

launch.rs selects a route, writes it into clipboard_forwarding.rs CLIPBOARD_ROUTE and separately supplies it to the worker. terminal_host.rs HostEffect::Copy uses host settings. shell/input/mod.rs reads the global route and synchronously waits for a bounded worker for modal and primary paste. Busy, timeout, spawn failure and no text all become None. shell/ledger.rs Work::SelectionCopy probes missing_helper_package before dispatch and claims OSC 52 was sent. shell/master/input.rs F7 says the reply was copied before HostEffect::Copy runs. Actual helper and terminal errors are handled elsewhere. shepr-platform/src/clipboard.rs write_with_helpers returns false for intentional OSC 52, absent helpers and failed helpers. shepr-termio/src/host_term/title.rs write_clipboard_bytes and clipboard_forwarding.rs write_server_clipboard separately implement helper-first fallback, with the latter correctly guarding shutdown before terminal output.

Let the host own the chosen route and result. Have it report helper acceptance, terminal sequence written, skipped or failed, distinguishing terminal write from clipboard acknowledgement. A user-copy notice can then describe what happened. Keep the server burst worker's newest-pending policy, SharedHostWriter serialization and shutdown guard. Move bounded reads into that adapter, preserving the one-outstanding guard. If serviced asynchronously, bind replies to an editor or pane instance and discard late results. Keep native selections in the native adapter.

## TUI-020 - Clipboard reads block the loop and lose their failure

**Hygiene hunt, tui-shell.**

* shell/input/mod.rs read_clipboard_text_bounded_with waits 500 ms on the
  event loop. crates/shepr-platform/src/clipboard.rs gives the worker its own
  two seconds from worker start (both crates' limits.rs). After timeout both
  selections remain busy until that worker finishes. None collapses no data,
  unsupported OSC reads, oversized data and failed commands. recv_timeout
  disconnection is called timeout and a panicking reader skips the flag reset.
  Pass one absolute deadline and typed read result to a worker with a drop
  guard. Pin the recipient before asynchronous paste. Test delayed start,
  disconnect, busy, empty and failed reads without real sleeps.

## TUI-021 - The clipboard guide misstates route selection and timing

**Hygiene hunt, tui-shell.**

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

## TUI-022 - Copied text can reach Debug output, and log names mislead

**Hygiene hunt, tui-shell.**

* shell/state.rs derives Debug for ClientShellAction::ClipboardWrite(Vec<u8>)
  even though TypedText and ClientShellEndpointRequest redact. A debug dump
  reconstructs the whole selection. I found no production call logging those
  bytes. Use a redacting buffer type and a formatting test with a sentinel.
  shell/copy/keys.rs dispatch_copy_operation also reports an overlapping
  motion/search as clipboard.copy Busy without pane or operation. Give it a
  copy-mode event with pane and kind only. scripts/check_structured_logs.py
  checks vocabulary and macro usage, not payload privacy or event meaning.

## TUI-023 - Master reply and glance timing is copied and drifts

**Hygiene hunt, tui-shell.**

* limits.rs and crates/shepr-gui/src/limits.rs independently use 20 seconds for
  MASTER_REPLY and two seconds for MASTER_IDLE. MASTER_STREAM already differs
  (200 ms terminal, 100 ms native). shell/master/follow.rs borrows the Master
  reply timeout for a probe to a different agent host. shell/master/mod.rs
  schedules MASTER_GLANCE ten seconds after processing the answer or timeout,
  so docs/drive.md's every ten seconds can stretch to thirty plus queue delay.
  Distinguish a shared RPC budget from per-view cadence and the probe budget,
  name aliases when intentionally equal and test slow answers using simulated
  time. I did not establish that the stream cadences should match.

## TUI-024 - Master request failures lose their cause

**Hygiene hunt, tui-shell.**

* shell/master/mod.rs Chat::receive, failed and pump_master use Option<String>
  as evidence of delivery. InvalidRequest is a known refusal. Parse errors,
  other API errors, wrong result shapes, unexpected order echoes and timeout
  become the same absent reason, no diagnostic, sometimes "No reply" despite
  receiving one. A failed glance silently reverts to "checking" in sidebar/
  endpoint_sidebar.rs. Serialization failure shares send failure wording.
  Keep unknown delivery and the F8 lock, but type the cause separately, log
  changes of failure class and recovery with command kind, target and serial,
  never command bodies or replies. Test each cause and repeated glances.

**Design hunt, tui-shell.**

*Separate Master delivery state from page reading and display*

High confidence.

shell/master/mod.rs Chat combines a request scheduler, paging, submitted editor, draft, runtime, glance, warnings and navigation. writing infers mutation ownership from both pending.request and next. pump_master maps four read commands explicitly and uses a wildcard for changes. writing independently enumerates the mutations. failed treats an absent reason as uncertainty for changes and as unreachability, but a string can mean either a known rejection or a local send failure. reroute infers uncertainty from pending.is_some(). shepr-gui/src/master/mod.rs poll separately classifies InvalidRequest versus uncertain and Chat::recover in both clients restores the old draft before subsequent typing.

Use an exhaustive command classification and typed delivery outcomes for unsent, rejected, unknown and acknowledged. Separate the submitted text and subsequent edits from the page reader. Model a coherent latest page, history page and refreshing page explicitly. Keep the actual editor and painted review evidence in each interface. A closed glance should still have no authority to replace a decision page. Some useful small types are a conversation revision, an owner event index, and a page end, which are currently freely interchangeable with row counts.

## TUI-025 - Master's offline advice hardcodes the host and ignores configuration

**Hygiene hunt, tui-shell.**

* shell/master/view.rs uses schema HOST for the heading and hardcodes speilegg
  in the offline warning. That warning also suggests connecting from the list
  when the endpoint is unconfigured. shell/master/mod.rs master_status already
  distinguishes those cases and separately repeats pump_master's host search.
  Resolve one route with a reason, render advice using HOST, and test absent,
  offline and connected fixtures. Keep the host name in docs/drive.md as a
  necessary user-facing copy and check it against the schema.

## TUI-026 - The client never checks that input and output are one terminal

**Hygiene hunt, tui-shell.**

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

## TUI-027 - A blocked terminal write can stall input and shutdown

**Hygiene hunt, tui-shell.**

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

## TUI-028 - Terminal restore undoes steps that never happened

**Hygiene hunt, tui-shell.**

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

## TUI-029 - Signals are registered after raw mode and unchecked

**Hygiene hunt, tui-shell.**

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

## TUI-030 - Terminal size is probed twice and loses errors

**Hygiene hunt, tui-shell.**

* terminal_geometry.rs current_host_geometry_with models two probes. Production
  calls crossterm::terminal::window_size().ok() and then shepr_platform::
  terminal_grid_size in crates/shepr-platform/src/host.rs, which calls the
  same ioctl again. A perfectly good grid without pixel data causes two reads
  every 100 ms. The first error is lost, second failure detaches, and a second
  reading with pixels still yields an estimate. Derive both from one Result
  and specify any retry for transient errors. Test no pixels, zero dimensions
  and a changing scripted source with call counts. launch.rs only arms the cell
  query at startup, so loss of pixel data later uses the last pitch or default.

## TUI-031 - Pixel extent and mouse mode can come from different moments

**Hygiene hunt, tui-shell.**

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

## TUI-032 - The window keeps an old mouse capture setting

**Hygiene hunt, tui-shell.**

* client_loop/window.rs Host::effect ignores Clear, leaving capture_active at
  the last endpoint's setting. dispatch and split_cursor still read it.
  terminal_host.rs clear_endpoint_host_effects resets the TUI to its preference.
  HubEffect::ClearHostEffects in client_loop/mod.rs is issued on retirement or
  loss. Reset native capture to mouse_capture too. Test mouse_capture=false
  after retiring a mouse-reporting application before the next mode arrives.

## TUI-033 - Failed host mode changes share one tracker and lack a retry time

**Hygiene hunt, tui-shell.**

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

**Design hunt, tui-shell.**

*Give host mode recovery a deadline and publish one applied mouse mode*

High confidence in implementation. Medium confidence in frequency.

terminal_output.rs host_write_failure_action distinguishes transient terminal mode failures from fatal ones. record_host_mode_write sets retry_host_modes. terminal_host.rs after_event retries immediately, but another transient failure leaves a bool with no wake deadline. Host::retry_deadline and retry cover only RefusedOutputRetry for frames. client_loop/mod.rs next_timer_deadline consequently has no reason to wake specifically for an unapplied mode. Other traffic may hide the problem. The one mode_write_failure tracker is also shared by mouse and keyboard, so a successful unrelated operation can announce recovery from the other's failure.

Give pending mode changes their own due time and per-mode failure tracking. Reuse the bounded delay mechanism for scheduling. Keep the initial required-mode failure fatal, probe failures optional and the pre-write restore mask conservative. In terminal_geometry.rs the three query wrappers all test a Fatal branch that HostWritePurpose::Probe cannot currently produce. Appearance returns a bool that launch.rs and terminal_host.rs discard while theme and cell queries return ProbeAvailability. Separate probe emission and arming from geometry acquisition. Use a single probe result where arming depends on success.

terminal_setup.rs HostMouseMode and HostMouseInputProbe split the applied shepr_term::mouse::HostMouseCapture enum into two independent atomic booleans. input.rs uses them for framing and idle flush. Publish one enum snapshot and preserve the framer's mode pin for partial input. client_loop/window.rs HostEffect::Mouse independently spells enabled as mode != Off and ignores Clear. terminal_host.rs clear_endpoint_host_effects restores the configured preference. A native window can retain an outgoing application's override until another Mouse effect arrives. I did not prove how long that interval lasts. Resolve effective capture from preference plus optional endpoint request for both hosts, with terminal pixel eligibility handled by HostMouseCapture::effective.

## TUI-034 - Host probes share flags and dead branches

**Hygiene hunt, tui-shell.**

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

## TUI-035 - Host theme updates are merged in two places

**Hygiene hunt, tui-shell.**

* shell/input/mod.rs handle_raw_event updates shell.host_theme and also emits
  updates that state.rs record_host_theme_update merges independently into
  host_theme_updates for replay through client_loop/mod.rs reconcile. Two
  representations are needed on the wire and in the renderer. Derive replay
  from the same observed slots, or property-test identical colors after
  fragmented palette replies, repeated indices and reconnection.

## TUI-036 - Frame composition errors look like waiting

**Hygiene hunt, tui-shell.**

* shell/view/draw.rs and shell/master/view.rs discard Canvas::from_buffer
  errors with ok()?. terminal_output.rs present_pending has already consumed
  dirty state and treats this like waiting for an unpaired surface. A genuine
  invariant failure would leave a stale screen without diagnostics. Low
  confidence it is reachable with current Buffer::empty construction. Return
  a distinct composition error and exercise it with an injected refusal.
  ClientLoop::run also discards final flush errors. Today's HostTerminalWriter
  wraps an unbuffered File, so this looks redundant. Remove the flush or make
  a failing buffered test writer produce an explicit cleanup diagnostic.

## TUI-037 - The shell uses two clock samples in one pass

**Hygiene hunt, tui-shell.**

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

## TUI-038 - Sidebar preferences do unbounded, blocking file IO

**Hygiene hunt, tui-shell.**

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

**Design hunt, tui-shell.**

shell/sidebar/preferences.rs persist_chrome_preferences performs create, encode, write and rename on the input or timer path. The immediate, focus-loss and projection-reset paths converge on the same store. Emit a save effect with resolved preferences and keep typed errors through completion. Retain the startup writability probe, configured-value exclusion and atomic replacement. The write-error path can also leave a partial temporary file because cleanup runs only on rename failure. A temporary-file owner can handle both. I would preserve ordering of successive saves.

## TUI-039 - Old boot notices are kept for the client's lifetime

**Hygiene hunt, tui-shell.**

* shell/notices/mod.rs boot_seen retains every endpoint, boot and code for the
  client lifetime. reset_endpoint leaves it and boot_queue intact. Each boot
  with session warnings from client_loop/dispatch.rs can add more, especially
  while Master prevents card commits. A client watching a restart loop can
  retain stale cards and identities indefinitely. Track current boot per host
  and fold older outstanding warnings into a bounded summary preserving loss
  evidence. Test many boots without a draw and repeated snapshots of one boot.
  Notice timeout suppression is separate and already clears on success/reset.

## TUI-040 - Long diagnostics are cut without saying so

**Hygiene hunt, tui-shell.**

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

## TUI-041 - Machine actions are documented by hand and incomplete

**Hygiene hunt, tui-shell.**

* MachineState::label and action in shell/endpoints.rs include Verify host key
  with Retry. docs/config.md's TUI table omits that entry, Connecting... and
  Restarting..., and navigate mode lists only three actionable states. Derive
  a checked table of labels and actions, retaining separate prose for what
  the operator should verify. shell/notices/machine_diagnostics.rs separately
  recommends restarting shepr for authentication. Include the explicit retry
  option after external repair from the same guidance owner.

## TUI-042 - Layout thresholds sit in drawing code

**Hygiene hunt, tui-shell.**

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

## TUI-043 - Surface and section sizes are computed twice

**Hygiene hunt, tui-shell.**

* shell/config.rs initial_surface_size and shell/state.rs surface_size repeat
  max(1) then clamped conversion. client_loop/window.rs size has its own
  conversion for the pane grid and observer supplies a synthetic 80 by 24.
  Centralize rectangle-to-surface conversion and give the observer a geometry-
  free constructor or one named placeholder with a test proving it never
  projects a size. sidebar/sidebar_tokens.rs expanded_sidebar_sections and
  sidebar_section_divider_rect repeat the content inset and split computation.
  Derive the divider from resolved sections and test empty and minimum areas.

## TUI-044 - Palette fallbacks and indices are restated

**Hygiene hunt, tui-shell.**

* shell/presentation/selection_render.rs panel_background duplicates status.rs
  panel_contrast_fg's Reset fallback. Selection tint strength 0.28 lives in
  the drawing routine. color_to_rgb restates ANSI indices also used for wire
  colors in crates/shepr-termio/src/blit.rs. The input enums differ, so keep
  adapters and test all 16 names through the palette and blitter. Give the
  palette one panel fallback and named selection blend. The distinct agent
  priority and workspace attention ordering in status.rs is explicitly
  intentional. I found no independent defect in conditional sidebar token
  evaluation, scroll-lane ticket handling or the list reveal calculations.

## TUI-045 - A divider drag can move another workspace's split

**Design hunt, tui-shell.**

*A divider can move another workspace's split*

High confidence in the code path. Actual incidence depends on message timing.

- shell/view/resolve.rs split_hits builds a PaneSplitHit with geometry, path and epoch. shell/view/mod.rs stores no workspace on it. shell/transitions.rs apply_active_snapshot deliberately keeps the old view during a projection gap. PaneSurfaces::pair in shell/presentation/surfaces.rs can move Paired to Passed with no waiting baseline.
- In shell/input/mouse.rs handle_mouse_with_accounting, a new press takes the hit from shown().pane_splits() and the workspace from the latest active snapshot. Those can be A and B respectively. pane_split_target_is_current pauses motion on a revision gap. Release goes through pane_split_topology_matches_hit, which permits a gap if the focused workspace matches the one recorded at press and the presented and any waiting surfaces pass surface_has_split_of. That helper compares only path and epoch.
- Draw A, receive a snapshot focused on B, press A's divider, then release at a different column before B's surface arrives. The recorded workspace is B, the presented surface is A and there need be no waiting surface. This can send LayoutSetSplitRatio for B. Two workspaces with one split each can have the same root path and epoch. shepr-mux/src/workspace/pane_tree.rs starts each tree at LayoutEpoch::default(). shepr-server/src/app/api/layouts.rs handle_layout_set_split_ratio checks the epoch in the named tree. It cannot detect this substitution.

Build a split identity containing workspace, epoch and path at resolution from the paired snapshot. Carry it unchanged in the hit, drag and command. Have one comparison return Current, AwaitingPairWithSameTree or Obsolete. Keep the intentional difference between motion and release during a same-workspace ratio update. Extend shell/input/mouse/tests.rs split_release_sends_final_ratio_during_projection_gap with a press *after* a workspace change, equal epochs and paths, both before and after B's surface arrives.

## TUI-046 - Sidebar and navigator clicks lack the evidence Master clicks carry

**Design hunt, tui-shell.**

*Give sidebar and navigator actions the evidence already used beside Master*

High confidence. There are three representations of a live connection in the shell and some paths carry none.

- shell/navigation/location.rs uses Location plus optional SnapshotIdentity in PinnedLocation. shell/window.rs uses WindowTarget. shell/master/pointer.rs uses a Connection tuple, looks up the connection that produced the committed row, and revalidates on release. shell/view/mod.rs compose_frame populates connections only for Master. Ordinary resolve_frame in shell/view/resolve.rs leaves them empty.
- Ordinary WorkspaceHit and AgentHit carry Location. shell/input/mouse.rs copies that into ClientWorkspacePress in shell/input/pointer.rs. shell/navigation/endpoint_navigation.rs finish_endpoint_workspace_press and handle_endpoint_agent_click call focus_or_activate, which checks endpoint selectability. An inactive machine can reboot between press and release without resetting the presented endpoint in shell/transitions.rs. The release can refer to a reused workspace ID. Even a same-boot reconnect would cancel the equivalent Master click, as shell/master/tests.rs a_reconnect_between_press_and_release_cancels_the_click demonstrates.
- shell/navigation/workspace_navigation.rs navigation_target_valid checks boot, generation and membership for Navigate. shell/overlays/navigator.rs on_mouse takes a Location from committed rows. Its on_key resolves Enter against newly generated rows, including the fallback to row zero in shell/navigation/aggregate_navigation.rs navigator_selected_index if the selection vanished. shell/overlays/mod.rs OpenTarget then resolves a machine's action afresh. The fallback is useful for drawing a replacement selection but can execute it before it was drawn.
- MachineEntryHit reduces the displayed offer to actionable in shell/sidebar/layout.rs. handle_machine_entry_click and handle_endpoint_machine_click look up today's action. PinnedLocation::machine_entry and navigation_target_valid require only that some action exists. A formerly passive machine header can now trigger Connect, or a Retry can turn into Connect. WindowAction::Machine checks the specific action. WindowButton's Choice::Go holds an optional WindowTarget, so two offline offers both have None.

Move WindowTarget into shared session vocabulary as a connection identity issued from an online snapshot. Use a separate machine offer containing endpoint and MachineAction. Attach these to the resolved row or share one compact table per frame. Resolve a painted choice against current availability once at activation. Distinguish an agent pane from an arbitrary navigator pane when checking membership. Keep the local reconnect pick and passive status rows explicit. Keep the remote conditional stop check too. shepr-remote/src/server_lifecycle.rs probes and stops by the boot it observes during Restart. That protects the interval after that probe. The confirmation in shell/overlays/confirm_restart.rs currently knows only the endpoint and label.

## TUI-047 - Copy motions and linewise yanks use stale or clipped coordinates

**Design hunt, tui-shell.**

*Copy has two incompatible answers about stale coordinates*

High confidence.

shell/copy/mod.rs surface_presented changes session.rows on a resize or screen switch. shell/copy/keys.rs dispatch_copy_operation and shell/ledger.rs Work::CopySearch carry both flight and rows. apply_copy_search_result checks row validity. Work::CopyMotion carries only flight, pane and origin. apply_copy_motion_target accepts a result if pane and numerical cursor still match. Reflow or a screen switch can leave that origin unchanged while changing the text the result refers to. Both tickets are the same Ticket type, making the two arguments to complete_copy_search swappable.

Use a row-space generation for both motion and search, distinct from operation identity. Separate search cancellation from row-space changes if clearing a prompt should invalidate only searches. A stale answer should finish its own flight and replay eligible queued input without moving the cursor. Mirror shell/copy/tests.rs an_in_flight_search_answered_after_a_resize_finishes_without_applying for motion and for a same-size alternate screen switch.

A second concrete mix-up is linewise copy. shell/view/mod.rs PaneHit has full pane_size and clipped content_rect. shell/copy/mod.rs CopySession.geometry is full, and keys.rs deliberately uses visible_size for cursor movement. shell/navigation/actions.rs request_selection_copy takes the clipped hit width first, falling back to full copy geometry only without a hit. shepr-server/src/app/api/panes/copy.rs pane_selection_text extracts the supplied range. With 100 columns clipped to 60, a one-line yank ends at column 59. The full-width linewise test and the clipped geometry tests in shell/copy/tests.rs exercise these separately. Carry the existing selection shape to extraction or derive the terminal end from the full grid. Give visible bounds and full grid separate accessors with named dimensions. Test a horizontal clip with text beyond the clip.

## TUI-048 - Replayed copy keys use a later keyboard mode

**Design hunt, tui-shell.**

*Preserve the keyboard observation through copy replay*

High confidence in lost provenance. A mode change during the wait is required to see a difference.

shell/input/mod.rs handle_host_input copies ParsedHostInput.keyboard_mode into a mutable shell field. handle_key queues only TerminalKey in shell/copy/pipeline.rs. shell/copy/keys.rs dispatch_queued_copy_input later calls handle_key with the last mode seen by the shell. A queued q followed by an ordinary key can leave Copy and reach a pane. shepr-termio/src/input/lease.rs press_takes_lease treats generated text and unmodified Enter, Tab and Backspace differently under report-all. A later input stamped with a different mode can cause a missing or spurious lease for the replayed press.

Make the queued unit a key plus the reader's HostKeyboardInputMode. Pass it through lease resolution directly. The same issue of representation occurs in events.rs ParsedHostInput, whose independent event and optional pixel data allow a non-mouse event with pixels. handle_host_input silently drops that combination. shell/window.rs native_input manufactures a zero-cell mouse event and temporarily writes primary and pixel context into Pointer. A typed mouse sample can carry cell or pixel coordinates and the optional native primary text together. Keep HostPixelExtent::cell_for_event in shepr-termio as the mapping authority.

## TUI-049 - Scroll targets are recomputed at four sites without a correction limit

**Design hunt, tui-shell.**

*Scroll intent, confirmation and rebasing need one owner*

High confidence in repeated arithmetic and the absence of a correction bound. I did not measure sustained output behavior.

The inverse of shepr-term/src/scroll.rs ScrollMetrics::viewport_top_row is reimplemented in shell/copy/mod.rs CopySession::offset_for_top and surface_presented, shell/input/scroll_lanes.rs ScrollLanes::answered, and shell/input/mouse.rs answer_pane_scroll. They agree on subtracting the history origin and saturating against the maximum. answered clamps the pinned top, then the mouse handler recomputes the offset even when answered has already returned the correction. ScrollLanes::shown separately clamps the target to the retained interval.

The request starts as usize with zero meaning follow live output. ScrollLane stores two options for target and top plus a queued offset in ScrollFlight. A nonzero out-of-range request still needs the server clamp. An absolute pin can survive after the visible target clears. The comment on answered promises one rebased correction. sent preserves top, and every subsequent mismatching answer can return Next(Some(offset)) again. If output moves the bottom on every round trip and no surface satisfies the pin, there is no one-correction limit.

Give ScrollMetrics a clamped conversion from AbsRow to viewport and bottom offset. Let ScrollLanes own live, absolute and awaiting-clamp destinations and return a final dispatch value. Decide explicitly whether corrections are bounded or track until shown. Test two consecutive misses and a newer queued drag during correction alongside the existing eviction and surface-before-answer cases. Keep ListScroll separate for top-based chrome lists.

## TUI-050 - Menus offer actions that execution would refuse

**Design hunt, tui-shell.**

*Compute action availability from the same targets as execution*

High confidence. Several answers already differ.

- shepr-gui/src/sidebar.rs command_counts returns three usize values for the selected machine's workspace count, focused workspace's pane count and non-stale agents. shepr-gui/src/menus/mod.rs disabled feeds them to shell/window.rs WindowCommand::disabled_reason. PreviousWorkspace and NextWorkspace are disabled with one local-to-that-machine workspace even if a second machine has a workspace. shell/navigation/endpoint_navigation.rs handle_endpoint_navigation cycles the whole eligible fleet whenever multi_endpoint_active. Indexed workspace switching in shell/navigation/actions.rs is machine-local, so changing the one count to a fleet total would break a different command.
- The window enables LastPane when previous_pane_id is Some. ActiveProjection::accept in shell/endpoints.rs records the previous focus even if removed. plain_command_for_action in navigation/actions.rs checks existence and inequality, so closing the previous pane can leave an enabled command with no action.
- shell/overlays/context_menu.rs open_pane_context_menu and items allow SwapWithFocusedPane for any different focused pane. shell/window.rs window_panel hides the item across workspaces, after assigning panel.selected from the unfiltered index. ContextMenuOverlay::move_selection and activate still use the original list. activate_pane_context_action submits a swap and a separate focus. shepr-server/src/app/api/panes/geometry.rs handle_pane_swap treats cross-workspace pairs as a successful no-op. A native agent menu can therefore have different keyboard and visible rows. I did not confirm that the TUI can open this menu on a foreign workspace.
- Zoom's lone-pane rule is independently encoded by open_pane_context_menu, plain_command_for_action and disabled_reason. These agree on the normal case. Keep the server's independent enforcement on current state.

Have a shared action resolver produce an available plan with concrete targets or a typed disabled reason from a snapshot and fleet index. Use it for the menu, palette and binding paths. Resolve again at dispatch against current evidence. Give menu rows stable actions, derive the selected visible index after filtering and let both renderers consume the same eligible list. Keep local-only window commands in GPUI.

## TUI-051 - Fleet navigation depends on sidebar rendering

**Design hunt, tui-shell.**

*Navigation, recency and rendering have the wrong dependency direction*

High confidence in structure. Medium confidence in the intended order after a reboot.

shell/navigation/aggregate_navigation.rs AgentPanelModel builds keyboard targets from sidebar/agent_sidebar.rs AgentRow, including resolved terminal tokens. It imports priority from presentation/status.rs. NavigatorIndex stores overlay rows, clones EndpointState and takes a NavigatorOverlay to query them. shell/endpoints.rs rebuild_endpoint_models rebuilds both across the fleet after one endpoint changes. shell/window.rs window_agents then strips most of the prepared terminal content. A native or observer session pays for the TUI's token and search preparation. I did not profile this.

Give the fleet projection a per-endpoint index of workspaces, panes and agents. Keep joins, the choice of foreground_cwd before cwd (currently AgentRowIndex::agent_row and NavigatorIndex::build), and ordered targets there. Let terminal templates and navigator search formatting project independently, on demand. Keep the distinct path displays and the distinction between attention_rank and status_priority. Cache per endpoint so a one-machine change does not rebuild every machine's strings. Query with a filter and search terms, independent of the editor and overlay scroll.

cache_endpoint_snapshot_at_generation compares state_change_seq by pane ID and clones agent_recency without checking the old boot. If a new boot reuses both an ID and sequence, an unrelated agent can inherit priority. Scope comparisons to a boot. Distinguish server sequence from the client's cross-machine observation order, currently both u64. Preserve recency on a same-boot reconnect.

There is also duplicated navigation policy. handle_endpoint_navigation and plain_command_for_action each choose previous/next workspace deltas, find the current row and decide how to reveal the result. cycle_index and agent_target_index already own the actual stepping. accept_navigate_selection and handle_endpoint_navigation separately choose immediate versus deferred agent reveal. The mouse sidebar toggle in shell/input/mouse.rs omits reveal_selected_workspace requested by record_binding(ToggleSidebar) in navigation/actions.rs. Put target choice, reveal intent and sidebar toggling behind semantic actions. Keep the narrower Navigate viewport limit explicit.

## TUI-052 - Window help lists hardcoded keys and the wrong scroll units

**Design hunt, tui-shell.**

*Native Help is disconnected from both its bindings and its scroll units*

High confidence.

shell/window.rs window_panel appends hard-coded voice rows including Ctrl+Shift+Space, Ctrl+Shift+D, Ctrl+Alt+Space and Ctrl+Alt+M. shepr-config/src/keybinds/window.rs defaults speech to Alt, speech_master to Alt+Shift and both toggles to unbound. shepr-gui/src/voice/mod.rs shortcut consults configured actions, and shepr-gui/src/input.rs speech_hint already uses window_label. Even the microphone and language entries that match defaults cannot track edits. Generate native help from the validated window bindings installed by client_loop/window.rs WindowSession::connect and the same action descriptions as shepr-gui/src/input/commands.rs. Distinguish unbound commands from fixed gestures.

shell/overlays/help.rs help_lines and layout count wrapped terminal lines with group headings and blanks. HelpOverlay::on_key clamps against those rows. shell/view/resolve.rs still lays that overlay out for the native window even though view/draw.rs skips drawing it. shell/window.rs uses help.scroll() as a native item index in a flat list with extra rows. shepr-gui/src/menus/mod.rs uses model.selected for reveal. A voice-only search can yield one TUI no-match line and several native hits. Use a filtered list with stable entry IDs, a TUI wrapped-line viewport and a native item viewport. Only the shared query and semantic commands should cross that boundary.

## TUI-053 - Pointer capture has several owners

**Design hunt, tui-shell.**

*Give a pointer sequence a single owner*

High confidence in routing order. The lost-release case is a static scenario.

shell/input/pointer.rs Pointer holds separate optional chrome drag, workspace press, Master press, pane gesture and a Master gesture flag. MouseSelection owns more drag state. shell/input/mod.rs handle_raw_event routes Master and machine badges before shell/input/mouse.rs handle_mouse_with_accounting. That function handles settling, capture, notice dismissal, drag updates, release, overlays, scrolling, hit testing and command emission in one long sequence. shell/notices/machine_diagnostics.rs handle_machine_badge_event can consume a fresh left press before the lost-release settlement at the top of the mouse function. It deliberately passes releases onward. A lost workspace press or split drag can thus see the badge click's release. A new pane down while a pane gesture is recorded is swallowed by a different branch. Focus loss synthesizes pane releases but deliberately preserves some chrome drags.

Create a pointer router that owns press replacement, capture and release per button. Record Master consumption even when the press hit no target. Keep hover, double-click history and OwedSidebarSettle independent. Give the individual drag owners narrow update, finish and cancel functions. Reuse the final target calculation for motion and release with an explicit throttle policy. Move hit dispatch out of notices and leave diagnostic storage there. Test lost release followed by a badge press, keyboard closure mid-Master gesture, and a release across an overlay. Those sequences are better boundaries for the large mouse test suite than the current file split.

## TUI-054 - One shell state serves two hosts

**Design hunt, tui-shell.**

*Make the shared session independent of either host*

High confidence in the dependencies. This is the larger rewrite I would undertake.

client_loop/mod.rs already parameterizes ClientLoop by host. Yet shell/state.rs ClientShellState is simultaneously a terminal editor, projection owner, window mailbox and Master client. client_loop/window.rs present drains interrupts, observed, master and names into WindowUpdate. The TUI drains master in pump_master and observed in follow_master. The ownership distinction depends on the early return when chat is absent and config.native_window is true. WindowSession::observer builds the same shell with a placeholder grid. WindowSession::connect mutates the terminal config to native and replaces the keybindings. shell/window.rs then reuses compose_frame, including terminal overlay layout, and builds a second panel model. Even the TUI asks window_endpoints for its Master connection.

I would keep one loop for admission, deadlines and dispatch. Give it a session model with endpoint projections, typed connection targets, paired panes, command ledger and fleet indexes. Route admitted replies to their consumer directly. Have a shared interaction layer for semantic actions, copy, gestures and editor state. Put terminal layout, chrome, host modes and the TUI chat view in a terminal adapter. Put WindowFrame, WindowPanel, native shortcuts and receipts in a window adapter. An observer should need only the session and response delivery. Use ordinary Rust modules first. There is no obvious reason to introduce a new crate for these internal boundaries.

Move behavior with the data. shell/navigation/actions.rs currently owns selection extraction, boot notices, server errors and endpoint failure display alongside keybinding translation. shell/sidebar/sidebar_tokens.rs owns SectionSplit and expanded section geometry while sidebar/mod.rs owns collapsed geometry and sidebar/layout.rs consumes both. Put geometry with layout, sort state with ChromeLayout, selection extraction with selection and notice translation with notices. shell/presentation/topology.rs contains only the hash used by sidebar/preferences.rs path_for_local_endpoint. Move it there. Hash the socket's actual OS bytes if non-UTF-8 paths are permitted. to_string_lossy can merge distinct paths. I did not check which path sources permit those bytes.

## TUI-055 - Notice identity is assembled from optional parts

**Design hunt, tui-shell.**

*Keep the cause and the displayed identity of a notice*

High confidence.

shell/notices/mod.rs ClientEndpointNoticeKey is a product of two optional identities, kind and code. queue_boot invents a Rejected kind for boot information. command_succeeded reconstructs a timeout key with endpoint_id None. reset_endpoint and push consult boot_seen to identify a boot card even though NoticeCode::Boot already says so. shell/notices/machine_diagnostics.rs constructs another special key. shell/navigation/actions.rs push_endpoint_notice infers boot scope from Unavailable while shell/ledger.rs can explicitly attach a boot to that same kind. These are different legitimate scopes carried by conventions. VisibleBody suppression makes rendered prose part of identity.

Use variants for a boot notice with endpoint and boot, a command outcome with boot and kind, a machine diagnostic and a local notice. Derive deduplication, lifetime and severity there. Keep variable details where they distinguish genuinely different messages. shell/input/mod.rs paste_rejected_notice and navigation/actions.rs receive_paste_rejection build a local string and title while receive_server_notice maps LimitKind::InputPayloadBytes to the same title and code. Use the typed limit vocabulary in shepr-protocol/src/limit_exceeded.rs for both.

There is an observable mismatch in dismissal. shell/view/mod.rs FrameCommit carries notice_revision and checks it before starting a lifetime. shell/window.rs DismissNotice checks that same revision. The terminal mouse branch uses the previous view's notification_toast rect and advances whatever is visible now. If card B replaces A but the write fails, clicking A can discard B unseen. Store the revision on the committed NoticeCard and use one dismiss-if-current operation. Test it with the existing refused-frame writer. Keep boot queueing, diagnostic reopening and the independent transient error timeout.

# How each report spells its paths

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

**Hygiene hunt, terminal.**

Static reading only. Paths below start in crates/ unless otherwise stated. I followed the four terminal crates into their immediate consumers, the relevant documentation, build rules and the registry sources for Cargo.lock's alacritty_terminal 0.26.0, vte 0.15.0 and unicode-width 0.2.3. I did not build, run tests, exercise a terminal, measure memory, check live host behaviour or verify the behaviour of newer releases. Examples below are deductions or proposed test cases. Confidence is high for the source observations. I call out uncertain consequences separately. Findings are grouped by ownership, without ranking.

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

**Design hunt, tui-shell.**

Paths below start in crates/shepr-client/src unless they name another crate. This is a static review of production paths and selected tests. I did not build, run tests, reproduce timing windows, or exercise a real terminal, window, server or fleet. I followed calls outside the shell to check their contracts. I did not audit connection management, usage figures or all the other clients.

I would start with the identity of what the user acted on. The shell already distinguishes the latest snapshot, the surface paired with it, and the frame the host accepted. Several input paths throw that distinction away at the last step. The next largest win is to give the full and incremental surface paths the same state transitions. Then I would separate the shared session from the two host interfaces.

# What the hunters would keep, and what they did not check

**Defect hunt, tui-shell.**

I found no separate actionable defect in the terminal size fallback,
mode restoration, notice deduplication, ledger ticket matching or Master
revision and proposal review checks I inspected. I did not verify every
terminal protocol, navigation permutation or overlay layout. I followed
effects across the shell boundary for the findings above. Endpoint
management and account figures were outside this review.

**Hygiene hunt, tui-shell.**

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

**Design hunt, tui-shell.**

- shell/presentation/surfaces.rs models held versus paired data directly. Its generation check plus shepr-surface's shared admission predicate is a deliberate recheck. shell/endpoints.rs revision_is_older also already has one owner for cache and projection.
- The pure resolve, draw and commit sequence, LastComposition occlusion facts and terminal_output.rs blit commit after successful output are strong foundations. Keep the distinction between server input modes that apply immediately and painted controls that need a receipt.
- shell/master/view.rs counts continuous review from the end of a proposal and ties it to a painted stamp. shell/master/tests.rs covers skipped frames, unknown delivery, late replies and a live check across receipt updates. Keep those tests as behavior contracts across the session split.
- shell/sidebar/chrome.rs ChromeOrigin and initial_chrome preserve provenance through initial sizing and restoration. terminal_geometry.rs keeps the padded pixel extent separate from rounded pitch. Both encode distinctions that a simpler pair of numbers would lose.
- shell/state.rs SHELL_TIMERS pairs each deadline with its handler. client_loop/mod.rs bounds ready-event preference when a deadline expires. Keep both. The independent one-shot invalidation flags are reasonable where OR really is the whole operation.
- shell/input/events.rs already uses the protocol's InputBatchCharge. The ledger's tickets, per-pane scroll lanes, explicit parked copy session, absolute row types and shared terminal width functions are worth building on. I would prioritize the missing ownership boundaries above over wrapping every integer or moving every large test module.
