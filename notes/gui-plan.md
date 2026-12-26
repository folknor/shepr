# The shepr GUI

A native GPUI client for shepr, beside the TUI. This file is the shared brief
for a sequence of agents, each working one item, one at a time in the tree.

## What the owner asked for

- A GPUI client in the vein of herdr-app and t3code, based on how shepr looks
  in the terminal now.
- Tabs, per machine and not per pane.
- Voice dictation. t3code's may be better than fylgja's; speech recognition uses
  røst and the model used there.
- A master session: an entry at the top of the sidebar where the owner talks to
  a model and says things like "fire up an agent in shepr on bygg, tell it foo".
- Most of the UI layout defined in Lua through dellingr, so the master agent can
  reshuffle it live.
- cowbell syncs projects across hosts.

## Decisions

Those marked (assumed) are the orchestrator's and the owner may overturn them.

- The TUI stays, and keeps working after every item. (assumed)
- A tab is one of the machine's existing workspaces, not a new level above
  them. The selected machine's workspaces are the tab strip. (assumed)
- The master is an entry in the sidebar, not a machine in the machine model:
  the sidebar lists entries that are either the master or a machine. Its agent
  runs in this host's shepr server, so it outlives the window. (assumed)
- The master runs Claude Code first, behind a seam that lets another agent
  replace it. (assumed)
- Lua decides layout and presentation. Rust owns terminals, connections, input
  routing and the widgets Lua arranges. A broken layout never takes the window
  down: the last good one stays and the error is shown.
- Push-to-talk for the master works whatever entry is selected. (assumed)
- This work overrides the parts of `AGENTS.md` that say shepr does not launch
  or drive agents and that there are no tabs. The item that changes such a fact
  updates `AGENTS.md` in the same commit. Everything else there still binds.
- Linux only, like the rest of shepr.

## Reading material

Clones in `research/`, which git ignores. Read them, never edit them.

- `herdr-app`, `herdr-core`: the official herdr desktop app and its runtime.
- `sheprd`, `rex-rune`, `tty7`, `tern`, `ThinkTerm`: other native terminal
  clients in Rust. ThinkTerm is GPL-3.0: do not copy code from it.
- `t3code`: agent GUI with voice dictation. `fylgja`: the owner's, also with
  dictation.
- `rost`, `kvakk`, `bz`, `orchestrate`, `cowbell`, `dellingr`: the owner's.

If code is taken from a project, its licence must allow it and its notice
requirements must be met.

## Seeing the UI

- Run `scripts/preview_gui.py` on bygg from the working tree, before committing.
  It builds the debug binary through brokkr, starts a private Xvfb display with
  Mesa lavapipe (software Vulkan), and captures the shepr window with
  ImageMagick. Look at `.reports/gui/preview.png` after a successful run.
  It needs Xvfb, xauth, xwininfo, import, identify and the lavapipe ICD.
  Never commit a screenshot. A UI change is done when it has been seen working.
- For Wayland, fractional scale, real GPU, IME or microphone checks, use
  `scripts/preview_gui.py --desktop`. It sends the debug executable over SSH
  to a disposable directory under `.reports/gui/` on plantasjen and opens it
  in the owner's desktop session for up to 20 seconds. It takes no screenshot.
  Capture only the GUI window where the desktop permits it, never the desktop.
- For checkout sync, commit with the gate green first. Read `cowbell --help`,
  preview with `cowbell -p shepr`, then use `cowbell --apply -p shepr`.
  Neither preview command needs checkout sync.
- The owner may be using that desktop and runs real agents in release shepr
  servers on both hosts. Use dev builds and their own dev server. Never stop,
  restart or replace a release server, never send input to a pane you did not
  create, and close every window and process you started.

## How each agent works

- Work the one item you were given. Read this whole file first, the handoff log
  included. Verify what earlier agents say against the code.
- Decide what needs deciding and record it. Do not stop to ask, unless going on
  would be destructive or needs access you lack, such as installing system
  packages: then say exactly what is needed.
- Do the whole item. If it is too large, land a coherent, working part and
  rewrite the item here to state exactly what remains.
- No stubs presented as done. What was not tested, or could not be, is said.
- Finish with `brokkr fmt`, then `brokkr check` green after the last edit, then
  one commit on master holding the code, this file and any changed lockfile.
  Fixes found by previewing the commit go in a further commit. Never a branch,
  never a push of your own; cowbell's sync is the one exception.
- Remove your item from the list below when it is done, and add an entry to the
  handoff log: what exists now, decisions later items must respect, traps.
- Findings outside your item go under Findings below, not into your diff.

## Items

In order. Later ones may be reordered or split as the work shows more.

2. `GUI-SEAM`. Decide what of `shepr-client` is presentation for a terminal
   and what is endpoint management the GUI shares, and split it so both clients
   use one implementation of connections, machines, commands and state.
3. `GUI-ATTACH`. The GUI attaches to the local server, starting it as the TUI
   does, and holds a live connection with the same failure handling.
4. `GUI-TERM`. Draw a live pane surface: cells, colours, attributes, cursor,
   wide characters, glyph fallback, box drawing, crisp at fractional scale.
5. `GUI-INPUT`. Keyboard, mouse, paste, IME, selection, copy and scrollback in
   a pane, matching what the TUI gives an agent.
6. `GUI-PANES`. A workspace's whole pane layout: splits, borders, focus,
   resize by drag, zoom, and the pane operations the TUI has.
7. `GUI-THEME`. Palette and type. The TUI derives colours from the host
   terminal, which a window does not have: settle the source and keep the
   character of the TUI's look, machine hues included.
8. `GUI-SIDEBAR`. Machines, workspaces and agents with their states and usage,
   as the TUI's sidebar shows them, for the local machine.
9. `GUI-REMOTE`. Remote machines over SSH: connect, reconnect, stopped
   servers, build mismatch, and authentication prompts, which a window must ask
   for differently from a terminal. The rules on refused logins and host keys in
   `AGENTS.md` hold.
10. `GUI-TABS`. The tab strip per machine: switch, create, close, rename,
    reorder, agent state on each tab, remembered selection per machine.
11. `LUA-HOST`. Embed dellingr: what a layout script can see and return, its
    limits on time and memory, what it cannot reach, and its errors.
12. `LUA-LAYOUT`. Move the window's layout into a shipped Lua layout: sidebar,
    tab strip, panes and status areas are widgets it arranges.
13. `LUA-LIVE`. User layout, reloaded live, last good one kept, errors shown,
    and a way back to the shipped one that works when the layout is broken.
14. `GUI-CONFIG`. Keys and settings in the existing config model, and the
    context menus, dialogs and notices the TUI has and the GUI still lacks.
15. `DRIVE-SERVER`. Server commands to start an agent in a project directory,
    send it a prompt and read what it last said, with the outcome reported
    truthfully: started, ready for input, prompt accepted.
16. `DRIVE-CLI`. The same as a command an agent can call, reaching any machine
    in `client.toml` over the existing SSH path. Settle who may drive what.
17. `MASTER-SESSION`. The master's agent: launch, instructions, resume after a
    server restart, and its tools, which are the driving commands and the state
    of every agent on every machine.
18. `MASTER-UI`. The pinned sidebar entry, its state, and its view with tabs
    for several conversations.
19. `MASTER-LAYOUT`. The master changes the Lua layout live on request, can
    see whether it loaded, and can undo it.
20. `PROJECT-SYNC`. Before an agent starts on another host, see through cowbell
    whether the project there is present and current. Report what is wrong;
    settle when syncing may happen without asking.
21. `VOICE-ENGINE`. Compare dictation in t3code and fylgja, then build capture
    and recognition on røst and its model: where the model runs and lives, how it
    loads, latency.
22. `VOICE-UI`. Push-to-talk into the focused pane or the master, with
    recording state, partial text if røst can give it, and cancel.
23. `GUI-PERF`. Measure and fix: many panes with busy output, idle cost, memory,
    input latency, slow remote links.
24. `GUI-E2E`. Use the whole thing on plantasjen as the owner would, from launch
    to speaking a request that starts an agent on bygg. Fix what fails, and bring
    `docs/`, `reference/` and `AGENTS.md` in line.

## Findings

- In the agent sandbox, plain SSH rejects the owner of the systemd SSH
  config fragment. Selecting the user config explicitly works. Cowbell's
  dry run also refuses because the Programs parent is not writable. No
  checkout sync was attempted beyond that dry run.

## Handoff log

### `GUI-SPIKE`

- `shepr-gui` opens a 960 by 600 preview and quits on last close. No
  connection, panes, theme decision or installation yet. It is a sibling
  binary of the TUI, included in the workspace gate. Its dependency rule
  allows only GPUI. `GUI-SEAM` should add the shared client layer beneath
  both presentations and leave GPUI in this binary.
- Zed's standalone `gpui` and `gpui_platform` from crates.io, Apache-2.0,
  both exactly 0.3.0 in the root manifest plus Cargo.lock. The published
  pair supports both Linux backends without a git checkout or vendor patches.
  Defaults are off. Window opening returns a task which must be driven.
- Saw the rendered text and cursor in the local screenshot. Capture waits
  for a mapped window titled `shepr` and a nonuniform frame. Update that
  lookup if the title changes. Xvfb has no window manager. No new system
  packages needed on bygg.
- Tested the desktop script and verified the Wayland connection and GPU
  device on plantasjen. Wayland traced the title, configure acknowledgements
  and buffer commits. No desktop screenshot. The first native build hit
  SIGILL there (AVX-512). Keep the desktop build at x86-64-v3.
- `GUI-ATTACH` must stage the matching debug shepr-server beside the binary
  for both previews. brokkr build returns individual snapshots in different
  directories. Isolate preview data and stop only a preview server you own.
