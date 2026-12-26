# The shepr GUI

A native GPUI client for shepr, beside the TUI. This file is the shared brief
for agents working side by side in this tree.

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

- The TUI stays, and works functionally as it does now after every item. Its
  code and small details may change.
- Everything in the core of shepr may change as an item needs: server, protocol,
  crates, layering. Make the proper change rather than working around today's
  structure. Hosts are updated at different moments, so the small surface over
  which different builds recognise and stop each other stays readable.
- A tab is one of the machine's existing workspaces, not a new level above
  them. The selected machine's workspaces are the tab strip. (assumed)
- The master is an entry in the sidebar, not a machine in the machine model:
  the sidebar lists entries that are either the master or a machine. Its agent
  runs in this host's shepr server, so it outlives the window. (assumed)
- Agents the master launches are ordinary interactive agents in real panes
  of real workspaces on the target machine. They appear in the sidebar,
  survive detach and follow normal restore. The owner can watch, type and
  take over at any time in either client. Only the master itself may use a
  separate conversation channel.
- The master runs Claude Code first, behind a seam that lets another agent
  replace it. (assumed)
- Lua decides layout and presentation. Rust owns terminals, connections, input
  routing and the widgets Lua arranges. A broken layout never takes the window
  down: the last good one stays and the error is shown.
- Push-to-talk for the master works whatever entry is selected. (assumed)
- Keep chat drafts per conversation. An approval binds to the displayed action
  and revision. Only the exact submission receipt confirms delivery. Never
  retry an uncertain send. Claude follow-ups are Stop feedback. Codex queues
  on the original thread. Neither mechanism types into a pane.
- Bind dictation at press to the displayed pane and connection or master draft.
  Keep recognition local. Pane speech waits for Enter. Master speech sends
  on release or toggle off. Only answer a displayed approval at the same
  revision. Keep existing drafts for review.
- Keep login, restart and layout recovery available independently of Lua.
  A live status report confirms acceptance, not paint. Ctrl+Shift+L resets.
- Trust, host policy and the build and test rules in `AGENTS.md` apply.
- Linux only, like the rest of shepr.

## Reading material

Clones in `research/`, which git ignores. Read them, never edit them.

- `herdr-app`, `herdr-core`: the official herdr desktop app and its runtime.
- `sheprd`, `rex-rune`, `tty7`, `tern`, `ThinkTerm`: other native terminal
  clients in Rust. ThinkTerm is GPL-3.0: do not copy code from it.
- `t3code`: agent GUI with voice dictation. `fylgja`: the owner's, also with
  dictation.
- `rost`, `kvakk`, `bz`, `orchestrate`, `cowbell`, `dellingr`: the owner's.
- `straumr`: the owner's pure-Rust TLS, HTTP, WebSocket and SFTP stack. Prefer
  it to a third-party crate where new code needs one of those.

`straumr` and `rost` are on crates.io with releases lagging behind git. Use the
release where it has what is needed, else a git dependency pinned to a `rev`,
to be replaced by the release once that catches up. The owner expects `straumr`
0.0.2 on 2026-12-27 or 28.

If code is taken from a project, its licence must allow it and its notice
requirements must be met.

## Seeing the UI

- Run `scripts/preview_gui.py` on bygg from the working tree, before committing.
  It builds the debug binary through brokkr, starts a private Xvfb display with
  Mesa lavapipe (software Vulkan), and captures the shepr window with
  ImageMagick. Look at `.reports/gui/preview.png` and
  `.reports/gui/fullscreen.png` after a successful run.
  It needs Bash, Nano, Xvfb, xauth, xwininfo, import, identify and the lavapipe ICD.
  Inspect both images for the Bash sample and Nano. A nonuniform frame alone
  can be an error page. Build from a stable source copy under your own report
  directory if concurrent edits change the build ID between siblings.
  Never commit a screenshot. A UI change is done when it has been seen working.
- For Wayland, fractional scale, real GPU, IME or microphone checks, use
  `scripts/preview_gui.py --desktop`. It sends matching debug binaries over SSH
  to a disposable directory under `.reports/gui/` on plantasjen and opens it
  in the owner's desktop session for up to 20 seconds. It takes no screenshot.
  Capture only the GUI window where the desktop permits it, never the desktop.
- For checkout sync, commit with the gate green first. Read `cowbell --help`,
  preview with `cowbell -p shepr` and report the fleet impact. Only with
  explicit owner authorization run `cowbell --apply -p shepr`.
  Neither preview command needs checkout sync.
- The owner may be using that desktop and runs real agents in release shepr
  servers on both hosts. Use dev builds and their own dev server. Never stop,
  restart or replace a release server, never send input to a pane you did not
  create, and close every window and process you started.

## How each agent works

- Read this file and the handoffs in `notes/gui/`. Check claims against code.
- Work your assigned item. Decide and record routine choices. If a destructive
  step or missing access blocks progress, say exactly what is needed.
- Report what you tested, what remains and any findings outside your item
  in your handoff. Leave the shared plan to the orchestrator.
- Run `brokkr fmt` and get `brokkr check` green after the last edit before
  each commit on master. No branches or pushes of your own.

## Working side by side

- `.reports/gui-owners.md` says who owns which files. It is live: read it again
  before touching a file you have not touched yet and before committing. Do not
  edit what another agent owns. If your item needs it, finish everything else
  and list the exact edit in your report; the orchestrator wakes you to make it
  once the file is free.
- Do not edit this plan. Your handoff goes in a file of your own,
  `notes/gui/<ITEM>.md`, committed with your code: what exists now, decisions
  later work must respect, traps, and findings outside your item. Read the
  handoffs already there.
- Keep your own files compiling and free of lints at every step, not only at the
  end: a red gate in them holds up everyone. Prefer several small landings to
  one large one.
- Commit only your own paths, named to `git commit` itself, never `git add -A` or
  `git add .`. If a shared file holds hunks that are not yours, leave it out and
  list your edits to it in your report, unless your code does not build without
  them: then commit it and say what else it carried.
- A gate failure in a file you did not touch is another agent at work, not yours
  to fix. It holds up the commit, never your next piece of work. Try again a few
  times at the end, then stop uncommitted and list every path you would have
  committed and the gate result as it stood. That is finished work, not failed.
- brokkr runs queue behind a lock, so waiting is normal. Never kill a brokkr run
  or any process you did not start. Several previews may run at once: use a
  directory of your own, `.reports/gui/<ITEM>/`, and your own display.
- One agent at a time may open a window on the plantasjen desktop, and only for
  what Xvfb cannot show.

## Remaining work

Use the live assignments in `.reports/gui-owners.md` and the session ledger.
The follow-up queue is in `.reports/gui-queue.md`. Recheck each against the
latest commits before starting.

- Finish native controls, notices and shortcuts, master decisions, agent
  selection, queued follow-ups and live layout changes with status and undo.
- Finish the connection, dictation, usage, installation, performance and
  drive checks in the individual handoffs.
- `GUI-E2E` comes last. The agent does everything except speaking. Open the
  window on plantasjen and type orders to Master to start Claude and Codex
  on bygg. Verify each exact receipt, follow-ups, approvals, takeover in
  both clients, reconnect, restore and layout recovery. Check the desktop
  input paths, model setup and microphone picker. Fix failures and reconcile
  `docs/`, `reference/` and `AGENTS.md` with the finished behavior.
  Leave the owner a repeatable trial on plantasjen with a real microphone.
  Only the owner speaks and judges recognition and understanding. Do not
  invent or synthesize speech for this trial.
