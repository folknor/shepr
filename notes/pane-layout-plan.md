# Pane layout plan

Status: discussed, not started.

## End state

What you can do with a layout depends on what is on screen, not on the order
the splits were made in.

This is for the window. The TUI is a rarely used backup: it changes only where
it happens to share the code.

## The problem

The layout is a binary tree, and a split replaces one pane with a pair. The
same picture can therefore be two different trees:

```
rows first                 columns first
+-----+-----+              +-----+-----+
|  A  |  D  |              |  A  |  D  |
+-----+-----+              +-----+-----+
|  B  |  E  |              |  B  |  E  |
+-----+-----+              +-----+-----+
|  C  |  F  |              |  C  |  F  |
+-----+-----+              +-----+-----+
2 full-width horizontals   1 full-height vertical
3 separate verticals       4 separate horizontals
```

- Dragging a border moves a whole line in one grid and one segment in the
  other, and nothing on screen tells them apart.
- From a stack of A, B and C there is no way to open D beside all three. The
  stack has to be rebuilt after splitting right first.
- Swapping panes trades their contents but never changes the shape.

## What we want

### 1. Linked borders

- Border segments that line up and touch end to end drag as one.
- Links come from position alone. Segments that line up by accident link too.
- The set that moves is fixed when the drag starts. A border dragged past
  another does not pick it up.
- A modifier moves only the one segment.
- Hovering highlights every segment that would move.
- A dragged border snaps when it is within a cell or so of lining up with a
  neighbour, since off by one looks aligned but is not linked.

### 2. Splitting the whole workspace

- Two more entries in the pane menu: "Split right, full height" and "Split
  down, full width".
- They wrap the whole layout in a new split, whichever pane was clicked. The
  existing panes keep their proportions.
- Every existing pane ends up one level deeper, so refuse it when that would
  pass the maximum split depth.
- Splitting beside only part of a nested layout is left out until missed.

### 3. Dragging panes

- Hold a modifier and drag a pane onto another.
- Dropped in the middle of a pane: the two swap.
- Dropped near an edge of a pane: it is inserted on that side.
- Dropped at an edge of the workspace: it takes the full height or width.
- A preview shows where it will land. Esc cancels.
- Holding the modifier outlines the pane under the cursor. None of these clicks
  reach the program in the pane.

Swapping two panes by id already exists on the server. Inserting at an edge
does not.

## Staying as it is

- The tree. All of the above sits on top of it.
- Closing a pane gives its space to its sibling in the tree, so split order
  still shows there. Dragging a pane is the remedy.

## Left out

- Collapsing or hiding panes.
- A sidebar button for swapping: dragging covers it.

## Open

- Every key and modifier here, including the ones for dragging a pane and for
  moving a single segment. The window's current keys are uncomfortable, the
  swap chord most of all, and need a rethink as a whole.
