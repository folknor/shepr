# Master pane jump

Based on master 7b4c6c9b. No commit.

The model marks a start with `show: true` or requests `drive: show` for an
existing pane. When discovering first it must mark the list too. The server
admits the request before tool output can add one. It keeps one marked start
in execution order. Showing uses drive read and discards the reply and offer.

Only a successful Say arms the sending window. It checks the owner index
against the live turn list and consumes the matching run and report once.
Decisions do not arm it. Automatic and manual visits share the live drive
check, connection generation, navigation and paired frame. A hand-started
agent can lack a drive origin. In that case the check uses the server boot,
machine, public pane and agent kind. A same-kind replacement inside the same
pane without an origin cannot be distinguished by drive.

Tests used the local private window with mock turns. Two window states and
remote identities were exercised below the window. No real SSH or models.

## Findings

- The mock chose a random Claude session even for a drive launch. It now
  honors the supplied id. An optional delayed mock observation lets both
  starts in a batch run by acknowledging the exact initial message.
- Drive can return before the sidebar snapshot includes the pane. The first
  regression run caught this at `target/dev-window/jei3tvom/failure.png`.
  The shared Open pane path now waits within its existing deadline before
  dispatching navigation.
- Waiting for a sidebar row was insufficient. The same hang on a manual
  click at `target/dev-window/423efbih/failure.png` showed the pane selected
  behind Master. The session could defer the paired frame waiting for a
  paint that would never come. During Opening it now keeps composing until
  the target frame can take over. Twelve repeated visits passed, including
  menu cancellation followed by a manual click.
- The mock prompt sometimes has extra horizontal rules after terminal
  resize. The narrow window also clips a tab near Commands in the batch
  picture. Left both outside this change.

## Pictures

Paths relative to `target/dev-window/` from manual runs.

| Case | Picture |
| --- | --- |
| Keyboard reaches Claude before receipt | `3x7b06lt/final.png` |
| Back in Master while waiting | `_1xsfu2d/final.png` |
| Ordinary start | `4a92z665/final.png` |
| Typed meanwhile | `b7h_urtr/final.png` |
| Approval and button | `u9pwqr0q/review.png`, `bj4js7z6/final.png` |
| Yes and Enter | `9jv97apo/final.png` |
| List and show existing | `wpbb9u67/final.png` |
| Second of two | `lb7_9q_z/final.png` |
| Both marked, first wins | `bhrwjy4m/final.png` |
| Missing pane | `jygvhh8_/final.png` |
| Strict show | `sbyl7ro6/review.png`, `sbyl7ro6/final.png` |
| Menu interrupts, manual Open pane works | `vub7swrh/menu.png`, `vub7swrh/stayed.png`, `vub7swrh/final.png` |

## Verification

- `brokkr check` passed with 4274 tests passed and 10 ignored.
- `python3 -u scripts/window/test.py` passed, including the new jump cases.
- Logs in `target/master-jump/` are `final-check.log`, `window4.log` and
  `stress.log`. The earlier suite process ended with signal 15 after the
  concurrent scenarios. The full standalone rerun exited successfully.

## Follow-up on spoken orders and history

The recorded Alt+Shift reproduction failed on the first build at
`target/dev-window/ipx89byq/final.png`. The second half of the shell line
went to the mock Claude. Both tests for returning to the live transcript
also failed before the fix.

Input now cancels through final speech decoding, drive verification and
the frame wait. Verification leaves the original pane available. GPUI
can draw during key dispatch before it presents that draw, so only a
frame callback can now hand over the keyboard. It checks the navigation
number and focused surface again. The original Enter is consumed through
release. Reading history uses up a result even if the window already has
the latest server revision.

The window suite runs the new spoken test when the audio clip and local
models from the audio scenario are present. The Master response and the
launched Claude are still mocks. The updated `brokkr check` passed with
4276 tests passed and 10 ignored.

Pictures from the follow-up under `target/dev-window/`

- `bdz0eaan/typing.png` and `bdz0eaan/later.png` show the reported sequence.
  The shell keeps the whole `echo one two` line while Claude starts in fern.
- `5884w6ne/later.png` and `hwkvinfk/later.png` show a click and a drag
  keeping the keyboard in the shell.
- `5ff2zl0g/later.png` shows the control. Pointer motion and scrolling
  leave the request live and the next text goes to the visible Claude.
- `271rx9sc/final.png` is the automated spoken regression.

The final `scripts/window/test.py` run exited 0 including the recorded
speech test (`target/dev-window/crhyawiw/final.png`). Logs are in
`target/master-jump/input-window2.log` and `target/master-jump/input-check.log`.
