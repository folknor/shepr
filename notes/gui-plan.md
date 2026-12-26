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

## Items

In order. Later ones may be reordered or split as the work shows more.

6. `GUI-PANES`. A workspace's whole pane layout: splits, borders, focus,
   resize by drag, zoom, and the pane operations the TUI has.
7. `GUI-THEME`. Palette and type. The TUI derives colours from the host
   terminal, which a window does not have: settle the source and keep the
   character of the TUI's look, machine hues included.
8. `GUI-SIDEBAR`. Machines, workspaces and agents with their states, as the
   TUI's sidebar shows them, for the local machine.
9. `GUI-REMOTE`. Remote machines over SSH: connect, reconnect, stopped
   servers, build mismatch, and authentication prompts, which a window must ask
   for differently from a terminal. The rules on refused logins and host keys in
   `AGENTS.md` hold. bz ticket shepr#2 bears on this.
- `USAGE`, after `GUI-REMOTE`. Usage limits for all of the owner's accounts in
   the UI at a glance, one entry per account whatever number of hosts use it,
   naming the hosts. The owner believes one codex account serves every host while
   bygg and plantasjen have different Claude accounts. Match on the account's
   real identity, never on host or on equal numbers, and never expose a token.
   The owner thinks t3code does usage better than shepr: start by comparing it
   with `shepr-usage`, both how the numbers are got and how they are shown, and
   take what is better. `straumr` replaces the system `curl` here. bz tickets
   shepr#6 and shepr#8 bear on this.
10. `GUI-TABS`. The tab strip per machine: switch, create, close, rename,
    reorder, agent state on each tab, remembered selection per machine.
12. `LUA-LAYOUT`. Move the window's layout into a shipped Lua layout: sidebar,
    tab strip, panes and status areas are widgets it arranges.
13. `LUA-LIVE`. User layout, reloaded live, last good one kept, errors shown,
    and a way back to the shipped one that works when the layout is broken.
14. `GUI-CONFIG`. Keys and settings in the existing config model, and the
    context menus, dialogs and notices the TUI has and the GUI still lacks.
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
22. `VOICE-UI`. Push-to-talk into the focused pane or the master, with
    recording state, partial text if røst can give it, and cancel.
23. `GUI-PERF`. Measure and fix: many panes with busy output, idle cost, memory,
    input latency, slow remote links.
24. `GUI-E2E`. Use the whole thing on plantasjen as the owner would, from launch
    to speaking a request that starts an agent on bygg. Fix what fails, and bring
    `docs/`, `reference/` and `AGENTS.md` in line.

## Findings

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

- bz shepr#2 is still open. The validated machine list drops this host but
  has no policy for a host that must never originate fleet SSH. The TUI runs
  preflight before the loop, and the CLI fleet commands take their own path.
  A host policy needs to filter before any of those paths build connectors.
  The local-only window path skips the fleet even with a shared config.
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
