# Clipboard

The TUI captures the mouse (`mouse_capture = true` under `[ui]`, the default),
so the host terminal does not make its own text selections inside the shepr
window. shepr selects text itself and copies it to the clipboard of the machine
you are sitting at: directly when the TUI runs there, through the host terminal
when it runs over SSH (see below).

## Copying

- **Mouse selection.** Drag to select, or double-click to select a word. With
  `copy_on_select = true` (the default) the text is copied when the mouse button
  is released, and the highlight is cleared. With `copy_on_select = false`,
  `ctrl+c` copies and clears the retained selection.
- **Copy mode.** `prefix+[` selects and copies with the keyboard.
- **Master.** F7 copies the last completed reply on the current page as
  plain text. Ctrl+C interrupts the displayed Master turn.
- **Programs in panes.** A program that stores text with OSC 52 to the
  clipboard (`c`) or primary-selection (`p` or `s`) target has its text
  forwarded through the server to the TUI, which copies it the same way. A
  copy over 192 KiB is dropped whole without a notice, and only the server log
  records it, once per pane.

Pane selections read live text. Switching screens, even out and back,
resetting the terminal or rewrapping its rows clears the selection and
search highlights. A pending read fails if the screen has been replaced
or the requested row has left scrollback. A pane that keeps printing does not
stop a long copy, which takes the rows as they were when it began. It does
fail if its rows are cleared or pushed out of scrollback before it reads them,
or if the pane grows taller and pulls them back onto the screen. The encoded
reply must fit just under 16 MiB, including framing. An oversized copy fails as
a whole.

The TUI stores copies in the background, one at a time. Your own copies are
stored in the order you made them. Of the copies programs make, only the newest
one waits, and a copy of your own replaces it. If you quit while copies wait,
the TUI takes a few seconds at most to store the newest one you made and drops
the rest. If the background writer cannot start, your own copies still work
but can pause the TUI, and the TUI skips copies from programs.

`copy_on_select` lives under `[ui]` in `client.toml`.

## Both selections

Pane copies target both the clipboard and the primary selection. The clipboard is
what `ctrl+v` pastes, and what a remote desktop session such as RDP syncs to the
remote side. The primary selection is what middle-click pastes. One selection in
shepr is therefore ready for either kind of paste, with no separate copy step.

## How the text reaches the clipboard

The TUI decides once, at launch, from its own environment:

- **Local session.** When none of `SSH_CONNECTION`, `SSH_TTY` or
  `VSCODE_IPC_HOOK_CLI` is set, shepr runs a clipboard helper:
  - On Wayland (`WAYLAND_DISPLAY` set) it uses `wl-copy`, then `wl-copy --primary`.
  - On X11 (`DISPLAY` set) it uses `xclip` or `xsel`, once for the clipboard
    and once for the primary selection.

  `wl-copy` normally exits once it has set the selection, leaving a copy of
  itself in the background to serve pastes. shepr watches it for up to 100 ms.
  One that is still running then may be serving the selection itself. shepr
  counts that copy as done and does not repeat it. Setting the primary
  selection is best effort. Each client tracks up to eight such helpers. At
  that limit it ends all but the two newest, whose text later copies have
  replaced. If no clipboard helper is available or all fail, shepr falls
  back to OSC 52. For a copy you made yourself, a notice
  then says so and names the package to check.
- **SSH or VS Code remote.** When any of those variables is set, shepr writes
  OSC 52 to the host terminal, which sets the clipboard on the machine you are
  sitting at. It writes two sequences, one for the clipboard (`c`) and one for
  the primary selection (`p`).

With OSC 52, whether the copy lands is up to the host terminal. Some terminals
need OSC 52 enabled in their settings, and some honour only the clipboard target
and ignore the primary one. shepr cannot observe either.

## Pasting

- **Into a pane.** Paste with your terminal's own paste shortcut. The terminal
  sends the text to shepr, which passes it to the focused pane. Text over
  16 MiB is dropped whole, and the pane, the chat and each prompt have smaller
  limits of their own. shepr tells you when it refuses a paste.
- **An unfinished paste.** A bad connection can lose the end of a paste. If it
  has stalled for three seconds and the next input does not finish it, shepr
  drops the text and all input after it, because the rest could arrive late and
  run as commands. A notice says so. Press Ctrl+C to type again, or paste once
  more. That Ctrl+C is not passed on.
- **Middle-click.** When shepr captures the mouse, middle-clicking pane
  content focuses that pane. If the application requested mouse events it
  receives the click. Otherwise shepr pastes the primary selection into
  that pane when it can read it.
- **In the native window.** Use Ctrl+Shift+V or Shift+Insert to paste.
  Ctrl+V also pastes into prompt editors. The window uses the desktop
  clipboard and primary selection directly. If several pane copies arrive
  before the window reads them, only the latest reaches the desktop.
  Configured pane shortcuts take priority. In Master use Ctrl+V.
  Dictation Copy writes only the clipboard. Successful pane dictation
  pastes without changing either selection. The rules for automatically
  sending dictation in a pane or Master are in `shepr man drive`.
- **Master drafts.** The TUI and the native window keep tabs, so pasted code is
  sent with its indentation. They treat CRLF and CR as line breaks and discard
  other controls except LF.
- **Into shepr's own prompts.** In Master, copy-mode search and overlay prompts,
  `ctrl+v` reads through the same clipboard route selected when shepr starts.
  A local helper route reads with `wl-paste`, `xclip` or `xsel`. An SSH or VS
  Code remote route writes with OSC 52, which has no portable read operation in
  shepr; prompt paste therefore inserts nothing on that route. In particular,
  X forwarding does not make shepr read the remote display's clipboard.
