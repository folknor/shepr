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
  Never commit a screenshot. A UI change is done when it has been seen working.
- For Wayland, fractional scale, real GPU, IME or microphone checks, use
  `scripts/preview_gui.py --desktop`. It sends matching debug binaries over SSH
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

## Working side by side

Many agents work in this tree at the same time, each on its own item. This
section replaces anything above that says you are alone in the tree, that your
commit takes whatever else is in it, or that you edit this file.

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

## Items

- `GUI-CONFIG`. Keys and settings in the existing config model, and the context
  menus, dialogs and notices the TUI has and the GUI still lacks.
- `MASTER-UI`. The pinned sidebar entry, its state, and its view with tabs for
  several conversations.
- `MASTER-LAYOUT`. The master changes the Lua layout live on request, can see
  whether it loaded, and can undo it.
- `VOICE-UI`. Push-to-talk into the focused pane or the master, with recording
  state, partial text and cancel.
- `GUI-PERF`. Measure and fix: many panes with busy output, idle cost, memory,
  input latency, slow remote links. Joined emoji that span cells also belong
  here, being in the same code.
- `DRIVE-CODEX`. Start and prompt Codex agents as `shepr drive` does Claude, with
  the same truthfulness about delivery.
- `USAGE-CHECK`. Why plantasjen gives no Claude reading, and saying in both
  clients why an account shows none.
- `GUI-INSTALL`. The window as an installed program: built and installed with the
  rest on every host, its layout worker and server found, a desktop entry and
  icon, and a clear answer on hosts with no display. A release build of it runs
  beside the installed shepr.
- `REMOTE-HARDEN`. What real life does to connections: changed host keys, wrong
  passwords, a laptop that sleeps, a network that changes, a server that is
  replaced, slow links, many machines of which most are off.
- `TUI-AUDIT`. The TUI against how it was at `a96ba851`: everything it did then it
  does now. Fix what does not.
- `SECURITY-AUDIT`. A cold read of what was added since `a96ba851` that acts on the
  owner's behalf: driving, the master, layouts, login dialogs, hooks, speech.
- `CODE-AUDIT`. A cold read of everything since `a96ba851` against `AGENTS.md`:
  layering, dead or doubled code, god objects, hot paths, tests that prove
  nothing, documents that are not true.
- `GUI-E2E`, last. Use the whole thing on plantasjen as the owner would, from
  launch to speaking a request that starts an agent on bygg. Fix what fails, and
  bring `docs/`, `reference/` and `AGENTS.md` in line.

## Findings

- In Xvfb with the US international keymap, a synthetic Ctrl+Shift+F12
  did not trigger the GUI shortcut. Recheck function key delivery for
  `GUI-CONFIG`. Ctrl+Shift+L worked for layout recovery.

- During the two-host usage check the private plantasjen server logged only
  one measured account, Codex. No Claude reading after two sample intervals.
  The GUI cannot tell why a provider has no published account. Recheck when
  the owner expects a working Claude login there.

- The CLI manual coverage test also counts top-level Markdown files in
  reference/ unless they are on its contributor-only list. Keep the master
  API contract in the schema module docs.

- Concurrent edits between preview builds can produce mismatched binaries.
  The script accepts the resulting error page as a painted window. Inspect
  both captures. A fixed source copy under .reports/gui works for previews.
  Leave clippy.toml out of the copy or the root seal check will reject it.
- docs/clipboard.md says middle click outside mouse reporting is ignored.
  The TUI now reads primary there and the GUI follows it.

- dellingr 0.8.0 and the research checkout have no per-State allocation
  ceiling. GC thresholds select when to collect. A cost budget leaves
  control flow free and prices joins per boundary regardless of byte count.
  Interrupt covers execution but does not put a deadline on compilation.

- The published roest 0.1.0 Debug implementations can expose speech data.
  The rost checkout lists redaction as unreleased. Keep audio, prompts,
  progress and results out of logs, including diagnostics for failed jobs.

- The Xvfb preview reported a socket directory ownership warning and xkbcomp
  warnings about FK23/FK24 and several unknown keysyms. It still captured
  the window successfully.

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

### `GUI-SEAM`

- Kept the shared session in `shepr-client`. The TUI and `WindowSession`
  drive the same `Prepared` attachment, `ClientLoop`, hub, supervisors,
  generation checks, command lanes, ledger, timers, snapshot cache, agent
  ordering and surface pairing. The host interface separates terminal modes,
  stdin, clipboard helpers, output retries and blitting from window updates.
  The shell still contains TUI features and the crate still builds its
  terminal dependencies. A window never takes the terminal, probes chrome
  preferences, composes ANSI or installs signal or panic handlers.
- Like sheprd, keep blocking work off the GPUI thread and pin actions to the
  observed server. Unlike herdr-app's separate terminal byte streams, shepr
  already has typed, server-rendered surfaces. Preserve their pairing.
  No code copied from the clones. No wire or build recognition changes.
- `GUI-ATTACH` adds the actual manifest dependency when the preview first
  uses it. The brokkr rule already permits it. Add the dependencies needed
  for validated config, geometry and the worker there too. Stage matching
  debug binaries as described above. Load config once. On a worker, use
  `offer_local_restart` with a decision callback only when the operator can
  be asked, then `ensure_local(config.paths(), &[])` and show any notice.
  `WindowSession::local(&config, grid)` only attaches. Pass the pane area's
  HostGeometry. No machine preflight on this path.
- Drive `next_update()` in a Tokio select with window actions and close.
  Keep driving it for health and retries. On updates read `view()`,
  `endpoints()` and `agents()` by borrow. Keep the last image through a
  pairing gap. Acknowledge a displayed notice with `drawn`. Pass the
  WindowTarget from the displayed endpoint with input and commands.
  `dispatch` accepting work says nothing about its eventual reply. Use
  `resize` for grid changes and consume the session with `detach` on close.
  Handle LoopExit and join the worker. GPUI still owns the preview only.
- For remote use, check connector admission before authentication, then use
  shepr-remote preflight and pass its connectors in config order to
  `WindowSession::fleet`. Pass the same machines to `ensure_local`. Only
  confirmed Restart actions may be dispatched. Keep process-wide SSH
  cleanup at final exit as the terminal launcher does.
- A private socket test exercised the window handshake with a configured
  remote excluded, surface before snapshot, a typed pane command and reply,
  clipboard and shutdown. Another rejects stale actions across a reconnect
  to the same boot. Exercised the TUI on a PTY with a private dev server,
  typed into two panes after a split, resized, detached and reattached,
  verified both outputs and stopped that server. Inspected the unchanged
  Xvfb preview. No live SSH, desktop or window-to-dev-server trial.

### `GUI-ATTACH`

- The GPUI window owns one local worker. It resolves the same profile and
  config as the TUI, offers a boot-specific restart with explicit buttons,
  ensures a sibling server and drives WindowSession until exit or close.
  A watch channel coalesces presentation. Window release closes and joins
  the worker, including during a prompt. Failures stay visible in the window.
  No fleet, input or clipboard yet. No change to the TUI.
- The preview stages matching debug GUI, CLI and server snapshots. Use a
  private HOME, XDG roots and bash, remove inherited pane markers, and stop
  with the staged CLI. Wayland needs an absolute display socket when
  replacing the runtime root. Did not run the new remote path.
- Saw the local Xvfb attachment to a fresh private server, showing bygg,
  one pane and a paired 106 by 30 surface. Separately resized to 90 by
  24, closed normally with WM_DELETE_WINDOW, attached again to the same
  server PID, stopped the server and saw the shutdown reason. Both windows
  exited cleanly. Did not exercise an actual build mismatch or restart.

### `GUI-TERM`

- The GPUI canvas paints the entire server-rendered frame, chrome included.
  The worker publishes a shared immutable copy on a new paired surface,
  retaining it through gaps. No change to the codec or TUI. Exposed the
  existing glyph repair width rule for both terminal and chrome cells.
- Use Grid's physical cell size and canvas origin for hit testing. Metrics
  round once in device pixels before computing the grid, also at fractional
  scale. The PTY gets exact cell pixels. `GUI-INPUT` should publish a
  WindowTarget alongside the matching surface, dispatch against that target
  and handle clipboard updates independently of redraw. When adding remote
  reconnects include generation in the cache key: revisions are per link.
- DejaVu Sans Mono at 15 logical pixels on 20 pixel lines and the palette
  are provisional for `GUI-THEME`. Default cursor is steady block. Explicit
  blinking shapes and blinking cells arm a timer only when needed. GPUI
  shapes each distinct cluster and style per frame with installed fallbacks.
  No bundled fonts. Unknown glyphs use the replacement character.
  herdr-app, sheprd and tty7 informed placement and shaping, rex-rune the
  distinction between layout reuse and atlas lifetime, tern the use of
  pixel strokes. No copied code. The box table encodes Unicode arm weights.
  Diagonals use font glyphs and rounded corners currently use square joins.
- `GUI-PERF` should measure the single frame copy on each new revision,
  full canvas paint, per-cluster clipping and blink redraw on busy panes.
  No throughput measurements yet.
- Saw real Bash PTY output and Nano on Xvfb with lavapipe at 125% using
  `GPUI_X11_SCALE_FACTOR=1.25 scripts/preview_gui.py`. Saved both in
  `.reports/gui/fractional.png` and `.reports/gui/fractional-nano.png`.
  The local preview writes a private .bashrc and sample.txt. Bash waits
  for the harness marker before execing Nano. The desktop path leaves the
  shell interactive. CJK, combining accents and monochrome emoji worked
  here. No Wayland, hardware GPU or colour emoji check.
- Also saw the TUI's typed command and output appear in the open GUI and
  survive TUI detach and reattach. Tested the build mismatch prompt with
  another private debug server, confirmed Restart, saw that server exit
  cleanly and the new shell appear. Added Dismiss for startup notices so
  the prompt underneath is reachable.

### `BUSY-STATE`

- Claude reports session identity through its hook. The screen decides
  state. A live capture showed an idle prompt with three shells in the
  footer. Neither upstream nor our subagent row rule counted shells.
  The shared background_footer_working rule now also accepts a positive
  shell count below a live prompt. Keep dialog guards and ignore old
  counts above the box. No process polling or changes to other agents.
- Replayed the captured footer in a Claude fixture on a private dev server.
  After the three-second startup grace, the TUI sidebar and detect explain
  showed Working with three shells, Working with one and Idle after the
  count disappeared. The GUI sidebar is still to come. No live model turn.

### `VOICE-ENGINE`

- `shepr-voice` is standalone. No GUI, server, config or network dependency.
  Published roest 0.1.0 exposes everything needed through live::Dictation
  with Source::Whole, default previews, Silero and its Whisper policy.
  Ship both notice files in `reference/voice/` with any binary that links it.
- On the desktop worker load Voice once, before the first press, and retain
  it. Pass the local rost models directory (normally under XDG_CONFIG_HOME
  or ~/.config, then rost/models). No runtime download. Use the small and
  vad rows of research/rost/models.tsv for exact URLs and SHA-256. Verified
  both in ignored .reports/voice, laid out as stt/nb-whisper-small-q5_0.bin
  (NbAiLab on Hugging Face, Apache-2.0, 175209680 bytes) and
  vad/silero_vad.onnx (snakers4 on GitHub, v6.2.1, MIT, 2327524 bytes).
- `VOICE-UI` should add the GUI dependency and layer permission. Create one
  Arc<Control> per press. Run blocking Voice::record on that worker with
  ALSA "default" and explicit `Language::NORWEGIAN` or `ENGLISH`. Call finish
  on release or cancel even during Finalizing. Cancel on teardown and join.
  Coalesce progress without blocking. Recording means the mic started.
  Display each Preview as a replacement draft (committed and tentative
  parts separated by a space when both present). Only Outcome::Text is a
  candidate for insertion. Show errors with their cause chain. Ignore taps
  under 250 ms. Audio loss, gaps and exceeding 120 s fail the whole press.
- t3code handles editor ownership, selection and cancellation across async
  updates particularly well. Bind the press, preview and final to the
  original pane and connection generation or master draft. Discard stale
  deliveries. No cloud cleanup or automatic submit. fylgja is stronger on
  local VAD, vocabulary, wake words and device recovery. Use rost's live
  cuts and cleaning, leave wake words out, reopen the device per press.
- On bygg, brokkr test -p shepr-voice --timeout 60 replay_speech with the
  above models and rost WAVs at real time in 20 ms blocks. Two dev runs
  (optimized speech crates) loaded in 175 and 80 ms. Peak test process
  VmHWM sampled on the second was 270368 KiB. NPSC npsc-short (4.373 s)
  matched all words, first draft 440/420 ms, final 54/54 ms after release.
  Flite short (3.7 s) lost Anna and paraphrased six tonight, first draft
  280/280 ms, final 52/53 ms. Silence and cancellation passed. A separate
  temporary ALSA file plugin fed the Norwegian clip via FIFO through
  Voice::record and reproduced the same text. No missing packages here.
  Check the default device, permissions, startup and last-word clipping,
  noise, unplug and cancel on a real microphone on plantasjen.

### `DRIVE-SERVER`

- Replaced the private stream implementation entirely. Like herdr-app,
  pass the initial task as an argument. Direct exec in a new workspace
  preserves the ordinary PTY, projection, detection, save and resume paths.
  The child tries absolute PATH entries after mandatory chdir, never a
  shell fallback. The first text and submission id are visible in argv.
  Like t3code, correlate turns. Neither herdr-core's quiet terminal nor
  a lifecycle report proves receipt. No copied code.
- Use `shepr_api::client::ApiClient::request` with `schema::Request` and
  nonsensitive ids. `Method::DriveStart(DriveStart { project, text })`
  takes an absolute project path on the target. `ResponseResult::Drive`
  gives the public pane id. Poll DriveRead(PaneTarget { pane_id }).
  Launching only means forked, Started means exec settled. Check for Failed
  and pane disappearance. State is the sidebar state when detected.
- An idle Claude with a live Stop hook offers one follow-up. Send
  DrivePrompt(DrivePrompt { pane_id, offer, text }). Never use terminal
  input. A stale or already consumed offer fails. Claude asyncRewake treats
  the text as background task feedback, not human input or permission.
  The owner sees Stop hook feedback and the reply. A hook expires within a
  day or on replacement. No offer until the first completed turn, including
  on manual or resumed agents. Requires /usr/bin/python3 and recent Claude.
- Both submissions start Unknown. Only Accepted with the same submission id
  confirms receipt. The Stop hook checks the current transcript prompt id,
  session and main turn, with the exact tagged text checked by the server.
  No hook, truncation, unfamiliar record, lost response or later submission
  can imply success. Do not retry ambiguous sends. last_reply is Claude's
  last Stop text, possibly from an earlier or owner turn. Observations are
  boot-local. Keep user text out of logs. `DRIVE-CLI` must settle authorization
  and SSH. The socket trusts the same user as the other integration reports.
- Release uses the existing session hook plus a Stop hook. Dev drive launches
  supply Stop through process-local settings only. No user config changes.
  Tested a private dev server and Claude CLI with isolated HOME, XDG roots,
  user-only settings and loopback mock model. Saw three confirmed turns in
  the same pane, sidebar agent count and screen, missing project failure
  and refusal of a replayed offer. Separately verified that the initial
  prompt waited through a dialog. A TUI draft remained unchanged across
  the third turn. Replayed the real session id via pane.report_agent_session
  to simulate release reporting. Detached, restarted the private server and
  saw the same pane with all three turns on TUI reattach. No live model,
  release install, GUI or SSH. Tested Claude Code 2.1.358. Limit prompts to
  4096 bytes. A waiting hook holds a Python process until use or expiry.

### `LUA-HOST`

- `shepr-layout` is a library and a one-shot executable. The bundled
  `shepr man layout` is the script contract in docs/layout.md. As in
  herdr-app, arrange a tree with nested rows, columns, gaps, fixed sizes
  and shares. Widget names are their unique identities. No mod callbacks,
  commands, files or system access. No code copied. Only the active content
  (`panes`) is mandatory and it and its ancestors must be flexible.
- `LUA-LAYOUT` should add the GUI dependency and layer permission and stage
  the matching shepr-layout binary beside the GUI in both previews.
  Call `shepr_layout::evaluate(absolute_worker_path, source, width, height)`
  off the UI thread with whole window logical pixels. Coalesce changes,
  discard stale replies, cache the owned Node and render without Lua.
  Allocate the panes rectangle before computing the grid and pointer origin.
  Keep panes usable when fixed sizes overfill a tiny window. Keep error
  display, reset, prompts and critical notices outside the script's control.
  `LUA-LIVE` should bound file reads at limits::SOURCE_BYTES plus one, keep
  the last good tree on every error and make the active revision observable.
- Pinned crates.io dellingr 0.8.0. Fresh raw VM with only width and height.
  A whole-program global check even catches typos in dead branches.
  Supervised child with cleared environment, 500 ms deadline, 128 MiB
  address space, one CPU second if orphaned, 10000 cost units. An abnormal
  exit may be memory exhaustion, the status alone cannot prove it.
  No GUI wiring, user file lookup or live reload. Tests execute the manual
  at wide, narrow and short sizes, reject invalid trees, globals and Lua
  errors and recover from charged and free infinite loops.

### `GUI-INPUT`

- GPUI sends keys, focus, physical mouse pixels, paste and committed text
  to the shared shell. Its pane-only layout composes wire cells including
  selections, copy search, mode bar and overlays. No ANSI or terminal setup.
  A receipt travels back once from canvas paint. Input names the displayed
  generation and pane. Keep the canvas origin in mind when adding chrome.
  Clipboard updates survive watch coalescing independently of repaint.
- Ctrl+Shift+V and Shift+Insert paste. Ctrl+V pastes in modal text fields.
  Ctrl+C keeps the TUI rule for retained selections. Clipboard and primary
  use GPUI. As in herdr-app, sheprd and tty7 composition stays by the cursor
  until commit. Tern's scrollbar handling informed gesture review. No code
  copied. The desktop draws the shared transient overlays pending `GUI-CONFIG`.
- Saw synthetic X11 input type a shell command, drag over its output,
  paste that selection by shortcut and middle button, scroll history, move
  and select in copy mode, and compose dead acute plus e. Captures in
  .reports/gui include input.png, copy.png, preedit.png and compose.png.
  Also inspected Bash and Nano from scripts/preview_gui.py. Used a fixed
  copy of the working sources under .reports/gui/stable for matching builds.
  No full input method, Wayland or hardware test. The socket test checks
  distinct text commit and paste delivery. A PTY smoke test typed into the
  TUI and verified the output after detach and reattach.

### `GUI-PANES`

- Shared shell operations already work. The GPUI pointer now follows the
  committed split hit test and keeps the grabbed direction during drag.
  The window honours capture changes from the server separately from
  the user's mouse preference, as a pane can request mouse reporting.
- Saw both split directions, row and column drags, keyboard resize, focus
  by click and keys, both cycles, zoom and restore, pane menu, rename,
  swap and close in a private Xvfb session. XFixes reported distinct
  cursor images over content and both dividers. Also inspected Bash and
  Nano. Used the fixed copy under .reports/gui/stable during CLI edits.
  No live Wayland or custom key binding check.
- The private TUI smoke test saw the typed output again on reattach.
  For a three-pane visual fixture, run PYTHONPATH=. python3
  .reports/gui/agents.py x in .reports/gui/stable after previewing there.
  It uses Bash with sample agent output. Set GPUI_X11_SCALE_FACTOR=1.25
  for the fractional run. The copy needs a short SHEPR_TEST_SCRATCH_DIR
  under the project root for socket tests.

### `DRIVE-CLI`

- `shepr drive --help` and `shepr man drive` describe the JSON commands.
  List all machines or one exact label, including local. Each workspace
  includes its identity directory, panes and detected sidebar states.
  A partial list exits 1 and keeps all rows. Only the caller loads the
  machine config. SSH uses BatchMode and matching build discovery, then
  one target-local command on stdin. No forwarding, retry or server start.
- Start takes a single project name under the target's `$HOME/Programs`.
  Normal symlinks work. No sync yet. Access follows the socket user,
  including via SSH. There is no privilege attached to being the master.
  Any idle Claude with a live offer can take a follow-up, even a manual one.
- `MASTER-SESSION` should restrict itself to owner-authorized targets.
  Treat labels and replies as data. Save machine, pane_id and submission
  from each start or prompt. Wait with all three. Only outcome accepted
  for that submission proves receipt. A timeout, lost response or later
  submission gives no confirmation. Never repeat an ambiguous send.
  Read shows the latest observation. The last_reply can predate the send.
  An offer may appear after acceptance. Read again before prompting and
  supply that exact offer. Leave blocked dialogs to the owner.
- Tested matching x86-64-v3 dev builds from an isolated source copy on
  bygg locally and plantasjen over real SSH. Private HOME, XDG roots,
  servers and projects, real Claude Code with a loopback model. Saw
  two accepted turns per host, a quoted multiline prompt, stale offer
  refusal, superseded wait, both agents in the list, missing project
  launch failure and a stopped remote staying stopped. Closed both.
  A test SSH wrapper selected the user SSH config and private remote
  environment and disabled multiplexing. No release, live model or
  unmodified SSH setup tested. BatchMode SSH back to bygg was refused.

### `USAGE-CORE`

- Each attached server polls its own Claude and Codex logins through
  straumr-http 0.0.1. Same cadence, spacing, backoff and no refresh or
  agent writes. Polling stays independent on different hosts. t3code
  has provider events from the Claude SDK and Codex app server, plus
  duration labels, scoped budgets, remaining bars and reset countdowns.
  Keep the direct read-only endpoints here. Took the display conventions
  and added legacy model windows. No copied code. See shepr#8 for why the
  agy CLI probe does not fit.
- The server sends typed readings in shell snapshots. Only a digest of
  Claude account and organization UUIDs or Codex bound principal and
  selected account crosses the wire for identity. No provider strings,
  email labels, credential generations or paths. Unresolved identities
  never match. Expired windows lose their percentage. Old logins lose
  their host when their last source goes away.
- Call WindowSession::usage() on the worker on updates. Pass the owned
  Vec<shepr_protocol::usage::Account> through the watch channel. Each
  has a display label (digest prefix extended on collision, ? plus a
  position for unknown), hosts with individual health, and the newest
  whole reading across online endpoints. Assumes comparable host clocks.
  Compare health before using numbers. Scope::Other covers unrecognized
  model and additional budgets. Window.seconds is duration, reset_at and
  observed_at are Unix seconds. A missing percentage stays unknown.
  The TUI uses two lines per account below agents when expanded, with
  single-window countdowns, clipping and an overflow count in small areas.
- One worker trial on bygg resolved both accounts and measured weekly
  limits with reset times, plus a separate Claude model window. Neither
  reported a five-hour window. Checked merge, withdrawal and the TUI
  frame with synthetic machines. Inspected Bash and Nano Xvfb captures.
  No real cross-host comparison, live reset, throttling or desktop trial.

### `GUI-THEME`

- Fixed desktop host colours, slate background, 15 px JetBrains Mono on
  21 px lines. Window theme events update the same palette and per-machine
  accents as the TUI and reach the server. Use those colours for the sidebar
  and tabs. WindowFrame.accent is the presented machine's focus colour.
  Border roles survive native composition for heavier focus strokes and
  subdued inactive edges. Titles stay legible. Rounded Unicode box corners
  are clipped GPUI outlines on the device grid.
- Ship both font notices under crates/shepr-gui/src/fonts with the GUI.
  Four static JetBrains Mono faces (OFL, via the WezTerm fonts in the
  ThinkTerm checkout) and Twemoji from tern. The latter is renamed with
  a lowercase m mapping for GPUI's font admission check. No art changed.
  Herdr-app informed type choice, tty7 and sheprd the border contrast,
  tern focus and emoji, t3code the muted palette. No code copied.
- Saw three private Bash panes with agent-like output, menus and moved
  focus at 100% and 125% in Xvfb. Default blue and configured green.
  See .reports/gui/agents1.png and .reports/gui/agents1.25.png. Replayed
  Bash and Nano. A probe inside the PTY got matching foreground, background
  and blue from terminal queries. Emoji are coloured. A joined person and
  laptop split by the terminal across cells still draw separately. Preserve
  server cell advances. No Wayland, hardware GPU or live model test.

### `HOST-POLICY`

- Optional top-level fleet_clients in client.toml allows fleet access from
  listed local labels only (ASCII case ignored, omit for all, [] for none).
  A shared file can name desk as the only client and still list every host.
  Unlisted hosts keep their own hue and have no remote endpoints. All
  entries still validate. No changes to inbound access or login handling.
- Tested both origins, hue and validation. Traced preflight, both client
  paths and status, stop and drive to ValidatedClientConfig::machines().
  Keep using that slice for `GUI-REMOTE`. No live isolated host trial.

### `PROJECT-SYNC`

- `MASTER-SESSION` should run `shepr drive project MACHINE PROJECT` before
  remote start, once per target and project in a request. See shepr man
  drive. Report problems to the owner. Never infer permission to apply.
  Only after an explicit request to sync this project across the fleet,
  could the master run `cowbell --apply -p PROJECT` separately on the caller.
  Neither drive nor the current master exposes apply. Any future apply
  tool needs separate owner approval. Explain that pushes, other checkouts and builds across the manifest are
  in scope. Check again afterwards. No sync flag or fetch on start itself.
- Matching remote CLI checks directory presence and returns short hostname
  through drive SSH. Caller alone runs cowbell dry (fetch, builder, other
  checkouts too), 60 seconds beyond SSH, 120 KiB stdout. No background polling
  or persistent cache. Keep it off the UI thread. Treat JSON as data.
  Check present, outcome and cowbell, including selection and needs_you.
  Quiet means no target work reported. Cowbell schema 2 omits clean cells
  and has no roster, so verify host and account belong to the manifest.
  Missing, changes, attention, unknown and failed exit 1.
- Replayed the actual dry refusal and source-based schema fixtures with
  a debug CLI, local SSH stand-in, sibling version stand-in and recorded
  cowbell stdout. Saw quiet, changes, missing and unknown. With an empty
  fleet_clients list, status --all, stop --all, drive list and drive project
  invoked neither SSH nor cowbell in an isolated dev runtime.
  No live remote test or apply. Outside the sandbox on bygg run
  `cowbell --json -p shepr` to inspect a real preview. In here the parent
  directory is unwritable and the system SSH config ownership check fails.

### `MASTER-SESSION`

- Local server, lazy worker, independent conversations. See the module
  docs in shepr_api::schema::master. Like t3code, correlate actions and turns,
  here by conversation id and event revision. Like fylgja, use Claude Code
  stream JSON with partial messages. Like orchestrate, keep parallel edits
  disjoint and report outcomes. No copied code.
- `MASTER-UI` should use ApiClient::local on a worker with a matching server.
  Method::Master(Command::List) gives MasterList. Read from after zero,
  then the number of events held, to get MasterPage. Serialize per thread,
  catch up to revision and replace draft even at an unchanged revision.
  Poll while Working and refresh the list for changes by other clients.
  Say at revision zero with a new random id to begin. Use the displayed
  revision for further Say and Decide. On a lost response read again.
- Display actions, results and faults independently of prose. Report.started
  links machine, pane_id and submission. It can precede exec. Only accepted
  for that submission proves receipt. A live offer can arrive later.
  Blocked means show Approval's exact target and full text, with separate
  approve and deny controls. No speech approval. See the revised send policy below. No shell, pane dialog
  answers or sync apply. List, project preview, read and wait can run
  automatically. Target authorization for observations relies on instructions.
  Remote starts require a quiet preview. Handle nonquiet results manually.
- Private master directory under profile data, plaintext append log, no
  expiry. The server owns history and sends recent whole events (256 KiB)
  to a fresh tool-free process per model call. Exact replay required.
  The master uses the sibling shepr for drive. Keep it staged. No window
  attachment needed. Pending proposals survive restart. Interrupted calls
  become faults on reopen and never replay. Review before reissuing.
- Tested two conversations against an isolated debug server on bygg with
  real Claude Code 2.1.358 and a loopback stand-in. Saw streamed answers,
  independent reads, stale decision refusal, a real interactive pane and
  accepted start and follow-up with distinct submissions. Stopped mid-turn,
  reopened history, confirmed interruption and continued the other chat.
  No live account, remote end-to-end, release, voice or window trial.

### `GUI-SIDEBAR`, `USAGE` and `GUI-TABS`

- Desktop::sidebar, usage::usage, Desktop::tabs and Desktop::panes are
  separate widgets. For `LUA-LAYOUT` replace the sizing and arrangement
  in main.rs together. Keep the initial grid and resize based on the pane
  allocation only. Mouse input subtracts the canvas origin saved at paint.
  Insert the master before the sidebar, outside its scroll area.
- The worker projects the ordered agents and endpoint snapshots, including
  the navigate preview. Use each endpoint's own focused workspace and
  workspace order. Drag onto a tab to take its position. Double-click to
  rename, plus to create, active tab cross to confirm close. The shared
  prompts keep their input behaviour. Choices carry the displayed target.
  Native row typography and spacing are fixed pending `GUI-CONFIG`.
- The usage widget stays below the scrolling list. It shows every account
  returned by WindowSession::usage, each scope with its own time to reset.
  It scrolls independently above 70 percent of window height. As in t3code
  use remaining bars, as in sheprd group by host in navigation, as in
  herdr-app put close on the active tab. No code copied.
- Inspected private Xvfb Bash and Nano, several workspaces, simulated
  agent processes in all three states, create, switch, rename, drag, close
  confirmation and long names. At 125 percent also tried synthetic shared,
  stale and scoped accounts in an ignored copy. See .reports/gui/workspaces125.png
  and narrow125.png. The TUI kept typed output across detach and reattach.
  No live model, fleet, Wayland or hardware trial.

### `MASTER-SESSION` policy and latency

- `MASTER-UI` must show Running independently of Approval, including exact
  text, machine, project or Prompt.directory and pane. Running precedes
  execution. On opening the sidebar call List to warm the first CLI.
  Under [session] master_approve_all also asks about observations, including
  checks before a send. Receipt wait is part of the send. A pending check
  survives restart but its unsent continuation is memory only.
- One automatic send per owner message. Model must classify it as routine
  before seeing fresh tool results. The worker freezes that action across
  checks and requires literal task text, a common command verb, no flagged
  risk words and exact names for starts. List and remote project preview
  remain mandatory. For follow-ups match a fresh offer's launch origin to
  a start in recent history of the same conversation. Missing evidence
  asks. Missing offer stops. See docs/drive.md for limits on inferred
  intent, references, mishearing and destructive or external effects.
  `MASTER-LAYOUT` should add its own action and execution and admission
  branches. Never inherit drive permissions for a new tool.
- On bygg, 12 sequential new conversations per build, after List, timed
  from sending Say until the first loopback model request headers. Median
  55.1 ms cold per call, 9.4 ms with one prepared Claude Code child
  (8.6 to 11.1 ms warm). Still one fresh process per call. First use
  without warmup and concurrent requests may pay full startup.
- Real CLI with isolated home and loopback model on a private dev server
  confirmed automatic start and prompt in the same pane with distinct
  accepted receipts. A guessed machine and delete task both asked.
  Strict mode asked for list and then start. No live model judgment,
  remote or desktop test. Manual and reused panes covered by unit tests.

### `GUI-REMOTE`

- The GUI takes the validated machine slice, including fleet_clients, into
  ensure_local and WindowSession::fleet. Each supervisor's first BatchMode
  attach doubles as the login check, so local work need not wait for SSH.
  Connect and confirmed Restart use the shared install and boot checks.
  The TUI keeps its terminal preflight and strict host key policy.
- The window parks on refused credentials and on a host key failure.
  Click Log in or Verify host key to run one foreground OpenSSH attempt.
  The executable is also its own forced askpass helper. A per-login socket
  inside the private SSH config directory carries the question and reply.
  Keep authentication and restart outside any Lua layout. Only an explicit
  click answers yes to the full OpenSSH key question. Changed keys still
  require external repair. Passwords and passphrases accept typing,
  Backspace and Ctrl+V. Enter submits only a secret. Escape cancels.
  A successful login reuses the control master for a fresh attach.
  As in sheprd use a private multiplexed transport, as in herdr-app keep
  remote shell policy separate from window presentation. No code copied.
- JetBrains Mono now covers the chrome, hints and drag preview too.
  Keep the existing font notices. During a drop the last surface stays
  visible under a disconnected status and stale input fails closed.
- Xvfb on bygg, private x86-64-v3 dev builds and servers on both hosts.
  A disposable ssh wrapper replaced the managed -F argument with the
  user's config to avoid the sandbox's system include failure and ran
  remote commands with private HOME, XDG roots and staged binaries.
  Control sockets stayed private. No owner config edits or release access.
  Verified tab return on both hosts, real transport loss and automatic
  reattach, stopped-server wait, Connect, and declining then confirming
  Restart against an older dev server. Tested the real fingerprint dialog
  with disposable known_hosts and dummy password and passphrase prompts
  with a stand-in. No live password or changed-key test.
- Revisited shepr#6. The live window merged Codex on bygg and plantasjen,
  dropped the remote host on disconnect and added it back on reattach.
  Only bygg supplied a Claude reading. The private plantasjen server logged
  one measured account. No credentials examined or refreshed. See
  .reports/gui/rmt/fleet.png. Left the ticket open.
- One 3.8 second desktop preview on plantasjen, using the preview script
  with an isolated source copy instrumented to select bygg once and log
  paint destinations. No desktop input or capture. Saw local then remote
  paints, Wayland configure acknowledgements and buffer commits following
  remote paints. The window held /dev/dri/renderD128 (nvidia). The private
  bygg server logged the matching 77 by 26 client, two surface renders and
  disconnect. No errors seen. See .reports/gui/rmt/wayland.log.

### `LUA-LAYOUT`

- The GUI embeds default.lua and both previews stage the matching layout
  worker. The first evaluation precedes GPUI startup. Resize evaluations
  run off-thread. Plan computes absolute widget bounds, including the
  pane allocation for the initial grid, resize and canvas. Rounding residue
  stays with panes regardless of sibling order. An unusable grid falls
  back to panes alone. Empty groups and absent widgets collapse.
- As in herdr-app, separate the widget vocabulary and presentation from
  the layout. No copied code or mod callbacks. See docs/layout.md for the
  combined and separate lists, styles, usage strip and three example files.
  Keep identity by widget, with scroll handles on Desktop. Add a widget
  in shepr-layout's Widget and decode, Plan visibility and Desktop render.
  `MASTER-UI` should enable the reserved master slot there. The default
  already includes it. Keep authentication and restart outside the tree.
- Saw Bash and Nano on the private Xvfb preview. Evaluator tests cover
  all shipped scripts at four sizes. Visual trials of the examples follow
  with live switching in `LUA-LIVE`. No desktop or real account trial.

### `LUA-LIVE`

- Use shepr-gui layout path on the desktop host. AppPaths::gui_directory
  is under the profile's local client state, separate from the server and
  shared TOML. No config transfer. The GUI and worker stay siblings.
  See shepr man layout for commands, examples and bounds. Like herdr-app,
  keep the shipped layout separate from the editable copy and report live
  status even when a failed edit looks like a success. No code copied.
- The watcher compares bounded contents every 160 ms, waits another 60 ms
  on changes, checks again after evaluation and drops stale viewport results.
  Only the accepted layout changes. The same Desktop, focus, scroll handles,
  surface and grid survive. A bad edit on startup shows the embedded default.
  Ctrl+Shift+L or layout reset moves the override to previous.lua. If the
  move fails the key can still restore this window. Keep that key available
  in future master and voice views. Login dialogs take precedence.
- For `MASTER-LAYOUT`, run the sibling shepr-gui layout check FILE, apply
  FILE, status and undo locally. Read stdout and exit code. Use the same
  profile, serialize proposals and verify the active revision before undo.
  The command checks opening and live window sizes and waits for per-process
  reports protected by the window's file lock. They confirm acceptance,
  not paint. No live window means saved only. Recheck after timeout. Only
  one backup shared by apply, undo and reset. Raw saves bypass backup and
  command locking. No authorization granted by the layout feature itself.
- Dellingr supplies syntax and execution locations. Returned tables have
  no source map. Semantic errors show candidate lines and a precise tree
  path. Generated values, repeated names and timeout locations are estimates.
  Resource and file errors can lack lines.
- Inspected Xvfb Bash and Nano, three simulated agents, three examples,
  narrow mode, syntax and size errors, timeout, cold fallback, key reset
  from panes alone, CLI apply, undo, reset and oversized file. Two windows
  rejected a narrow-only error before replacement and accepted the next
  edit. Checked a shell command typed across a rail and tab move with a
  `SIGWINCH` trap, no resize. Twelve workspaces retained list and tab offsets
  after moving, hiding and restoring them. See .reports/gui/lua-right.png,
  lua-compact.png, lua-error.png, lua-scroll-left.png and lua-scroll-right.png.
  lua-usage.png uses two synthetic readings in an ignored source copy.
  No frame-by-frame flicker measurement, real usage, Wayland or GPU trial.
