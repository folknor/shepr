# Lua window layouts

This is the layout evaluator's contract. The GUI preview does not load a
layout file yet. Use `shepr man layout` for the guide matching your build.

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
| `master` | The master's own entry, separate from the machine list |
| `tabs` | Tabs for the selected machine or master |
| `panes` | Active content including its entire pane grid or master view |
| `status` | Window and connection status |
| `usage` | Account limits |
| `notices` | Ordinary notices. Layout errors and recovery must remain accessible independently |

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
