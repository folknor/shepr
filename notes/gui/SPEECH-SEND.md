# Pane dictation

## Private PTYs

I started both installed programs in an empty directory under target.
I typed hello draft and Ctrl+A without submitting. I did not answer
login, trust or import questions. I did not use the owner's panes.

- Codex drew a bold U+203A, a space and "Ask Codex to do anything"
  in SGR 2. The visible cursor was at column 3. I saw this at startup
  and with a private Codex home using a local provider with no listener.
  Typing replaced the hint with normal text and moved the cursor to
  column 14. Ctrl+A returned it to column 3 without dimming the draft.
- Claude Code 2.1.358 initially asked about external imports. With
  CLAUDE_CODE_DISABLE_CLAUDE_MDS=1 and --setting-sources user it drew
  two horizontal rules around U+276F, a nonbreaking space and an inverse
  blank. It hid the hardware cursor but positioned it at column 3.
  The draft used normal text. Ctrl+A inverted the first character
  and returned the hardware cursor to column 3.
- I did not see a Claude Try hint, a suggestion after a turn, or a
  rotating Codex example. No model turn was run. The Claude mock combines
  the observed inverse cursor with an inferred faint hint. A hint painted
  with colour alone, a normal-intensity first letter, or text continuing
  onto a second line gets paste only.

## Decision

The former text check required a bare marker. The new check matches the
current composer to the live cursor row and checks all cells from column
3 to the margin for blank or faint content. Cursor position alone would
submit a draft after Home. The terminal lock covers only the row inspection
and revision check. Screen detection and foreground process checks run
outside it. The final queue admission still checks for redraws.

Blocked state, a detected dialog or missing evidence leaves dictation
as paste only. A stale working title can outrank a visible permission
question, so the server also checks the screen without OSC evidence
before appending Enter. Ordinary Paste follows the original input path
in every state, including when the owner pastes an answer to a question.

## Window checks

I used scripts/window.py with the audio scenario's clip and models,
one private instance per row. Each run held Alt over the pane for 4.7
seconds. The screenshots and mock call logs are local, under
`.reports/speech-send/`. The calls files contain the original mock JSON
lines. The shell has no mock, so its file is empty.

| Pane | During Alt | After release | Mock calls | Result |
| --- | --- | --- | --- | --- |
| Idle Claude | [hold](../../.reports/speech-send/claude-hold.png) | [after](../../.reports/speech-send/claude-after.png) | [log](../../.reports/speech-send/claude.calls) | One prompt |
| Idle Codex | [hold](../../.reports/speech-send/codex-hold.png) | [after](../../.reports/speech-send/codex-after.png) | [log](../../.reports/speech-send/codex.calls) | One prompt |
| Working Codex | [hold](../../.reports/speech-send/working-hold.png) | [after](../../.reports/speech-send/working-after.png) | [log](../../.reports/speech-send/working.calls) | One prompt |
| Claude draft | [hold](../../.reports/speech-send/draft-hold.png) | [after](../../.reports/speech-send/draft-after.png) | [log](../../.reports/speech-send/draft.calls) | Appended, no prompt |
| Claude permission | [hold](../../.reports/speech-send/permission-hold.png) | [after](../../.reports/speech-send/permission-after.png) | [log](../../.reports/speech-send/permission.calls) | Pasted, question still pending |
| Bash | [hold](../../.reports/speech-send/shell-hold.png) | [after](../../.reports/speech-send/shell-after.png) | [log](../../.reports/speech-send/shell.calls) | Pasted, command still pending |

## Other findings

The GUI uses ordinary Paste for speech when prompt_agent is false.
The permission run exercises that path. The transcript appeared below
the question, the pane stayed blocked and the log recorded no prompt.
The server test separately
checks Dictation in a blocked pane and the screen check with a stale
working title. The window can still say Send over a draft even though
the server only pastes. There is no receipt for that decision.

The mock's first redraw repeated long drafts when the text wrapped.
It now saves the prompt origin and repaints from there.

Targeted tests passed with `brokkr test -p` using dictation for
shepr-detect, shepr-vt and shepr-mux, and pane_input for shepr-server.
