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

On plantasjen PipeWire had an analog source but no default input.
The default nonblocking ALSA capture opened but failed to set hardware
parameters. Selecting the analog input for the test process only via
`PIPEWIRE_NODE` allowed start, drop and close with the engine settings.
No system change. Select an input in desktop sound settings for normal use.

Xvfb with a private server and paced ALSA file input exercised Norwegian
pane paste, English master dictation from a pane, toggle, preview, cancel
and recovery after closing the target pane. X11 repeat cut held speech
short. The new release handler defers to the next frame to let a synthetic
press rescind release. Replay with matching binaries is still needed after
that change. Installer tests used local model bytes and a corrupt response.
No live download, Wayland or spoken microphone trial.
