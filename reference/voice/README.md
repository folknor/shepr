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
16 kHz S16 ALSA. The picker combines ALSA hints and PipeWire sources
from `pw-dump Node`. It opens the chosen device only on record.

The window captures the displayed destination before starting. Recheck
the pane, boot and connection at delivery. Preserve Master drafts and
bind decisions to the displayed proposal revision. Escape cancels through
decoder join. A capture error, lost audio or failed piece invalidates
the result. A partial preview can survive in a draft but cannot send or
paste. Keep the final text available for explicit Copy. See
`shepr man drive` for shortcuts and send rules.
