# Microphone errors

The window writes rotating tracing logs under
`$XDG_STATE_HOME/shepr-client/gui/shepr-gui.log`. State home defaults to
`~/.local/state`. The third debug trial uses
`.reports/gui-trial-3/state/shepr-dev-client/gui/shepr-gui.log`.
Dictation worked for the owner there with no failure in the log.

Look for `client.dictation` with the default log filter. Each failure
names the selected PCM, step (the ALSA function if available), error
chain and both runtime directory settings. Listing failures identify
the failed scan and the current selection. Missing input advice stays
out of the capture log. Decoder failures retain the existing safe
classification. Never log the worker update, audio, preview or draft.

Copy status copies the full displayed message. Copy still takes just
the transcript. Both pane and Master use this panel. Scroll the body
and dismiss with Escape. The picker opens no streams. System default
and named PipeWire sources precede card-specific plughw and sysdefault
hints. Both can convert formats and worked in the earlier external
probe. A busy or disconnected card can still fail at record time.

## Evidence on plantasjen

- In a disposable checkout subdirectory I ran a temporary portable
  debug GUI build inside a private headless Gnome Wayland session.
  It used the GPUI application loop, a worker thread, local models,
  Voice::record and system libasound.so.2. I bounded the read loop to
  850 ms per input, counted frames and zeroed each block before the
  session saw it. No microphone data reached recognition or disk.
- With a private XDG_RUNTIME_DIR and PIPEWIRE_RUNTIME_DIR=/run/user/1000
  the same process read 13114 frames from default and 13285 from
  pipewire:NODE=alsa_input.usb-MXL_MXL_AC-44-00.mono-fallback.
  The test harness timed out after reporting both counts when quitting
  without a window. With both directories pointing to the private run
  directory, both opens failed with snd_pcm_open, Host is down (112).
  A separate pw-dump Node failed there too. Removed the probe and stage.
- The window serializes jobs on one worker and drops the PCM before
  final decode. The picker only reads hints and pw-dump. No evidence
  of a second capture in that window. The Python probe also omits
  Rust's current-format check before start. The Rust path passed it.
- This proves one failure mode, not the owner's cause. The earlier
  nested trial.sh could overwrite the inherited PipeWire directory.
  Trial 3 always uses the desktop runtime directory. A freshly
  listed PipeWire node in that window would weigh against this theory.
  It also would not explain an independent plughw failure. Check the
  actual call and runtime fields on the next failure. No change to
  audio timing, socket selection or desktop settings.

## Verification

On bygg, inspected the Bash and Nano preview. In private Xvfb with
an empty capture configuration, checked missing default, a named
source from a stand-in pw-dump, missing pw-dump and missing models.
Verified log device, step and error, pasted Copy status into the test
shell without Enter and scrolled to the end at 360 by 240. Unit tests
cover card filtering, bad node JSON and a contextual ALSA setup error.

No owner desktop input or capture, live speech, recognition judgment,
long recording, busy-card test or simultaneous desktop workloads.
The probe did not render the owner's window or run its server and
input loop. No deployment or fleet sync.
