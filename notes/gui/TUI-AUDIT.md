# Terminal client audit

Compared the manuals, bindings and code at a96ba851 with 26f7ccf7. Used
plain archived trees and private debug servers. All 94 PTY text frames
matched after normalizing the workspace directory name. The OSC 52 copies
matched too. No functional regression found. As in the old code, middle
click can paste primary despite the old clipboard manual.

- Replayed locally and over SSH to plantasjen. Covered help, navigate,
  Go to, filters, workspaces and panes, name editing, focus, cycle, swap,
  resize, zoom, close, menus, selection, copy motions, search and history,
  paste, tiny grids down to 1x1, detach and reattach.
- Also checked custom keys, agent jumps with fixture processes, sidebar
  order and persistence, split drags, clipboard helper doubles, application
  mouse and focus reporting, Linux and kitty TERM with synthetic replies,
  pixel geometry, colour, wide text, signal cleanup, bad config, live local
  usage, status, stop and restore. SSH used the user config explicitly
  and a wrapper for private roots. Checked refusal with a dummy prompt,
  strict unknown key, install mismatch, restart choices, local loss,
  notices, Connect, server wait and fleet status and stop. No real password,
  desktop clipboard, physical emulator, release hooks or agent resume trial.

## Shared client handoff

- In shepr-gui session.rs replace the connector map and collect with
  `let connectors = shepr_client::admitted_connectors(&config)?;`.
  TUI preflight still keeps its own probe-bearing connectors.
- In shepr-client shell/window.rs use
  `self.target_snapshot(&target.endpoint, &target.boot, target.generation).is_some()`
  in current. Replace the Commit routing after creating outcome with
  `self.route_committed_text(text, ClientPaneInputEvent::TextCommit, &mut outcome, &mut Default::default());`.
  Make prepare_committed_text private then. Keep Paste distinct.
- Remove SelectMachine and Input and their arms. Voice now sends Host
  Paste. Exercise stale Host input with a painted destination in the
  reconnect test. In client_loop/window.rs make local test-only and
  remove drawn and its window_drawn callee. Keep Drawn receipts.
- Move Account from protocol/usage and merge and WindowSession::usage
  from shell/sidebar/usage to client/usage. Export through shepr-client,
  update GUI and sidebar imports and share expiry and scope labels there.
  Keep the two renderers separate. In gui/master replace scalar cursor
  and deletion steps with termio grapheme boundaries for multiline text.
  Test combining accents and joined emoji.

The drive start parser accepts --agent claude or --agent codex. Omitting
it selects Claude. The CLI help and manual index describe both choices.
