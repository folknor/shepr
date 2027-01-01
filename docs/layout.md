# Lua window layouts

The GUI runs the embedded default.lua through its sibling shepr-layout. Use `shepr man layout` for the guide matching your build.
On desktops without compositor decorations, drag the title bar to move,
including over the window buttons. Click a button without dragging to
activate it. Outside buttons, double-click to maximize or restore and
right-click for the window menu.
Drag an untiled edge or corner to resize. Lua receives the remaining
content area. The title bar stays available even in a panes-only layout.


## Live editing

Run the matching `shepr-gui` with `shepr-layout` beside it. All commands
below run locally on the desktop host, without a server or SSH. The file
belongs to the client profile at
`$XDG_STATE_HOME/shepr-client/gui/layout.lua` (normally under
`~/.local/state`, use `shepr-dev-client` in debug). Sharing client.toml
does not share this file. All windows of this profile see the same edits.

```sh
shepr-gui layout path
shepr-gui layout default > candidate.lua
# Edit candidate.lua or use examples/layout/right.lua
shepr-gui layout check candidate.lua
shepr-gui layout apply candidate.lua
shepr-gui layout status
shepr-gui layout undo
shepr-gui layout reset
```

Check evaluates the candidate at 960 by 600 and each reported window
size. Without a file, it checks the installed layout. Apply checks before
atomic replacement. Undo restores the previous script after checking it.
Undo reports and skips unusable scripts, consuming them only when it restores
a usable step. Undo to a step saved without an override removes layout.lua and uses the
current build's default. History records that step with a reserved marker
(a NUL followed by `shepr:built-in`). Every script in history restores a
file, including an explicit copy of a shipped layout.

Applying the exported default pins that version until reset or removal.
While its bytes match the embedded script, both use the same sidebar
sizing. The window measures wrapped usage rows and reserves room for the
indicator. Editing the copy switches to the sizes in the Lua script.

Apply and reset keep up to eight shared undo steps, newest in previous.lua. Direct edits
have no automatic backup. Save atomically to avoid intermediate changes.

The shortcuts here are the defaults in `[window_keys]` (see `shepr man config`).
Windows poll for edits about every 160 ms. Removing the file or pressing
**Ctrl+Shift+L** in chat or the terminal view restores the embedded default.
The key and reset command move the file aside even if it cannot run. If
the undo history cannot be saved, reset keeps the script in a separate
`reset-*.lua` file beside it and shows the path. Apply refuses instead.
Fix a broken file in place or reset before applying a new candidate.

On failure the last accepted tree stays in memory. A fresh launch falls
back to the shipped layout. Diagnostics give a Lua line or, for returned
values, possible source lines and a tree path. Generated values may point
back to the return statement. Worker failures can lack a location.

Status prints each live window's process ID, logical width and height,
requested revision, active revision and result. Revisions identify source
within a build. A matching active revision and `ok` confirm acceptance
by the layout host. Painting can follow later. Status fails without a live
window. Changes wait
up to two seconds for live windows and report rejection or timeout with
nonzero exit status. Check status again after timeout. Without a window
a successful change confirms only a save.

## Save a picture of a window

Run `shepr-gui shot` on the window's host, including from a plain SSH
shell. Use the same profile and state directory as the open window.
The command lists the process IDs and layout reports if several windows
are open. Choose one with `--window PID`. For example,

```sh
shepr-gui layout status
shepr-gui shot --window 12345 --output pane.png
```

The command prints the path to a new owner-only PNG. The default is
`shots/` beside layout.lua. A relative output path starts in the calling
shell's directory. Existing files are never overwritten. **Ctrl+Shift+S**
in the window saves to the default directory and briefly shows the path.

GPUI renders at the window's own pixel size, even when covered or
minimized. The command neither focuses nor restores it. Only shepr's
content is included. Desktop menus, compositor decorations and the
mouse pointer stay out. Anyone with access to the window commands can
capture private content, including drafts and open dialogs.

## Asking the master

Master reads and edits the layout on speilegg. It cannot change a
different machine's local layout. On speilegg, try "move the sidebar to the right", "hide the workspace list" or
"undo the layout change". Use your own words in English or Norwegian.
The master reads the installed source (the embedded layout when there
is no override), this guide, window reports and backup revision. That
information enters conversation history and model context. Keep secrets
out of layout files, including comments.

The master can check or apply a sequence of exact text replacements,
inspect status, undo or reset. It can attempt one change per message,
without approval unless master_approve_all is enabled. Apply checks the
result at the same sizes as the command line. Changes require the inspected
revision. Undo also checks the backup and active window revisions. If an
edit races another window, inspect status before requesting a new change.
Changes affect every local window of this profile and share the
command-line undo history. The server needs matching sibling shepr-gui and
shepr-layout executables and the same local state directory as the GUI.

**Ctrl+Shift+M** opens and closes chat.
**Ctrl+Shift+L** recovers the default layout and also opens chat
when the previous layout left no usable master slot. Finish any login
prompt first.

## Writing a layout

Return one node. The smallest complete script is `return "panes"`. This
example reserves a master slot above the machines on the left. Move the first
column after the second to put the sidebar on the right.

```lua
local main = {
  column = {
    "panes",
    { widget = "notices", px = 32 },
    { widget = "status", px = 24 },
  },
}
if width < 720 or height < 360 then
  return main
end
return {
  row = {
    {
      px = 240,
      column = {
        { widget = "master", px = 40 },
        "sidebar",
        { widget = "usage", px = 80 },
      },
    },
    main,
  },
  gap = 4,
}
```

## Widgets

Use each name at most once. Only `panes` is required. Omission hides a
widget. Rust owns widget contents and input.

| Name | Contents |
|---|---|
| `sidebar` | Machines, workspaces, agents and the buttons for Commands, Builds and Settings |
| `machines` | Host selection, login and connection actions |
| `workspaces` | Workspaces with their host names |
| `agents` | Ordered agents across all machines |
| `master` | Master entry and combined state (Ctrl+Shift+M also opens it) |
| `tabs` | Workspace tabs, Commands and the new workspace button. The shipped layout uses it only in windows too narrow for the sidebar |
| `panes` | Active content, either the pane grid or the Master conversation |
| `status` | Window and connection status |
| `usage` | Account limits |
| `notices` | Startup notice with Dismiss, otherwise collapsed |

Click + on the row of the displayed machine to create a workspace there.
A machine with several workspaces lists them below its row. Drag one onto
another to reorder them, and point at one for its close button. Right-click a
workspace to rename or close it, or the machine when it has only one.
A layout with `tabs` offers the same on the tabs. In Master that row collapses
to give the conversation more room. Use the sidebar to return to a workspace.
The buttons at the foot of the sidebar open Commands, Builds and Settings, and
stay lit while their panel is open. Click a lit one to close it.
Ctrl+Shift+P opens Commands. Ctrl+Shift+E opens Settings even without a sidebar.
See `shepr man config` for font and dictation choices.

While you dictate, a waveform floats over the upper right of the content.
The line below it shows the destination, intended action, language and
how to finish. Keep using the window underneath, including scrolling.
The panel disappears when transcription finishes. In Master, interim
words appear in the message box. See `shepr man drive` for delivery rules.

In Commands, choose a microphone or switch dictation language. The window
remembers both in `microphone.json` and `dictation-language` beside
layout.lua. It follows the system default until you choose another input.
If that input is absent, the window uses the default, tells you once and
checks for the preferred microphone when it opens a stream. With listening
off, each recording opens one. With listening on, holds, wakes and trials
share the stream. Switch listening off and on to retry a reconnected input.

"No speech" clears by itself. If a microphone fails, use Choose microphone
on the error. Copy error copies the diagnostic and Copy text copies
rescued words. Closing a result discards that recovery copy.

Use either `sidebar` or any subset of `machines`, `workspaces` and `agents`.
Each list scrolls independently. Empty usage and groups with no visible
children collapse along with their gaps. Startup notices default to an
overlay. While in chat the terminal disconnect overlay is hidden. Keep
`machines` or `sidebar` and `status` visible to follow connections.
Master reports connection errors for speilegg. Return to panes to see
terminal messages. Login, restart and layout recovery work without widgets.
If panes would get less than 160 by 84, the grid takes the full content area.

A machine row shows the most urgent state among its agents and the machine's
name in its palette hue. A word at the right says what to do or know when it
is not connected. Its workspaces are listed below only when it has more than
one. With one, hover the machine for the workspace, branch and commits ahead
or behind.

An agent entry shows its state and the last folder of its working directory,
with the terminal title below. The agent type stands at the right when the
entries differ in it, followed by the machine's name when another machine has
the same hue. The focused agent has a mark at its left edge. Hover for the
type, machine, workspace and full title.

Machine, workspace and agent rows have the machine's hue as background,
stronger on the focused one, in place of the `selected` and `hover` styles.
An unreachable machine's rows lose the colour.

## Choosing a workspace

Within each machine, repeated workspace names get their public ID first
(for example `w2 shepr`). A short directory clue follows when paths differ.
Hover for the stored directory. Tabs, workspace rows and agent tooltips use
the same names. Keyboard selection by number follows the order of the rows.
Reordering changes positions, not IDs.
You can tell Master the machine and visible ID or describe the directory
or agent. Master is instructed to ask when a name fits several targets.

## Build queue

**Ctrl+Shift+J** or the hammer in the sidebar shows or hides a column at the
right edge with each host's brokkr lock. It is also in Commands as Toggle build
queue, and the choice is remembered. Each host with work lists the command that
holds the lock, marked with a dot, and the numbered queue, with how long each
has run or waited. Hover for the whole command and its checkout. Hosts without
work follow with the reason. Settings takes the place of the column while open.

The column is not a widget. It stands outside the Lua layout, which gets the
width that remains. Times compare the host's clock with this one. The list
is in order of arrival, and brokkr can let a later command go first. The
column only shows builds. Use brokkr to cancel one.

## Account limits

The `usage` widget shows a row per account: the percentage left and at the
right the time until it resets. With several limits the row shows the one with
the least left. Hover for all of them. A question mark or a dash means unknown.
Machines with
nothing to report, such as those without a login file or agy or with a
token that cannot report limits, stay out of the widget. Click an account
for host reports and login advice. **Ctrl+Shift+Y** opens details even if
the layout hides usage, unless bound in client.toml. Up and Down switch
between all accounts, those left out of the widget included. Page Up and
Page Down scroll details and Escape closes them.

An announced Codex reset appears once above the accounts and, with a link to
its source, in Codex details. The expanded terminal sidebar shows it below the accounts when
two rows are free. A banked reset grants a credit. The countdown uses
speilegg's clock and leaves each account's own limits and timers alone.
"Time pending" means the announcement gave no time. "Still pending"
means the projected time passed while the announcement remains active.
The terminal shortens "Still pending" to "pending" when space runs out.
Its warning count groups logins with the same provider, machine and remedy.

While clients are attached, speilegg checks the public status from
[Codex Resets](https://codex-resets.com) for the whole fleet. It sends
no account details or login credentials. Successful checks are at least
a minute apart. A refresh coming due keeps the notice visible during
the check for up to ten seconds. "Checking" appears until the first result.
"Check failed" replaces a notice after a failed check. The terminal
uses "Checking resets" and "Reset check failed". A successful check
with no announcement or a disconnect clears the row. Forecasts
and completed resets stay hidden.

A single account shows just the provider, such as Codex. With several,
the name includes a connected machine, such as Claude bygg. For a shared
account the clients prefer the machine with the fewest accounts of that
provider, breaking ties alphabetically. Details list all reporting machines.
If names still coincide, short words such as pine distinguish the rows.
These tags are display hints. Only verified identities merge across
machines. Changing logins or disconnecting can change the names.

A red dot marks a login problem such as an expired login or a
failed token command, even if another host has a reading. Shared headings count hosts. Limits marked
inactive appear only in details. Claude token logins appear in the widget
once a matching pane or Master reply supplies a figure. Each window shows
the age of its own observation and disappears at reset.
SSH login and restart prompts are separate.

## Presentation

Set `style` on the root table only. These options affect the native chrome.
They cannot change terminal cells, fonts in panes, key bindings or prompts.

- Set `chrome`, `text`, `muted`, `selected`, `hover`, `accent`, `idle`,
  `working` and `blocked` to RGB strings like `"#98ddbf"`. Accent defaults
  to the machine colour. `idle` and `blocked` also colour the bars in account
  details. The ring of an idle agent takes `muted`.
- `font` and `small` set normal and secondary text sizes from 9 to 28
  logical pixels. Each explicit value overrides Settings for that part of
  the chrome, even when set to the original 14 or 12. Omit them to follow
  Body and its secondary size (Body minus 2). Machine and Master headings
  use Title unless `font` sets their base size. Allow room in fixed slots.
- Navigation row `padding` above and below and `spacing` between rows
  each take 0 to 24 pixels (defaults 5 and 2).
- `usage` is `"list"` by default. Use `"strip"` to arrange accounts across
  the window. Scroll for overflow.

Try these complete scripts in the source tree under `examples/layout/`.

- `right.lua` moves navigation to the right with agents above workspaces
  and puts tabs below the grid. Below 700 pixels only the grid and tabs remain.
- `compact.lua` uses tight rows, no workspace list, a status line and the
  grid on narrow or short windows.
- `strip.lua` puts usage across the top and tabs below, without a sidebar.

## Node rules

- A name string means `{ widget = "name" }`. Otherwise use a table with
  exactly one of `widget`, `row` or `column`. Names are case sensitive.
- `row` takes a list of nodes from left to right. `column` goes top to
  bottom. Use at least one child and consecutive indices starting at 1.
  A group may set `gap` from 0 to 64 logical pixels between children
  (default 0).
- The root fills the window. Each child fills the cross axis. Set
  `px` (1 to 4096 logical pixels) for a fixed width in a row or height
  in a column. Otherwise `weight` (1 to 100, default 1) divides the
  remaining space after gaps and fixed sizes. A weight of 2 gets twice
  the space of a weight of 1. Leave unused space at the end if all
  children are fixed. Keep `panes` and every group containing it flexible.
  Avoid fixed sizes that crowd out content on small windows.
- All numbers must be integers. No other fields are accepted. Validation
  sees the final Lua table, so assigning nil removes a field and repeated
  keys overwrite earlier values.
- For an error at `root.row[2].column[1].px`, fix the size on the first
  child of the column at position 2 in the outer row. Check both branches of any
  conditional layout. Only the branch returned is validated.

## Environment and limits

Each evaluation starts fresh in dellingr 0.8.0. The only globals are
read-only `width` and `height`, the whole client area's logical pixels.
Use local variables, local functions, arithmetic, conditions and numeric
loops. Even unused branches must obey the global rule. There are no
standard libraries or host functions, including print, pairs, require,
file access, commands or network access. Lua cannot see terminal text,
credentials or application state.

Keep UTF-8 source within 16384 bytes, the tree within 48 nodes and its
depth within 12 levels including the root. A cycle hits the depth limit.
The evaluator allows 10000 dellingr cost units (including arithmetic and
table writes). The separate worker has 128 MiB of address space and a
500 ms wall deadline including startup and compilation. Simplify large
tables and strings on memory errors. Check loop termination on timeout.
