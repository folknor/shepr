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

Before the move to a floating panel, an instrumented build replayed a
one-pixel down, move and release through GPUI dispatch at each of the
948 by 28 title coordinates in private Gnome. All 26544 positions
requested exactly one move each while idle, recording and showing a
microphone error. That sweep counted requests instead of moving Mutter
26544 times. Physical compositor moves were sampled separately.

No owner desktop, staged trial, live microphone, physical hotplug,
speech recognition quality or remote workspace creation test.
