# shepr

A personal, Linux-only fork of [herdr](https://github.com/herdrdev/herdr): a
terminal multiplexer for AI coding agents. Workspaces and panes run in a
headless server. A TUI, a GPUI window and a web client for the phone attach to
the servers of several machines over SSH. Master is the owner's own agent chat,
hosted by one of them.

The goal is the smallest code surface that does what the owner uses, not parity
with upstream. There is no compatibility with herdr installs. Remove legacy
fields and migration code freely.

## Rules

- Don't use gremlins! Em-dash, en-dash, strange quotes, whatever - they're all verboten.
- Don't remind the user of the rules. They wrote them, so they know them.
- The user can exempt you from any rule at any time.
- Never read or write from `/tmp`. All data lives in the project.
- Never run raw `cargo`, `curl`, `pkill`. Use `brokkr`.
- Explain a design in the code it governs: a module comment for a feature, a
  comment on the function for a rule about it, a test where one can hold it.
  Read those before changing something. This file is only for what an agent has
  to know before opening any file, so don't describe features here.

These mistakes cannot be undone, so they are worth knowing in advance:

- Never send again when it is unknown whether the first send arrived.
- Never deploy, or sync the fleet, without the owner's decision on what is shown.
- Never send a credential, or anything derived from one, to a client or
  another host.
- Never prompt a model only to measure its usage.

## Build and test

`brokkr` is the only entry point. Never run two brokkr invocations at once.
`brokkr man` lists its docs; read those rather than guessing at flags.

- `brokkr fmt` and `brokkr check` before every commit. The check runs each test
  in a process of its own, many at once, so a test may not depend on another or
  on anything machine-wide another test touches.
- `brokkr test -p PACKAGE FILTER` runs the tests whose name holds FILTER, one at
  a time, ignored ones included. `-p shepr` is the root binary.
- `brokkr run -- ARGS` builds and runs one target, and holds the global lock
  until it exits. Never keep a window or server open that way.
- `brokkr install` installs every program from one checkout.
- Before committing a window change, drive a private window with
  `scripts/window.py` and look at its pictures. See `scripts/window/README.md`.
- Keep tests local and isolated. The owner handles the installed builds, the
  machines and their network.

A dev build has its own `shepr-dev` directories and server, and shares only the
config files with release, so both can run side by side. A TUI refuses to start
in a pane of its own profile.

## Not wanted

shepr only runs on hosts the owner trusts. The owner is the only user on those
hosts, and secures and monitors them with separate devops. So other local users,
a hostile host in the fleet and a compromised account are not shepr's to defend
against: do not add machinery for them or file their absence as a gap.

These are deliberately not kept either:

- Arbitrary terminal input through the CLI or JSON API. Drive prompts never
  use PTY input. The TUI's own `pane.input.set` is for its context menu.
- General CLI management of workspaces, panes or machines, and an
  integration install or uninstall command.
- Local detection manifest overrides: a detection change ships as a new build.
- TUI colour themes, TOML reload, and a config path override.
- Full kitty report-all fidelity (F13 and above, lock and bare modifiers, keypad
  identity) and full modifyOtherKeys encoding.
- Starting a server on another host without the operator asking for it.

## Principles

- **State is separated from runtime.** `AppState` and `TerminalState` are plain
  data, testable without PTYs or async. `PaneRuntime` owns the PTY and its tasks.
- **Render is pure.** Layout and drawing take shared references.
- **Presentation is per client.** Nothing projects one client's view into
  `AppState`, and one client's slow link never delays another.
- **No god objects.** `App` behaviour is split across modules under
  `crates/shepr-server/src/app/`. Keep it that way.
- **Crates are layered.** Lower ones never depend on higher ones. The dependency
  rules in `brokkr.toml` hold this, and their comments say why.
- **Linux only.** No `cfg` branches, shims or per-OS layer. libc, `/proc` and
  helper programs belong in `shepr-platform`.
- **Nothing on the server's event loop may block** on a disk, a mount, a child or
  a model.
- **Hot paths multiply.** View computation, rendering, PTY parsing, detection
  and frame fanout run per byte or event, times panes, times clients. Use narrow
  accessors, keep terminal-core locks short, and keep the hidden-pane early exits.
- **No wire compatibility.** Client and server are always the same build, so
  change the protocol freely. Two builds meet only in the preamble, `ping`,
  `server.stop_if_boot` and the output of `shepr status`. Those must stay readable.
- **Config never crosses hosts.** The client owns keys, the sidebar and every
  colour. The server owns what it runs, and names the role of a chrome cell but
  never its colour. Any config problem fails the launch.
- **Detection manifests follow upstream.** herdr maintains them against live
  agents, so look for a fix with `scripts/upstream_watch.py` first. A local one
  needs captures from `shepr detect capture <pane>`. Most manifests have no
  captured-screen test, deliberately: that is not a gap to fill.

## Code conventions

- No `unwrap()` in production code. Use `tracing` for logging. Suppress a lint
  with a scoped `#[expect(.., reason = "..")]`, not `#[allow]`.
- Don't add dependencies without a reason; check what existing ones cover.
- Unit tests live next to the code (`#[cfg(test)] mod tests`). New `AppState`
  or `Workspace` behaviour should be testable with their `test_new()`.
- Tests take their environment, files and sockets from `shepr-test-support`. Its
  crate comment says how.
- No production crate has a test feature. Where a double must reach inside a
  production type, that crate offers a trait or a public constructor.
- `alacritty_terminal` is pinned with `=`; bump it deliberately, and keep its
  types inside `shepr-vt`. Read its source and `vte`'s in
  `~/.cargo/registry/src/` instead of relying on memory.

## Documents

- `docs/` says how shepr is used, and is bundled into `shepr man`. It must be true.
- `notes/` holds todo, plans, research and bug reports, with no truth guarantee.
  Nothing durable cites it.
- `reference/` is not to grow. Put what you learned in the code instead.
- Avoid citing source line numbers in any of them; they drift fast.
