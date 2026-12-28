# shepr

Linux terminal multiplexer for coding agents. The TUI, native window and
mobile web client share running panes and one Master chat on speilegg.
See `shepr man web` for the phone client and its private service declaration.

## First window

Select a machine to see its workspaces as tabs. Double-click to rename,
drag to reorder or use Commands to find actions. Click Master or press
Ctrl+Shift+M for the shared Claude Code chat on speilegg. Ask it to start
Claude or Codex in a project under `~/Programs`, review the receipt and
choose Open pane. Attach the TUI to take over the same session. Closing
the window leaves the server running. Dev restores shells without agents.

In the TUI, click Master at the top of the sidebar or press Ctrl+A then m.
Enter sends, Alt+Enter inserts a line break and Esc returns to the panes
with your draft intact. F2 approves and F3 denies a displayed proposal.
See `shepr man drive` for the other chat keys.

Master can send orders automatically. For review before each tool set
`master_approve_all = true` under `[session]` in server.toml before launch.
Read `shepr man drive` for approvals, follow-ups and remote checkout checks.
On speilegg, ask Master to move the sidebar for a live Lua edit. Ctrl+Shift+L restores
the default. See `shepr man layout`.

## Install

From a stable checkout on each host, run `brokkr install`. Open **shepr**
in the application menu or run `shepr-gui`. Run `shepr` for the TUI and
`shepr man` for the manual. Installing leaves running servers alone.
Keep any old server until it is safe to end its panes. If an install fails
partway, rerun it before using the new binaries.

Keep `shepr`, `shepr-server`, `shepr-layout`, `shepr-gui` and `shepr-web` together
(default `~/.cargo/bin`). The TUI and GUI launch the adjacent server. The server
uses the adjacent CLI for drive and the GUI uses the adjacent layout worker.
Use `shepr-gui layout check` to exercise the worker without opening a window.

The Python 3 post-install step writes the menu entry, hicolor SVG and
notices under `$XDG_DATA_HOME` (default `~/.local/share`). Include the
contents of `$XDG_DATA_HOME/licenses/shepr` when distributing the binaries.
The launcher uses the installed directory and adds it and `~/.local/bin`
to the desktop PATH. Put other agent directories on the desktop session PATH before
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
on the build host and transfer all five together with their notices.
Check the destination's system libraries and libc version too. The build
ID checks the protocol and profile, not CPU or system library compatibility.

## Hosts without a display

Build all five on the fleet for one consistent install and stamp check,
even over SSH. Neither installation nor the server or TUI needs a running
desktop, GPU, sound device or speech models. A dedicated minimal server
only needs the CLI and daemon at runtime. There is no separate headless
install profile.

Use the usual Rust linker and libc development files. Dependencies need
no C compilation, pkg-config or GUI development packages. Opening the GUI
needs a working graphics driver (tested with Vulkan) and runtime libraries
for the display and keyboard. On Debian use `libxkbcommon0` with
`libwayland-client0` for Wayland or `libxcb1` and `libxkbcommon-x11-0`
for X11. Dictation uses the local PulseAudio socket provided by
pipewire-pulse or PulseAudio. It links no native sound library.

Release builds use incremental compilation to speed up reinstalls after
source edits. Keep the build cache between installs and budget extra disk
space for it. On bygg at 87d4b507, enabling it cut a CLI edit rebuild from
15.8 to 5.1 seconds and grew the target directory from 1.4 to 2.5 GiB.

With incremental compilation enabled, the cold build took 87 seconds for
85 MiB of binaries. Building the GUI and worker after the CLI and server
accounted for 56 seconds and 51 MiB. These are single portable x86-64 runs
with cached sources, summing the four `brokkr build` times in install order.
Queueing and installation are extra.

Speech models are separate. On each host doing transcription, run
`python3 reference/voice/install.py` with Python 3.11 or later if you
want dictation. Choose Mic or Ctrl+Shift+I in the window. Hold
Ctrl+Shift+Space for the current pane or chat, Ctrl+Alt+Space for Master.
Release can send or approve immediately in Master. Pane paste waits for
Enter. Escape cancels.
