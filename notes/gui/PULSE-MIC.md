# Window microphone handoff

The GUI now uses the local PulseAudio socket for listing and capture.
The private recording client, fake and two real source-list replies came
from rost's roest-dictation at 7f189ffee08f. Both MIT notices (folknor
and Colin Marc) ship in `reference/voice/NOTICE-roest.txt`.

In .reports/trial.sh replace the PipeWire runtime override for dictation
with `export PULSE_SERVER="unix:$runtime/pulse/native"`. Leave the
private XDG directories in place. The usual logind socket is also a
fallback when no PulseAudio override is set. The trial script is untouched.

Each press verifies the route before uncorking. A lost stream ends the
press and keeps any preview for review. Press again to reopen. A missing
saved name uses System default. No preferences are rewritten.

On bygg, `brokkr test -p shepr-voice pulse` measured 0.185 ms first and
0.048 ms warm median to 320 samples over a private socket. A temporary
probe of the old file input measured 1.11 ms and 0.006 ms respectively.
Both had recorded samples ready immediately. No real microphone or
pipewire-pulse was available. The owner still needs to check first words
on plantasjen, especially after the microphone has gone idle.

The private window showed the waveform and the same sentence in the
pane and Master. Missing, lost and stalled inputs left the pane empty.
Run `python3 scripts/window/test.py` with the local models for the pane
checks and spoken jump. See `scripts/window/README.md` for fault modes.
