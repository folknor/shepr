# Inline dictation

## Choice

On Gnome the permanent title bar already has the room. Leave the name
and a grip on the left, keep the desktop's button order, and use the
rest for speech. Where there is no client title bar, including fullscreen,
reserve a fixed strip. There is no recording-dependent change to terminal
geometry, scrollback or chat height. Only the requested microphone list
floats. The sample in examples/layout/strip.lua places voice near the
bottom. Omission means automatic placement so older layouts get the
controls too. The Lua worker never sees the transcript.

Use a single navigation row. In Master the conversation tabs take the
place of workspace tabs. Panes returns to workspaces. This saves one
row even during silence. Keep Commands with the tabs.

Use the second reference's waveform as the main cue. The capture
worker computes the root mean square over only the samples `ALSA` returned. Level history
has a separate watch channel so it cannot replace a final result or
preview. The drawing canvas is a sibling of the cached desktop. `GPUI`
also invalidates a view's ancestors when a child changes. Nesting the
meter inside the chat would have redrawn the chat at microphone cadence.
The bar reserves the exact bounds and owns all input. The meter paints
only in that space. No second capture, sample storage or animation timer.

An empty, visible target chat can show tentative words as a single
placeholder showing the latest words. They never enter editor state. Changing chats,
typing, composing text or cancelling removes the placeholder. Pane
dictation and a busy message box leave the waveform alone. Final text
still follows the existing draft and approval rules.

The old result stack kept successful submissions as well as failures.
Only errors and review text now enter it. A subsequent recording hides
them until it ends. Closing the picker does not dismiss a result.
Changing language or input cannot replace the error. Pane failures with
a preview retain those words for Copy without pasting. A local queue
accepting a paste is still no proof of delivery.

## References

Fylgja's chat.rs replaces the live words and follows the end. T3 Code
(`MIT`, T3 Tools Inc.) uses a level line, compact stop control, separate
error controls and a global indicator for a hidden target. See
VoiceLevelLine, VoiceInputPill, ComposerSpeechButton, VoiceInputErrorPill
and GlobalVoiceInputIndicator in its web chat components. Used these
ideas with one fixed location for all targets. No retry action because
a new recording needs its own target. I found no comparable dictation
UI in herdr-app's crates. No source or assets copied.

## Checks

See `.reports/gui/VOICE-INLINE/` on bygg. The Xvfb scripts use
`npsc-short.wav` from the Norwegian Parliamentary Speech Corpus in the
rost checkout. Repeating the same clip gives a long utterance. A private
`FIFO` paces the file input to the existing recognizer. A stand-in
pw-dump advertises a named microphone the private `ALSA` setup cannot
open. No generated speech, desktop session, live microphone, real agent,
deployment, trial edit or fleet sync. No judgment of speech quality
or measurements of graphics performance.

- preview.png and fullscreen.png show Bash and Nano. The pane and master
  pictures come in normal and small sizes. Check live, long, done,
  cancel, picker and error. The paste waits for Enter. The pre-existing
  draft stays in place during capture and combines with final words.
- empty, empty-long and sent use a hold with a stand-in Master. The
  editable box shows only the end of tentative text. The final order
  appears in history, with no Queued result. The model, effort and folder
  control use the footer. Hover Send for the keyboard hints.
- hidden-review and hidden-preserved show a dictation into a hidden
  Master draft from a pane. Closing the picker preserves the result.
  Dismissing the result leaves the draft in place (hidden-draft).
- copied shows the complete error pasted into the private shell without
  Enter. commands-click, custom and reset exercise Commands from chat,
  the Lua slot below panes and keyboard recovery.
- `WAYLAND-WINDOW` has the private headless Gnome run on plantasjen.
  Look at chat-live, terminal-live, mic-click and error as well as
  commands, moved, resized, menu, maximized and tiled. The extension
  sends keys only to that private session.

For repeat builds, a changing source tree can give different build IDs
to the two siblings. Check the pictures for actual content. The shared
check also saw temporary copies in other preview directories. Keep
scratch trees below a target directory.

## Taller waveform

The two automatic rows share their spare width during capture. A
flexible spacer after the last tab measures the visible gap before
New or Commands. Only the intersection with the title slot is usable,
so the name grip and desktop buttons stay clear. The indicator waits
for both measurements in the same frame. It cannot change either row's
layout. An explicit Lua voice widget uses its own rectangle.

Allow 244 pixels for the waveform and its quiet line, plus 8 pixels
on either side. The meter shows up to 96 recent levels across 384
pixels. With one tab the default gives it about 46 to 50 pixels of
height. Crowded tabs and narrow windows keep the compact indicator.
The input name stays in the idle controls.

Under the same report directory, see xheads.png and the big-master,
big-pane, many-master and many-pane pictures. The Xvfb widths are
1170, 960 and 390. The big-stop, big-new, big-first, big-back and
big-commands captures exercise the controls during recording.
Big-custom uses strip.lua. Compared the wide capture beside the
owner's reference in memory only. The private picture stays out of
the reports.

See wayheads.png and tall/`WAYLAND-WINDOW` for the headless Gnome
session. Tested both views maximized and tiled (1440 and 720) with
one and eight tabs. Used the name grip to move the window during
capture. The loss of focus ended capture. Also checked resize, menu,
maximize, tile and close. Did not exercise minimize or measure frame
time.

## Keep the selected chat visible

Master now reveals the selected tab on selection or width changes.
It also accounts for Commands returning after a resize. The temporary
fallback row can have the same width but more room for tabs. Polling
and typing leave a manual scroll alone.

Compare oldresize.png and resize.png under the same report directory.
With eight chats in Xvfb, narrowing from 1170 through 960 to 390
pixels used to hide the selected tab. The full tab now stays visible
for Chat 8 and Chat 7, including during capture and with a panes-only
Lua layout. The unit test covers when to request scrolling. The
pictures check actual positioning. Did not repeat the Wayland run
for this follow-up.
