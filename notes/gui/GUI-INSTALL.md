# `GUI-INSTALL`

- Four packages in brokkr install order. Same source and profile throughout.
  Keep the clients, server and one-shot Lua worker adjacent. Existing sibling
  lookup and GPUI app ID already fit. Desktop entry, hicolor icon and font
  and voice notices are published after the binaries. No display check,
  session restart, model downloads or hook changes during install.
- README has install steps. Cowbell's embedded manifest and research copy
  list the checkout but omit shepr from build.install. Add it upstream in
  the owner's cowbell checkout and reinstall cowbell to enable fleet builds.
  It clears the environment, uses default home paths and verifies stamped
  executables. It cannot detect removal of a desktop entry alone.
- Tested in `.reports/gui/GUI-INSTALL` with an isolated `HOME`, XDG directories
  and release prefix including dollar, percent, double quotes and spaces.
  Repeated post-install without `DISPLAY`, checked GIO visibility and loaded
  the icon via GTK, gtk-launch on Xvfb with only system `PATH`, no `SHELL`,
  no pane variables, saw a shell and matching server, `WM_CLASS` shepr-gui,
  layout check and live default acceptance. Stopped the private server.
  No actual install, fleet change, cross-host execution or desktop session.
- On bygg at eac00593 before voice wiring, cold release builds in install
  order took 10.0, 19.5, 4.8 and 48.4 seconds (82.7 total, 83 MiB).
  The GUI and worker added 53.2 seconds and 49 MiB. A CLI edit took 15.4
  seconds across all four. Separate brokkr build times exclude lock waits,
  stamping and publishing. Portable x86-64, wild, 16 compiler threads.
- At 87d4b507 repeated the isolated menu launch with voice, verified
  GTK icon loading, server compatibility, live layout and four notices.
  A paced ALSA file input replayed npsc-short with local models. The
  Norwegian transcript appeared in the pane without submission. Inspected
  Bash and Nano too. No microphone trial. Keep the release CLI outside
  XDG_RUNTIME_DIR or its name collides with the shepr socket directory.
- Reported to shepr#10. Cold and CLI edit took 95.1 and 15.8 seconds
  with incremental off, 86.7 and 5.1 with it on. Target space grew from
  1478 to 2586 MiB. One run each, same portable flags as above. The
  owner chose incremental release builds for faster reinstalls. The root
  release profile now enables them and keeps overflow checks on.
