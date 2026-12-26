# shepr

Linux terminal multiplexer for coding agents. The TUI and the native window
(development preview) share a server and its running panes.

## Install

From a stable checkout on each host, run `brokkr install`. Open **shepr**
in the application menu or run `shepr-gui`. Run `shepr` for the TUI and
`shepr man` for the manual. Installing leaves running servers alone.
Keep any old server until it is safe to end its panes. If an install fails
partway, rerun it before using the new binaries.

Keep `shepr`, `shepr-server`, `shepr-layout` and `shepr-gui` together
(default `~/.cargo/bin`). Clients launch the adjacent server. The server
uses the adjacent CLI for drive and the GUI uses the adjacent layout worker.
Use `shepr-gui layout check` to exercise the worker without opening a window.

The Python 3 post-install step writes the menu entry, hicolor SVG and
notices under `$XDG_DATA_HOME` (default `~/.local/share`). The launcher
uses the installed directory and adds it and `~/.local/bin` to the desktop
PATH. Put other agent directories on the desktop session PATH before
starting the server. No interactive shell startup files are sourced by the
launcher. For a custom install prefix, export `CARGO_INSTALL_ROOT` so the
post-install step sees it too.

## Fleet

Cowbell needs `"shepr"` in the `install` array under `[build]` in its own
`cowbell.toml`. A checkout listing alone only syncs source. After changing
that manifest, commit and reinstall cowbell from its own checkout with
`brokkr install`. Preview with `cowbell -p shepr`. For an approved fleet
sync, run `cowbell --apply -p shepr`. This can push commits and update the
builder too. Each host builds locally with the default home paths. To
restore just a missing desktop entry, rerun the local install. Cowbell
checks binary stamps, not desktop files.

Keep native builds on their build host. In particular, bygg can emit
AVX-512 instructions that fault on plantasjen. For a build intended for
another x86-64 Linux host, use `RUSTFLAGS=-Ctarget-cpu=x86-64 brokkr install`
on the build host and transfer all four together with their notices.
Check the destination's system libraries and libc version too. The build
ID checks the protocol and profile, not CPU or system library compatibility.

## Hosts without a display

Build all four on the fleet for one consistent install and stamp check,
even over SSH. Neither installation nor the server or TUI needs a running
desktop, GPU, sound device or speech models. A dedicated minimal server
only needs the CLI and daemon at runtime. There is no separate headless
install profile.

Budget for a C toolchain, pkg-config and development libraries including
FreeType, Fontconfig, XCB, xkbcommon and xkbcommon-x11. Voice also needs
ALSA development files. On Debian the corresponding packages include
`libfreetype-dev libfontconfig-dev libxcb1-dev libxkbcommon-dev
libxkbcommon-x11-dev libasound2-dev`. Opening the GUI needs X11 or Wayland
and a working graphics driver (tested with Vulkan).

Release builds use incremental compilation to speed up reinstalls after
source edits. Keep the build cache between installs and budget extra disk
space for it. On bygg at 87d4b507, enabling it cut a CLI edit rebuild from
15.8 to 5.1 seconds and grew the target directory from 1.4 to 2.5 GiB.

With incremental compilation enabled, the cold build took 87 seconds for
85 MiB of binaries. Building the GUI and worker after the CLI and server
accounted for 56 seconds and 51 MiB. These are single portable x86-64 runs
with cached sources, summing the four `brokkr build` times in install order.
Queueing and installation are extra.

Speech models are separate. On the desktop only, run
`python3 reference/voice/install.py` with Python 3.11 or later if you
want dictation, then select an input in the desktop sound settings.
