# Lua window layouts

The GUI runs the embedded default.lua through its sibling shepr-layout. Use `shepr man layout` for the guide matching your build.

Return one node. The smallest complete script is `return "panes"`. This
example puts the master above the machines on the left. Move the first
column after the second to put the sidebar on the right.

```lua
local main = {
  column = {
    { widget = "tabs", px = 32 },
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
widget in this layout. Rust owns widget contents and input.

| Name | Contents |
|---|---|
| `sidebar` | Machines, workspaces and agent states |
| `machines` | Host selection, login and connection actions |
| `workspaces` | Workspaces with their host names |
| `agents` | Ordered agents across all machines |
| `master` | Reserved for the master entry, currently collapsed |
| `tabs` | Tabs for the selected machine |
| `panes` | Active content including its entire pane grid |
| `status` | Window and connection status |
| `usage` | Account limits |
| `notices` | Startup notice with Dismiss, otherwise collapsed |

Use either `sidebar` or any subset of `machines`, `workspaces` and `agents`.
Each list scrolls independently. Empty usage and groups with no visible
children collapse along with their gaps. Startup notices default to an
overlay. Disconnects, login, restart and errors stay outside Lua control.
If panes would get less than 160 by 84, the grid takes the whole window.

## Presentation

Set `style` on the root table only. These options affect the native chrome.
They cannot change terminal cells, fonts in panes, key bindings or prompts.

- Set `chrome`, `text`, `muted`, `selected`, `hover`, `accent`, `idle`,
  `working` and `blocked` to RGB strings like `"#98ddbf"`. Accent defaults
  to the machine colour. Usage bars share the idle and blocked colours.
- `font` and `small` set normal and secondary text sizes from 9 to 28
  logical pixels (defaults 14 and 12). Allow room in fixed slots.
- Navigation row `padding` above and below and `spacing` between rows
  each take 0 to 24 pixels (defaults 5 and 2).
- `usage` is `"list"` by default. Use `"strip"` to arrange accounts across
  the window. Scroll for overflow.

Try these complete scripts in the source tree under `examples/layout/`.

- `right.lua` moves navigation to the right with agents above workspaces
  and puts tabs below the grid. Below 700 pixels only grid and tabs remain.
- `compact.lua` uses tight rows, no workspace list, a status line and a
  panes-only view on narrow or short windows.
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
