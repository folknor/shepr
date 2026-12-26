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
