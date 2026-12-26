# Window dictation

The desktop needs Python 3.11 or newer for
`python3 reference/voice/install.py`. It verifies existing files before
asking for downloads, then checks size and SHA-256 before linking each
new file under `$XDG_CONFIG_HOME/rost/models` (default
`~/.config/rost/models`). Move a conflicting file aside yourself.
Keep the installer pins and `shepr_voice::Voice::load` together.

The window worker loads Silero VAD and NbAiLab Whisper locally and retries
on the next press after a load failure. It keeps a successful load until
exit. No models ship in the executable. Capture uses nonblocking mono
16 kHz S16 ALSA. After System default the picker lists PipeWire sources
from `pw-dump Node`, then capture-capable `plughw:CARD=...` and
`sysdefault:CARD=...` hints for cards with format conversion. It opens
the chosen device only on record. Availability can change between
selection and capture. Log the error chain before adding advice. Keep
audio, transcript, decoder data and drafts out of diagnostics.

The window captures the displayed destination before starting. Recheck
the pane, boot and connection at delivery. Preserve Master drafts and
bind decisions to the displayed proposal revision. Escape cancels through
decoder join. A capture error, lost audio or failed piece invalidates
the result. A partial preview can survive in a draft but cannot send or
paste. Keep the final text available for explicit Copy. See
`shepr man drive` for shortcuts and send rules.
