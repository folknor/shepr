# Window top

Keep the title bar free. A press inside it arms a move, including on
the buttons. Capture the first motion even outside the surface. Mutter
may consume release, so the next press starts fresh. A stationary
release goes through GPUI's normal click handling. The name and empty
space form one grip for maximize and the window menu.

Only panes show the workspace row. Double-clicking the flexible space
after the last workspace uses the plus action for the selected machine.
Master collapses the whole slot, even in a custom layout. Visibility is
resolved before distributing lengths so gaps and empty groups collapse
too. Keep accepting the old Lua name voice as an invisible leaf. No
fallback row, even in fullscreen or with compositor decorations.

Recording uses a rounded panel over the content. The panel has no
buttons, focus or input handlers. Keep its level canvas beside the
cached desktop so sample updates reuse the terminal and chat paint.
Keep the whole terminal cursor row free, even with a prompt at the top.
For chat the final child of the conversation is the composer with its
footer. Measure it during prepaint. Approval has a separate deferred
surface with a shorter reply box. Interim words still belong to the
message box. In panes the delivery cue is a prediction. The server
owns the final decision.

Silence, including a blank final transcript, drops any tentative words.
Failure with partial words keeps them. A normal draft already holds its
words. Give a brief hint if the draft is hidden. Keep diagnostics for
model setup and microphone failures, log transient failures, and keep
a recovery copy when the destination disappears. A queued paste is
still only a local submission.

Microphone and language have independent private files beside layout.lua.
An edit to one cannot overwrite the other window's edit to the other.
At each recording the worker checks a named device against the same list
as the picker. Default skips that scan. Do not change device mid-recording.
A missing input falls back for this attempt only. Show a short message
on the first such recording and try the preferred name again next time.
A listed but busy input can still fail. The error opens the picker.

## Checks

Private Xvfb on bygg and private headless Gnome on plantasjen with
shepr-gui shot. Used a paced ALSA file with silence and bursts of
random noise, and a stand-in pw-dump. Checked hold, toggle, cancel,
silence expiry and the workspace creation dialog. Restarted with
English and a named microphone. Removed the test name, then restored
it with no matching PCM to check the actual open and recovery actions.

Checked wide, 390 by 350 and 360 by 240 in panes and Master. Loaded all three Lua
examples and an old file with a 40 pixel voice row. The row collapsed.
In Gnome a raw terminal with mouse reporting received press, release
and wheel through the active waveform. A right-click reached the pane
menu. Dragged the frame from the name, spare space, both edges and
over close, including while recording or showing a microphone error.
Checked maximize and the window menu.

Before and after moving the panel, an instrumented build replayed a
one-pixel down, move and release through GPUI dispatch at each of the
948 by 28 title coordinates in private Gnome. All 26544 positions
requested exactly one move each while idle, recording and showing a
microphone error. That sweep counted requests instead of moving Mutter
26544 times. Physical compositor moves were sampled separately.

No owner desktop, staged trial, live microphone, physical hotplug,
speech recognition quality or remote workspace creation test.

## Landing state

On master, 80087e16 contains title gestures, tab double-click, local
preferences and result handling. 639148c4 supersedes the shared tab
row and inline design with the floating panel, removes the Master row,
collapses legacy slots and updates docs/layout.md. Both passed isolated
brokkr checks. The latter ran 4260 tests with 10 ignored. The shared
tree also has other agents' pending edits. The temporary move counter
was only in the test copy in `.reports/gui/WINDOW-TOP/target/src`.
All production work from that copy is committed. The final handoff
check uses `target/WINDOW-TOP`. Both folders are disposable after
landing. The private test directory on plantasjen was removed.

## Left

- `CONTEXT-MENUS` still has crates/shepr-gui/src/menus open. No edits
  made there by `WINDOW-TOP`. Add Choose microphone and Dictation
  language: Norwegian, switch to English (and the reverse) to Commands.
  `WINDOW-KEYS` already has both actions in input/commands.rs in the
  shared tree. Use that list once, with the current language label
  derived from voice.language(). Actions call microphones(cx) and
  switch_language(cx). Keep shortcut labels from shortcut_label.
  Verify filtering, Enter and click with scripts/window.py.
- In the combined working copy Ctrl+Shift+P did nothing in Master.
  input.rs dispatch and menus/mod.rs must allow Commands from Master.
  The terminal surface is parked there. Use display.destination()
  rather than requiring display.surface when opening. Preserve the
  destination check before dispatch. Verify opening via keyboard
  without the tab row.
- `WINDOW-KEYS` owns the uncommitted gesture fields in voice/mod.rs and
  hold.rs. The corresponding adaptation in voice/bar.rs is in the
  shared tree only. Keep it with those changes. It skips hidden holds,
  predicts Send or Paste via prompt_agent and can_submit, and shows
  Release Alt, Tap Alt or the configured shortcut. The committed overlay
  uses the shortcuts and plain pane paste of its base revision.
  Reconcile docs/drive.md with the overlay, English language names,
  Commands and Copy error or Copy text when its owner has landed.
- My first Xvfb double tap run used a one-shot `FIFO` writer. A cancelled
  tap could consume it, leaving the next open waiting. Use a persistent
  writer that reopens after BrokenPipeError. Verified silence expiry
  this way. Private Gnome and Xvfb both showed the combined key changes.
  Master approval and long drafts were not separately exercised.
