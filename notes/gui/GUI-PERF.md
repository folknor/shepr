# `GUI-PERF`

Run `scripts/bench_gui.py` on bygg. Use `--bin DIR` with four staged matching
debug binaries to repeat without build time. Use `--seconds 180` for longer
output. Needs the preview tools, libXtst and xdotool. Like herdr-app, use
a private server and real panes. Like tern, hold the window and workload
fixed. Like tty7, keep the grid authoritative even when shaping across
cells. No copied code.

- A private Xvfb display at scale 1, lavapipe, default layout. XTest key
  down to changed pixels in the first row, 16 samples, raw PTY printing
  alternating glyphs. The slow machine is another client bridge into the
  same server. Its input takes 100 ms extra per read. With
  `--ssh plantasjen` it also goes through a persistent OpenSSH round trip
  to cat there. Only synthetic input crosses hosts. This exercises latency,
  not remote server load, loss or bandwidth limits on output.
- Eight panes write numbered lines without sleeps. Sample a strip across
  the window every 3 ms. Changed images count as frames, a lower bound.
  CPU is percent of one core, process RSS in MiB. Excludes the X server,
  SSH and fixture writers. Master covers panes while output continues.
  Compare both halves after scrollback fills. Default run about a minute.
- Every update still advances the client model. Only session.frame can
  produce an image, from a paired surface and snapshot. A pending paint
  defers repeated composition until its receipt. Navigation, connection
  status and clipboard changes can still publish. The worker checks endpoint
  revisions, connection targets and presentation independently of cell output.
- The grid batches simple frames in one GPUI layer. Keep ordered painting
  for overlaid marks, bar cursors, strikes and underlines. Joined emoji
  consume the original cells on one row. A different style, link or cursor
  splits the tile. The emulator, receipt geometry and copy text stay intact.

## Measurements

Fixed source at 26f7ccf7, x86-64-v3 debug, before and after the GUI and
surface changes in b3c69f85. Two Xvfb runs each on shared bygg. Ranges
cover both halves of both busy runs, or the two run medians for keys.
These numbers precede the separate receipt and terminal patch changes.

| Measure | Before | After |
|---|---:|---:|
| Visible updates per second | 48.8-52.9 | 53.5-55.4 |
| Busy GUI CPU percent | 97.6-107.6 | 84.1-85.7 |
| Busy server CPU percent | 782-803 | 802-804 |
| Master open over flood, GUI CPU percent | 58.9-63.9 | 5.7-6.3 |
| Idle GUI CPU percent | 0.57-1.00 | 0.43-0.71 |
| Idle server CPU percent | 0.85-0.86 | 0.71-0.86 |
| Local key to glyph, ms | 19.5-19.6 | 19.3-19.6 |
| Delayed SSH key to glyph, ms | 163.4-164.1 | 163.6-164.0 |

One short hardware run of the after build on plantasjen with the same
eight-pane layout and output, local only. The GUI held renderD128. No
Wayland commits in two idle seconds, GUI below CPU tick resolution.
In five busy seconds, 58.4 Wayland commits/s, GUI 53% and server 807%.
Commits do not measure scanout. No desktop input or screen capture.

The unpaced producers saturate roughly one core per pane in the server.
Profiling found most server time in the pinned emulator. No output was
discarded to cap CPU. The extra SSH delay applies only to the input path.

One 180-second flood per build with the delay but no external SSH.
Before, GUI RSS at 90 and 180 seconds was 185.3 and 185.7 MiB, server
120.2 and 120.5 MiB, 15458 MiB written. After, GUI 184.1 and 179.3 MiB,
server 119.2 and 116.8 MiB, 15853 MiB written. No all-day trial.

## Delayed receipts and patches

- Always commit hit geometry from the painted frame. Start only the
  notice revision it carried, even for a replacement with identical text.
  Accept only scroll the current overlay still resolves. A native drag
  repaint timer owns its deadline since several drags can share one.
- The terminal row shortcut still updates pane facts on a native window,
  without building recoloured terminal rows. Both paths advance the same
  decoder baseline. Tests cover an old receipt, help scroll and a native
  cursor patch with a committed view.

## Remaining shared edits

- `GUI-CONFIG` owns main.rs. The receipt gate stops repeated hidden paints,
  but it can show one old frame on return. Send a visibility transition
  from Desktop when Master or a login dialog covers the canvas. Park the
  last image in the worker, suppress composition while covered, then
  compose the latest pair on return, retaining the old image through a
  pairing gap. Forward focus only for an active window with visible panes.
  A proposed patch is in .reports/gui/GUI-PERF/visibility.patch.
- Remove unused WindowSession::drawn and ClientShellState::window_drawn
  in the two window.rs files once free. They bypass the paint receipt.
