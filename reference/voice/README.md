# Window dictation

The desktop needs Python 3.11 or newer for
`python3 reference/voice/install.py`. It verifies existing files before
asking for downloads, then checks size and SHA-256 before linking each
new file under `$XDG_CONFIG_HOME/rost/models` (default
`~/.config/rost/models`). Move a conflicting file aside yourself.
Keep the installer pins and `shepr_voice::Voice::load` together.

The window worker loads Silero VAD and NbAiLab Whisper locally and retries
on the next press after a load failure. It keeps a successful load until
exit. No models ship in the executable.

The private client in `shepr-voice/src/pulse` comes from rost's
`roest-dictation`, including the fake server and recorded source lists.
`NOTICE-roest.txt` covers both the MIT client and the protocol code
adapted from the pulseaudio crate. Ship both voice notices with the GUI.

Use the PulseAudio protocol over a local Unix socket. An explicit
`PULSE_SERVER` restricts discovery to its absolute Unix addresses
(`unix:/path` or `/path`, optionally tagged with the machine ID).
Otherwise try `$PULSE_RUNTIME_PATH/native`, `$XDG_RUNTIME_DIR/pulse/native`,
`/run/user/<uid>/pulse/native` and `/run/pulse/native`, in order.
For a private runtime set `PULSE_SERVER=unix:$runtime/pulse/native`
where `runtime` is the desktop runtime directory.
`PULSE_COOKIE` must name an absolute 256-byte cookie file if set.
Otherwise try `$XDG_CONFIG_HOME/pulse/cookie`, `~/.config/pulse/cookie`
and `~/.pulse-cookie`, then allow local peer authentication.

Only a press opens a recording. Match the saved name against live
sources, excluding monitors. Verify even the default route while corked.
Request 16 kHz mono float and feed the waveform and recogniser in 20 ms
blocks. Release interrupts setup and capture polls at most 20 ms at a
time. Three seconds without a full block, a gap, disconnect, move,
suspension or killed stream invalidates the press. Only the next press
reopens. The protocol cannot reveal a silent drop without a gap marker.
Log the error chain before adding advice. Keep
audio, transcript, decoder data and drafts out of diagnostics.

The window captures the displayed destination before starting. Recheck
the pane, boot and connection at delivery. Preserve Master drafts and
bind decisions to the displayed proposal revision. Escape cancels through
decoder join. A capture error, lost audio or failed piece invalidates
the result. A partial preview can survive in a draft but cannot send or
paste. Keep the final text available for explicit Copy. See
`shepr man drive` for shortcuts and send rules.
