# Driving a development window

Run from the shepr checkout on bygg. Use Python 3.11+, Bubblewrap with
user namespaces, Bash, Nano, Xvfb, xauth, xkbcomp, xdotool, libxkbcommon and Mesa
lavapipe. A desktop, model login and running shepr server are unnecessary.

```sh
w=$(scripts/window.py start --scenario approval --idle 900)
scripts/window.py list
scripts/window.py tree "$w"
scripts/window.py do "$w" until:Approve move:Approve still shot:before
scripts/window.py do "$w" click:Deny still
scripts/window.py shot "$w"
scripts/window.py logs "$w"
scripts/window.py stop "$w"

scripts/window.py run --scenario many size:1200,800 still shot:wide
scripts/window.py run --scenario long wheel:up,4
scripts/window.py run 'type:echo blåbær' key:Return 'text:blåbær'
python3 scripts/window/test.py
```

A scenario with `steady` waits for a new clock minute so that its pictures
repeat. `--loose` skips that wait for a quick look.

Start prints the instance name when ready. On hosts that destroy the
entire process namespace after each shell command, use
`scripts/window.py start --hold` in a live exec session and copy the
printed name into subsequent calls. Idle expiry defaults to 600 seconds.
Run adds a settled final picture and stops. A startup error reports the window text and aborts. A failed step ends that batch,
prints the cause and tries to save a failure picture. A persistent window
stays open for diagnosis. Each picture prints its path. Inspect the actual
images. Reports in .local/dev-window/NAME contain pictures and the launcher
log. Inspect live server and GUI logs and mock calls with logs before stop.
Delete your own report when finished. Never commit pictures.

Default starts serialize builds and hash the source inputs. A complete
cache hit skips brokkr. On a miss, `brokkr run window-build` builds all
four debug programs under one lock. The small `window-artifacts` program
in shepr-test-support prints the four raw snapshot paths and exits.
Brokkr keeps those files until `brokkr clean`. After the lock is released,
the script checks all four `--version` IDs and hard-links a matching set, copying across filesystems.
Mixed IDs trigger another whole build. An edit can also invalidate a
brokkr launch probe before it returns paths, so a failed command gets
another pass if the inputs changed. The limit is four passes in total.
The window always runs outside brokkr.

A build failure offers `--bin` with the last matching set if available.
The cache under .local/dev-window/sets groups builds by the caller's
`RUSTFLAGS` and build ID. The preview command shares it. Both start
and run accept `--bin DIR` containing matching shepr, shepr-server,
shepr-layout and shepr-gui executables. This skips brokkr and copies with
reflinks where available. All four programs need --version and the GUI needs tree support even at startup.

Each window lives inside its own Bubblewrap PID, network, mount and host
name namespaces. Its private hostname is speilegg for Master tests, or the
first name in `machines`. Each further machine has a sandbox of its own.
It sees a private home, runtime, mock PATH, explicit
system tools and system libraries and assets. Only loopback exists.
Xvfb allocates its display with displayfd. Its conventional lock directory
points into the instance. No host session bus, keyring, agent sockets,
hardware devices, desktop, project checkouts or real helpers are mounted.
The controller owns the namespace. Closing it ends even detached processes.
A disconnected step caller aborts that instance. A lease protects live
homes from cleanup on subsequent invocations. Use trusted binaries and
scenarios. The test checks missing mocks, environment and loopback isolation,
four concurrent scenarios, expiry and killed-client cleanup.

## Steps

Use one shell argument per step. Coordinates are physical window pixels.
Mouse operations use real X events, including named clicks.

- `click:Approve`, `double:245,34`, `triple:300,160`, `right:Master`,
  `move:Send`, `down:1`, `up:1`, `drag:320,110,450,240`, `wheel:down,3`.
  Wheel acts at the pointer and also takes up, left and right.
- `key:ctrl+shift+m`, `keydown:Alt_L`, `keyup:Alt_L`, `type:TEXT`,
  `size:1080,720`, `wait:0.25`, `shot:LABEL`.
  Key steps accept common names in any case, including `enter`, `right`,
  `escape` and `Ctrl+Shift+Left`. Exact X11 names retain their meaning
  (`a` and `A` differ). An unknown name fails the step before any key
  in the chord is sent.
- `tree` prints one JSON object per element. `until:NAME` waits for a unique
  exact name. Ambiguity lists candidates. `text:PART` matches a substring
  in a name or value, including the painted terminal grid. `status` prints
  server panes. `state:w1:p1,working` checks one pane. `still` compares
  consecutive PNGs. A blink or late update can change the next frame.
  Conditions time out after 12 seconds.

On a real window, `shepr-gui tree --window PID` prints the raw AccessKit
snapshot and painted text boxes. Omit the PID for one window. Treat this
output as private like a screenshot. GPUI normally builds the tree only
with assistive technology active. Inspection requests one redraw without
changing adapter activation. Controls pay for their role and label metadata
during normal rendering. Collecting text, serializing nodes and walking
terminal cells happens on request. Bounds are layout boxes. An overlay can
cover a target, so check the result after clicking. New controls need a
stable element ID, a role and an accessible name from the displayed label.
Report selection and disabled state where applicable.

## Scenarios

Use empty, everything, many, long, trouble, approval, audio, preview or fleet, or pass a
TOML file. Preview shows Bash then Nano, as in scripts/preview_gui.py. Copy one of the adjacent files to start. All fields are optional.

The expired scenario leaves a second Master message waiting for Continue or
New session. It takes over a minute, the shortest session lifetime. Raise
the scale in Settings to check the choice at fractional positions.

The runs scenario lists hrafnar runs from a stand-in. Click one to read
its conversation. Each entry of `runs` names a launch, project, harness and
profile, with `entries` as in `hrafnar transcript --json`. `start` entries
come at once and the rest `pace` seconds apart. An explicit `n` corrects an
earlier entry. After `moves` seconds the launch goes on in a new session
holding `moved`. `times` repeats the content of a result to make it long.

The restore scenario seeds a private saved layout with a Codex session, a
Claude pane without a session ID and a plain shell. Try Enter on Saved
and Ctrl+Delete on Unknown. Only the stand-ins are available here.

The fleet scenario is modelled on the owner's window: four machines, six agents
in one workspace, limits, a build queue, 3840x2126 pixels and 130 percent.
This saves the three sidebars:

```sh
scripts/window.py run --scenario fleet shot:sidebar \
  click:Settings 'until:Body font' still shot:settings key:escape \
  key:ctrl+shift+j 'until:Builds on bygg' still shot:builds
```

- `size = [W, H]` sizes the window, and the private screen when it has to be
  larger. `preferences` writes the window's remembered choices by file name,
  such as `scale = 130`, `builds = true`, `body-size = 16` or
  `title-font = "..."`.
- `brokkr` puts a stand-in for `brokkr lock --live` in PATH. Without it the
  machine has no brokkr. Give `holder` and `queue` entries with project, args,
  root and age in seconds. `times` repeats a waiting entry, and past 64 the
  panel says how many more there are. `brokkr = {}` is an idle lock and
  `brokkr = "failed"` a stream that ends at once. An age under an hour counts
  seconds in the window. Whole minutes from an hour up change once a minute,
  and a negative age stays at 0s.
- `machines` lists several, each with a name, a `palette` and any key that
  describes a machine here: workspaces, accounts, external, agy, brokkr,
  codex_reset, projects, server, turns. The first runs the window and also
  takes the keys at the top of the file, where `client`, `size`, `steps` and
  `preferences` belong. The others inherit nothing. Name one speilegg to have
  Master. `state` is `offline`, `login` (SSH refuses the key) or `stopped`
  (Connect starts its server). `logs` includes every machine. The `ssh`
  stand-in runs a command in the other machine's sandbox through a Unix
  socket, so there is still no network between them.
- `workspaces` opens a server with panes in place, also on other machines.
  Each has a name, `panes`, `columns` and the number of the `focused` pane. A
  pane takes `folder` under Programs, `run`, and for a mock agent a `title`
  and the `text` above its prompt.
- `replies = {seven_day={used=24, reset=495000}}` has mock Claude panes report
  limits as a status line does. It needs `external = "enabled"`.
- `agy` also takes `account`, which two machines can share, and `windows` with
  id, window, left and reset. `reset = "unknown"` leaves the time out.
- `steady = 12` starts only in the first 12 seconds of a clock minute, waiting
  if necessary. See Repeatable pictures.
- `panes` lists shell commands, one per workspace. The first pane starts
  in Bash. Try terminal (set lines and content), nano, claude or codex
  followed by idle, working, permission, question or finished. Type /working,
  /permission, /question, /finished, /idle or /exit in a mock agent.
  Ordinary prompts finish after work seconds. Set hooks to false to check
  screen detection alone. Refresh program.py from the controls in
  crates/shepr-detect/src/manifests and their tests. Compare authorized
  captures from shepr detect capture and verify with status.
- `steps` runs after setup. Each Master process consumes one entry of
  `turns`. Set reply or action (a TOML table), delay in seconds, stream
  seconds per ten characters, error, exit, tokens, context, threshold,
  compact and limits (the rate_limit_info object). Extra turns say Ready.
  Calls log the exact requests. By default mock agents send no drive receipts.
  Set receipt_delay in seconds to have a drive-launched Claude acknowledge
  its exact initial message after that delay.
- `accounts` accepts claude and codex rows with used percent, reset seconds,
  HTTP status or a custom body. Use problem missing, logout, invalid,
  expired or scope (Claude), key (Codex). A dev server accepts
  SHEPR_DEV_USAGE_PORT on private loopback for numbered fixture tokens.
  Release servers ignore it. Set external to failed or enabled for the
  mock Claude login command. agy takes left as a fraction, reset seconds,
  body or error. Observations age on the real clock.
- `codex_reset = {kind="regular", seconds=5400}` schedules a public Codex
  reset in 90 minutes. Use `banked` for a credit or omit `seconds` for an
  announcement without a time. The default includes only a past reset
  and a forecast. The anonymous status endpoint uses the same private
  loopback server as the account fixtures.
- `projects` creates directories under the private Programs folder.
  The sample catalogs use fern on speilegg. deploy, cowbell and gh each take
  stdout and exit. Unconfigured commands fail. client and server are
  literal TOML config strings.
- `wav` selects a recorded mono 16 kHz PCM16 WAV relative to the scenario.
  A private fake PulseAudio server streams it in real time on each
  uncork, then supplies silence. Mic lists the recorded PipeWire source.
  Use only existing recordings. audio uses the local parliament clip.
  Set `models` to a folder relative to the scenario. Its stt and vad folders
  are copied into the private config at rost/models using reflinks when
  available. audio uses .reports/voice. Without a recording the device is missing.
  Set `mic = "failure"` for a missing device or `mic = "busy"` for a
  refusal. With a clip, `mic = "lost"` kills the stream after two seconds
  and `mic = "stall"` withholds samples. Hold Alt for a pane or Alt+Shift
  for Master. For example, run
  `scripts/window.py run --scenario audio keydown:Alt_L wait:2 shot:wave wait:3 keyup:Alt_L wait:3`.

## Repeatable pictures

Two launches of one build and scenario give identical pixels at the same step
if nothing on screen follows a clock. Wait for each agent's `state:`, for the
limits with `text:`, and use `still` before a picture. Then these remain:

- Ages and countdowns in minutes change on the clock. With `steady`, launches
  begin early in a minute. A picture taken after that minute is reported as
  "Not repeatable".
- Build ages under an hour change every second.
- The age of a reply is the server's own reading of the clock, so it starts at
  "now". The harness cannot show an older one.

The test compares two launches of fleet byte for byte.

## Limits

- The usage fixture accepts only its numbered tokens, which name no Codex
  user. shepr therefore never recognises one Codex account on two machines.
- A server with that fixture does not run the Claude login command for its
  limits. A machine shows a failed or enabled `external` there only if it has
  neither `accounts` nor `codex_reset`.
- There is no window manager, so the title bar that the window draws on some
  desktops is missing.

The instance backend currently drives X11. Keep using the existing
`scripts/preview_gui.py --input` for its separate fixed Gnome trial.
Interactive Wayland needs a private compositor, a command channel to its
extension for virtual devices, window coordinates and resizing, and the
same isolation checks.
