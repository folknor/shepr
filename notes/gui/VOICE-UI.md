# `VOICE-UI`

Hold Ctrl+Shift+Space for the focused pane or open master draft. Hold
Ctrl+Alt+Space for the last selected master tab from either view. Toggle
with Ctrl+Shift+D or Ctrl+Alt+M respectively. Ctrl+Shift+G switches Norsk
(default) and English between recordings. Escape cancels even during final
decode. Focus loss ends capture. Login dialogs take precedence. The window
owns the shortcuts and panel independently of Lua.

From the checkout on the desktop host run `python3 reference/voice/install.py`
(Python 3.11 or newer). It shows exact pinned sources, sizes and hashes,
asks before network access, checks downloads before publication and never
replaces an existing file. It shares rost/models under the XDG config home
or ~/.config with rost. The worker verifies sizes and SHA-256 on load,
retries missing models on the next press and holds a loaded engine for
the window lifetime. Keep the installer and Voice::load pins together.
No model, cloud inference, wake word or automatic download in the GUI.

As in t3code, capture the destination at press. As in fylgja, separate
capture from presentation and replace tentative text. No copied code.
Use the painted WindowDestination and compare again with the latest
surface, including connection generation. Only a complete result can go
to Host Paste or Master::insert. Strip control characters and line breaks.
No Enter, approval or retry. The pane input queue gives no receipt.
Keep every undismissed result in window memory. Copy is explicit and
Escape reveals the previous one. Closing the window clears them all.

Ctrl+Shift+I or Mic lists named sources for this window. Selecting one
never starts capture or changes desktop settings. Reopen to refresh.
PipeWire names come from `pw-dump Node` and go to the ALSA plugin via
`pipewire:NODE=...`. ALSA hints also work without PipeWire. On plantasjen
the default failed at hardware setup. Its named analog source passed
open, setup, start, drop and close through this PCM syntax without
reading samples. No live desktop GUI or spoken microphone trial.

Matching Xvfb binaries with paced virtual ALSA input replayed both full
clips through key repeat. Verified partial text, Norwegian pane paste,
English master draft from a pane, toggle, cancel, recovery after closing
the target pane and named selection with no default. Installer tests
used local model bytes and a corrupt response. No live download.
