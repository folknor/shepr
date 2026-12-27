# Window pictures and account details

Run `shepr-gui shot` on the window's host. The command uses the same
profile, state directory and live PID reports as `layout status`.
It lists the windows if ambiguous. Add `--window PID` to select one and
`--output FILE` for a fresh path relative to the caller. Without it the
picture goes in shots/ beside layout.lua. Ctrl+Shift+S saves there too,
unless configured, and shows the path briefly. No command-line toast.

## Implementation

The one-window process listens on an abstract Linux socket named from
the GUI state directory and PID. This works even with a long state path
and no session environment. The listener sleeps in async-io between
requests. Only the absolute path and result cross the socket. Files use
create_private_file. A failed write removes the incomplete output.
There is no capture cache, per-frame copy or dependency on compositor
callbacks. The CLI waits for the save with a timeout. If the reply is
lost, check the destination before taking another picture.

GPUI 0.3.0 gates its image method on test support and has no Linux
implementation for real windows. Keep the three crates together. Compare
vendor with the matching registry sources when updating. Each `NOTICE`
describes its changes. Keep the patch list in Cargo.toml current because
vendor is outside the build identity. The new copies omit examples,
standalone tests and benches. No GPUI test or benchmark feature is needed.

Window::readback draws pending invalidations and otherwise uses the
current scene. It does not present. Followed herdr-app's gpui-pre
render_current_to_image (Apache-2.0) in waking normal presentation after a
draw. X11 and Wayland forward to the real wgpu renderer. The temporary
attachment uses the configured pixel size, format, transparent clear,
same shaders and live atlas. The returned closure owns the texture,
device and queue handles. A worker does the copy, bounded wait, row
unpadding, channel swap and PNG write. Based on GPUI's own headless
readback. The other clients reviewed, Sheprd and tty7, supplied no code.

The account card moves by provider and verified identity. Where no
identity is known, two logins on one host can be indistinguishable.
Close that card when the account snapshot changes. Apply the same
matching to a click on a row from an older frame.

## Checks

- Built matching portable debug siblings from a private source copy
  under target while the other edits were in progress. On bygg, inspected
  Bash and Nano in `.reports/gui/WINDOW-SHOT/preview.png` and `fullscreen.png`.
  Compared against ImageMagick import of that private Xvfb window. Zero
  different pixels for Bash, Nano, the save notice and a 901 by 575 resize.
  Also tested two windows and selection, no window, existing file refusal,
  unmap, and 125 percent scale (960 by 600 logical, 1200 by 750 actual).
  The fractional and odd-width comparisons were exact too.
- On plantasjen the private headless Gnome shell used only the Nvidia
  Vulkan driver for the full run. The test window held /dev/nvidia0 and
  /dev/dri/renderD128. From another plain SSH session without display,
  bus or runtime variables, captured the minimized Commands view. No
  pixels differed from before minimization. Applying panes-only Lua while
  minimized removed the sidebar in the next PNG. Reset put it back.
  The window remained minimized through all three requests. The script
  then restored it and completed chat, resize, fullscreen, maximize and
  tile checks. Files stayed mode 0600 in .reports/gui/window-shot.ZrxWYGmI
  on that host. The private shell again logged the Clutter allocation
  warning on its window menu. The menu belongs to the compositor and is
  absent from the PNG. No desktop, real login, agent or staged trial used.
- Repeated captures initially grew resident memory by about 75 MiB on
  lavapipe before leveling off. Limiting malloc arenas in a test reduced
  the growth to 8 MiB. Moving the readback and encoder from the shared
  pool to a short-lived worker avoids filling each thread's arena. On a
  quiet disconnected Xvfb window RSS then stayed at 195864 KiB from
  shot 10 through 200, about 2.7 MiB above the first shot. No allocator
  settings changed in shepr. The minimized test preceded the worker change.
  Reran both standard previews with the worker. Inspected the local
  samples in the final/ subdirectory and checked the 13 remote PNGs
  for permissions and selected sizes in .reports/gui/wayland.YQ8o3vxo.
  Keep build directories separate for private source copies. Sharing
  one with a concurrent checkout reused stale shepr-config artifacts
  until a rebuild from current sources.
- The preview now uses shot for both backends. Run
  `python3 scripts/preview_gui.py --plantasjen --hardware` to allow native
  drivers. Remote pictures and session.log stay in the printed private
  directory on plantasjen. The normal preview still writes the two local
  pictures. Never add them to Git.
- No live installed window or physical display tested. No measurement of
  input latency during a shot, long-term hardware GPU memory or live
  dictation. Account reorder and disappearance covered by unit tests.
