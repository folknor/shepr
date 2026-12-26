# Sidebar clarity

## Workspace selection

Only repeated names on the same machine get the public ID first so it
survives clipping. IDs belong to the running server. The left sidebar
number remains the reorderable keyboard position. For different stored
directories skip the common suffix and show the next component. This
can still be shared by part of a group. Hover shows the full directory.
The ID works even for two copies of the same project, branch and agent.
Use the same stored path as drive list. The new workspace seed follows
the focused pane and can change under you.

Agent type is a separate hint, mixed for different agents. Keep state
in the dot and branch in sidebar details. Neither selects the label.
Drive list already has the ID, name, directory, pane IDs, agent and state
in workspace order. Master's prompt now explains the displayed IDs,
the distinction from order and when to ask. This is model judgment.

## Usage

Keep the merged client account set. Current percentages stay in the
Lua usage widget, including zero. Click for per-host messages, next
steps, reset times and bars. Ctrl+Shift+Y also works without that widget.
The TUI has no presentation changes.

The logged counts describe worker accounts and the subset holding a
measurement. They exclude the separate agy probe and are not a count
of current readings. An external token from hrafnar has no verified
account binding. The worker creates an unresolved account and queries
usage directly, skipping profile. HTTP 401 and 403 both become
TokenRefused. A token can allow inference without limits access, for
example without user:profile. A failed helper command is different and
can stop a launch. The counts alone prove neither cause nor provider.
See the synthetic external_claude test in shepr-usage.

## Comparisons

- herdr-app (Apache-2.0), defaults/mods/tabs and workspace-status,
  preserves manual names and separates branch status. Following live
  terminal titles would make these tabs move while work runs.
- sheprd (Apache-2.0), RowText and ProvidersUsageView, suppresses
  duplicate text and opens a short provider summary into details.
- t3code (MIT), UsageLimits.tsx, pairs short remaining percentages
  with reset information on demand. Use that split with keyboard and
  mouse access. No source or assets copied.

## Checks on bygg

Pictures are under `.reports/gui/SIDEBAR-CLARITY/`. See preview.png
and fullscreen.png for Bash and Nano. normal.png and narrow.png show
the same directory twice at 1120 by 700 and 600 by 540 with an expired
login and two missing files. The paths/ run has a/shepr and b/shepr,
a synthetic inference-only file, missing Codex and a stand-in agy
reporting Gemini 5h at 51 percent. See paths/keyboard.png for the
missing permission and paths/narrow-detail.png for the meter.

Used the preview script's private Xvfb, server and capture helpers with
matching debug siblings. Tried the keyboard workspace positions, tab
and sidebar clicks, opening an account by mouse and shortcut, switching
with Down, typing with details open and closing by mouse and Escape.
Applied strip, right and compact live. hidden.png shows keyboard
access in compact. A private TUI in a PTY still showed the full missing
and expired login text. See tui.log.

On the first narrow pass a selected tab could be partially offscreen
after resizing. Reveal it again on width changes and when the number
of wider labels through the selection changes. Long titles can still
clip. The stable ID comes first. Usage scrolls if the allocated slot
cannot fit every row. The normal default reserves 154 pixels, down
from 186. There is no advance expiry timestamp on the client wire.

Master used a stand-in Claude process checking the system prompt and
the actual local list, then returning a clarification with the two IDs.
See master.png. No live model judgment, speech, real login, provider
request, remote host, owner desktop, staged trial change or sync.
