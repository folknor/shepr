# Master message box

The draft, selection and history stay local to this window. The anchor
and caret are UTF-8 byte offsets at grapheme boundaries. A snapshot also
remembers which end is active, which side of a soft wrap to draw, and
the displayed decision revision. Sending clears both stacks. A change
of conversation or recovery of a refused order also resets history.

| Input | Action |
|---|---|
| Left, Right | Move one grapheme or collapse a selection |
| Ctrl+Left, Ctrl+Right | Previous word start, next word end |
| Backspace, Delete | Delete the selection or one grapheme |
| Ctrl+Backspace, Ctrl+Delete | Delete the selection or to the corresponding word boundary |
| Up, Down | Move one displayed row, retaining the preferred horizontal position |
| Home, End | Start or end of the displayed row |
| Shift with movement | Extend from the anchor |
| Ctrl+A | Select the draft |
| Ctrl+C, Ctrl+X | Copy or cut the draft selection. Copy falls back to transcript text |
| Ctrl+V | Replace the selection or paste at the caret |
| Ctrl+Z | Undo |
| Ctrl+Shift+Z, Ctrl+Y | Redo |
| Enter, Shift+Enter | Send, insert a line break |
| Ctrl+Up, Ctrl+Down, Ctrl+Home, Ctrl+End | Navigate the transcript with the default window bindings |
| Alt held | Dictate as before |
| Click, drag, Shift+click | Place the caret, select, extend |
| Double or triple click and drag | Select by identifier or logical line |
| Middle click | Paste primary selection at the pointer |

Master accepts only the named window and transcript actions listed in
`input/commands.rs`, plus editing, session and decision controls.
Commands uses the same allowlist and disables the rest. New session
belongs to Master. New workspace stays disabled. Ctrl+Shift+Z is redo.
Tab keeps its existing behavior.

Next machine and next blocked agent leave Master. Switching workspaces
by number or going to the next or previous workspace leaves Master
through Commands or a configured prefix. Direct shell shortcuts remain
inactive here as at e8a27cb7. Reserved keys and their repeats cannot
type into the draft.

Letters, digits and underscores stay together, including Norwegian letters and
decomposed accents. Punctuation such as :: forms its own stop.
Typing groups until a pause of one second, a movement or another edit.
Paste and completed dictation have their own steps. The history keeps
at most 100 snapshots and 4 MiB of text per direction.

## Sources

Compared gpui-kit's input/base movement, selection and undo manager with
Sheprd's text_editing.rs, words.rs and multiline_input/history.rs. Adapted
Sheprd's snapshot, timing and word movement approach for a single draft
with no attachments. See `reference/NOTICE-sheprd.txt`. The GUI uses
unicode-segmentation already in the workspace for iterating graphemes.
GPUI's measured TextLayout supplies the rows, including soft wraps.

## Other faults noticed

- GPUI places the byte shared by two wrapped rows at the end of the
  first. The editor distinguishes the two positions for Home and End.
- The old paste path for platform clipboard events was indistinguishable
  from typing. It now has its own history boundary.
- The 16384 byte limit is enforced at send. Oversized drafts remain
  editable as before.

## Window verification

The shared view uses draft_box. While composing, the preedit temporarily
covers the selection and Send is disabled. No interim words or empty
composition cancellation are added to history.

Used scripts/window.py with the copy scenario from the speech key work.
The pictures are in `target/dev-window/t96vopmf/`.

- keyboard.png shows Ctrl+Shift+Left. Typing registry replaced cache.
  undo.png restores the selection and redo.png restores the replacement.
  Ctrl+Y also restored registry.
- mouse.png shows a drag. word.png selects blåbær_42. worddrag.png
  extends by whole words. Triple click took the whole wrapped line.
  Cut, paste and middle click returned the selected identifier.
- wrapped.png shows Shift+Up in a 16384 byte single line. Holding a
  drag above the box scrolled past the visible rows (edge.png). Cut left
  15997 bytes. Undo returned all 16384.
- soft.png shows Home and Shift+End selecting just the wrapped row.
  Two Up presses across a two-letter row restored column seven.
  A dead acute and e replaced a selected line with é. Undo restored it.
- Selecting Report in the transcript after Ctrl+A copied Report.
  All seven reply and link copy buttons passed the speech key clipboard
  comparisons. The default speech hint was visible in Master and tabs.

The window tests used Xvfb and mock agents. No live microphone or
Wayland input method was exercised.

In the approval scenario, undo after sending left the draft empty.
Cutting and undoing nei left the proposal pending. Enter denied it,
and undo again left the draft empty. See `target/dev-window/py2u81ja/`.

The combined tree passed `brokkr check` with 4269 tests passed and
10 ignored. The speech key notice timing was already in limits.rs.

## Hidden workspace regression

The previous editor build lost w9:p1 on Ctrl+Shift+X. The regression in
`scripts/window/test.py` failed on that build. With the fix the many
scenario kept the same nine pane IDs and agents and the draft stayed
`keep` after each of Ctrl+Shift+X, W, D and R. See
`target/dev-window/qopw5cvi/` for after-x.png through after-r.png,
disabled.png and previous.png. Enter on the disabled close results did
nothing. Previous workspace left Master for workspace eight.
Ctrl+Shift+Z redid the edit.

X11 repeats can look like fresh presses after a prefix. The window now
shares held-key tracking with speech. Holding the close pane suffix x
after Ctrl+B and holding a direct Ctrl+Q left the draft and pane intact.
Typing x after release worked. The menu test checks every generated
action, including actions with no default shortcut.
