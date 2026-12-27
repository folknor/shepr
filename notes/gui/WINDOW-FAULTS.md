# Window fault handoff

Pictures and tree dumps are local under `target/window-faults/`.
The paths below are relative to that directory. The driver used the
shared master checkout, with GUI changes starting from dc587c0b.
The server and fixtures were changing concurrently.

## Pictures

- In many, compare `before/commands.png`, `before/escape.png` with
  `after/commands.png`, `after/escape.png`. After filtering and Escape,
  typing X appends it to the draft. Previously it reached Claude.
  With the caret one place left, see `after/palette.png` and
  `after/caret.png`. The X lands before the final t in "My draft".
- Compare `before/master.png` and `after/master.png` for the first-turn
  footer. The folder toggle opens the path in `after/folder.png`. `after/approval.png` includes the model and context.
- Compare `before/approval.png` with `after/approval.png` and
  `after/narrow.png`. Commands then Escape leaves the proposal pending
  in `after/review.png`. A deliberate Deny gives `after/denied.png`.
  In `paged.toml`, `after/page1.png` only offers Next. The decision
  buttons appear in `after/page2.png`. Typing yes into Commands then
  pressing Escape leaves the card pending in `after/pending.png`.
  Clicking Deny gives `after/rejected.png`.
- In `talk.toml`, compare `before/hover.png` with `after/hover.png`.
  The preview reads "Answer 9 Read fern guide and review details."
  Hovering the named link in `after/link.png` shows its own URL.
- Compare `before/everything.txt` with `after/everything.txt` for roles,
  names and selection. Named clicks give `after/workspace.png`,
  `after/agent.png`, `after/account.png` and `after/mic-selected.png`.
  The voice controls appear in `after/voice.png` and `after/controls.txt`.
  A named click on Close error takes `after/failure-bar.png` to
  `after/closed.png`. The navigator has repeated "work" titles.
  See `after/nav.txt` for the distinct names, `after/nav-names.png`
  for the list and `after/chosen.png` after clicking the w1:p1 row.
- `after/search.png` shows the four defaults. In `changed.toml` each
  shortcut adds Shift. Ctrl+Home leaves the tail in `after/old.png`.
  The new keys give `after/first.png`, `after/second.png`,
  `after/back.png` and `after/last.png`. Clicking the named third tick
  gives `after/third.png`.

## Other observations left alone

- With `fkey.toml` on the original GUI, Commands shows F8 for Toggle
  Master in `before/f8keys.png`. The driver's `key:F8` leaves the shell
  visible and prints characters at its prompt in `before/f8.png`.
  F8 also failed to jump to the start in `remap.toml`, shown in
  `after/bindings.png` and `after/remapped.png`. This was on Xvfb
  with xdotool. A physical keyboard was not tested.
- Searching Commands for "go to" gives no matches in `after/goto.png`.
  Searching for "navigator" opens the panel titled "Go to" in
  `after/navigator.png`.
- On the narrow window the limits heading and shortcut run together.
  See `after/narrow.png`.
