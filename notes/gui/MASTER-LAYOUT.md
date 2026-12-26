# `MASTER-LAYOUT`

- The server asks the sibling GUI for the installed Lua, guide, backup
  revision and window reports through a typed request on stdin. Layout
  source enters model context and persisted history. Keep secrets out.
- Apply uses sequential exact replacements. The server requires a direct
  layout order and a matching inspection in this turn. The model still
  interprets what the edit means. One attempted change per message
  preserves one-step undo. Use separate messages for drive and layout.
  Even strict drive approval leaves these reversible tools available.
- The GUI checks source and undo revisions under the edit lock and reports
  requested and active window revisions separately. A timeout requires a
  status check. The reserved Ctrl+Shift+L also opens chat when the layout
  hid or crowded out its entry. Ctrl+Shift+M normally toggles chat.
- Xvfb, xdotool, real Claude Code with a loopback model and a custom
  comment in the initial source. Moved the sidebar right, hid workspaces,
  undid, rejected invalid Lua with no change, applied panes only, escaped,
  reopened chat and reset. See `.reports/gui/MASTER-LAYOUT/` and test4.
  No live model, remote host or multi-window race trial.

## Chat follow-up

- `Q1` verifies the same boot across drive read and the displayed
  connection in addition to the launch origin. Wait for a paired terminal
  surface. Parking hidden panes must make an exception during navigation.
- Reran the real Claude and Codex loopback flow with stdin transport and
  navigation. Both starts accepted, third blocked, opened the Codex pane,
  returned, denied, got the follow-up receipt, approved a quoted proposal
  in another tab. In `.reports/gui/MASTER-CODEX/` see approval.png,
  codex-pane.png, codex-follow.png and approved.png. protected-bottom.png
  shows a long decision scrolled to the end with a tiny layout, matching
  text and background colours and an active Lua diagnostic.
- For `VOICE-UI` capture Master::active_id, insert once by id. The voice
  layer owns the decision to send. Draft edits respect grapheme boundaries.

## Findings

- A private preview home directly under .reports can race cited-paths
  when a temporary route contains a dangling config link. Put the home
  under target. Private copies of clippy.toml under .reports also fail
  seal-paths in the shared tree.
