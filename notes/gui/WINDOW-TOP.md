# Window top

The workspace row belongs to both panes and Master. Only the selected
machine supplies the workspace target. The spare width after the last
tab has the same create action as +. The recording indicator consumes
presses in its lower half so they cannot start a workspace gesture.
Lua still owns the tab slot. Full-window review keeps its own surface.

A title press must survive redraws and the pointer can leave the bar in
one motion. Track it on the desktop and let the compositor take the move
on motion. The compositor may swallow release. Treat the next press as
a new gesture. Keep voice controls on click and keep the voice strip
outside the title gesture when Lua positions it elsewhere.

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

Private Xvfb on bygg and private headless Gnome on plantasjen, with
shepr-gui shot. Used silence through a paced `ALSA` file and a stand-in
pw-dump. Checked Bash, Nano, the layout examples, hold, toggle, cancel,
empty result expiry and the workspace creation dialog. Restarted with
English and a named microphone. Removed the test name, then restored it
with no matching `PCM` to check the actual open and recovery controls.

No owner desktop, staged trial, live microphone, physical hotplug,
speech recognition quality or remote workspace creation test.
