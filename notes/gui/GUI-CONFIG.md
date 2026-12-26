# `GUI-CONFIG`

## Inventory before changes

- Shared keys already reached prefix, help, detach, workspace picker and Go
  to, create/rename/close and previous/next/indexed workspace, previous/next/
  indexed agent, split both ways, rename/clear/close/zoom pane, directional
  focus/swap/resize, cycle both ways, last pane, resize mode and equalize.
  Navigate has configurable up/down/open/back for workspaces, machine actions
  and agents. Sidebar toggle changed hidden TUI state. Native sidebar width,
  collapse and row styling did not follow terminal preferences.
- Shared copy mode has cursor, line, page, half-page, history, word, big word
  and paragraph motions, character and line selection, forward/reverse
  search, repeat either way, copy, clear and quit. Shared editors support
  movement, deletion, kill/yank, paste and cancel. The window adds IME and
  clipboard shortcuts, intercepting some possible direct bindings. The key
  adapter discarded F13 through F35.
- Pane right-click already offered rename, clear name, swap with focus, split
  right/down, zoom in/out, right-click passthrough and close. Workspace
  right-click (rename, close) and global launcher (keybinds, detach) absent.
  Tabs already offered create, double-click rename, drag reorder and active
  workspace close. Machine actions, login, host key and startup restart
  prompts already had window controls.
- Go to already had machine/workspace/pane tree, current and stale rows,
  search, all/blocked/working/idle filters, workspace jumps, row/page/end
  movement, mouse, wheel and scrollbar. Help listed configured keys with
  command/shortcut search, scroll and close. Both, pane menus, create and
  rename with clear, confirm workspace close and remote restart, and notice
  cards all relied on terminal cells and their minimum grid sizes.
- Notice sources include selection, clipboard, paste, dropped input,
  oversize/limits, server and command failures/timeouts/cancellation,
  unavailable targets, machine diagnostics, session restore and save
  warnings. Lifecycle, reconnect, endpoint error, layout and startup
  messages already have window presentation.

## Landing pause

- The shared tree opens the existing workspace context menu from tabs and
  selected-machine workspace rows. It honors configured direct keys and
  prefix ahead of master toggle and pane paste, and accepts F1 through F35.
  No new TOML keys. Keep sizing and chrome in Lua.
- The native panels, notice cards, sidebar collapse and command palette are
  parked under `.reports/gui/GUI-CONFIG/tree`. Rebase the integration against
  current ownership before resuming. Keep Go to for filtered destinations
  and Commands for actions, as in herdr-app. No code copied.
- On Xvfb with US intl, xdotool key ctrl+shift+F12 adds Alt. Verified
  with xev. Use ctrl+shift+96 for that chord and 74 and 75 for F8 and F9.

## Command palette

Commands on the tab strip or Ctrl+Shift+P in terminal mode. A configured
shortcut wins. The shared binding table supplies commands and labels,
including unbound actions. Indexed destinations stay in navigation. The
palette pins the displayed pane and connection and dispatches only from
terminal mode. Keep layout recovery and the master independent of Lua.
