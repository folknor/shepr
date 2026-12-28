# TUI shell defect hunt

Static review only. Paths beginning with shell/ and client_loop/ are under
crates/shepr-client/src/. I traced the relevant producer and consumer code
and read test cases. I did not build, run tests, start a client, measure
timing or exercise a real terminal, display server or SSH connection.
Confidence describes the code path, not how often the condition occurs.

## 1. A restart can be confirmed before the question appears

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

The restart question also says agents are resumed where possible.
docs/config.md and the restore cards describe a choice for each agent.
The question should explain that the owner must choose.

## 2. Restore input can reach a shell while the restore card is still on screen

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

## 3. The clipboard manual gives an unsafe guarantee about pane dictation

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

## 4. Ctrl+C can interrupt a pane instead of copying a double-clicked word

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

## 5. A row patch can bypass word-selection invalidation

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

## 6. Bracketed paste falls out of the copy-mode input queue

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

## 7. Visiting Master can lose a keyboard selection or leave copy state stale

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

## 8. The configured cwd token always gets zero columns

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

## 9. Two accepted bindings are shadowed by fixed keys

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

## 10. An older program copy can overwrite a newer manual copy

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

## 11. Concurrent TUIs overwrite unrelated remembered sidebar changes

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

## Smaller contract discrepancies

- High confidence. docs/config.md says a line with no remaining tokens
  takes no space. Configure an agent row containing only machine on a
  single-server client. token_definitions.rs removes the line, but
  shell/sidebar/layout.rs reserves at least one row and agent_sidebar.rs
  substitutes a state icon. The same occurs when rules hide every token.
  This may be an intentional minimum to keep agents reachable. Document
  the exception if so.
- High confidence. The configuration table in docs/config.md lists
  toggle_speech and toggle_speech_master twice with the same defaults.
  This was incidental to checking the clipboard guidance.

## Review boundaries

I found no separate actionable defect in the terminal size fallback,
mode restoration, notice deduplication, ledger ticket matching or Master
revision and proposal review checks I inspected. I did not verify every
terminal protocol, navigation permutation or overlay layout. I followed
effects across the shell boundary for the findings above. Endpoint
management and account figures were outside this review.
