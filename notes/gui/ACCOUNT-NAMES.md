# Account names

Both clients use the complete label from the merged client account set.
One account of a provider gets its provider name alone. For several, pick
the reporting machine with the fewest accounts of that provider, then the
alphabetically first. This leaves a machine with two logins free to name
its local-only account when another machine shares the other login.
The winning sample and the order of connection make no difference.
The window's details still list all machines and their health. In the TUI
a separate failure row adds @ and the affected machine.

Where machine names alone coincide, use short plant names as tags.
A verified identity chooses a starting word. Resolve collisions in a
fixed order, reserving literal names first and giving verified accounts
priority. A tag can change if its competing logins change. The wire gives
no stable identifier for two unresolved logins on the same machine.
These rows stay separate but tags cannot track those logins across a
reorder. The existing single pending check per provider and machine
still applies during discovery. No label participates in merging.

## Checks on bygg

Pictures are under `.reports/gui/ACCOUNT-NAMES/`. The private preview
copy feeds synthetic host snapshots into the real merge function.
No owner accounts, live providers, remote machines, desktop, staged
trial or sync involved.

Inspected preview.png and fullscreen.png (Bash and Nano) and rows.png
(the sidebar crops). The fleet, pair, shared and solo images each have
a normal 1120x700 and a narrow 600x540 version. The first narrow pass
clipped the tags on Claude plantasjen. Small bold headings and wrapping
the notice separately keep both tags readable in the second pass.
Ctrl+Shift+Y and Down showed two hosts for Claude bygg in details.png
and all three for Codex in codex.png. Very long machine names can
still clip, especially in a narrow terminal.

Client tests cover membership, login changes, order, literal names that
collide with tags, separate unknowns, TUI headers and failure rows.
Used composed terminal frames, no interactive TUI. Reconnects and login
changes were simulated with successive input sets. No live SSH or
Wayland checks. The open details card still follows a list position, so
if accounts reorder it can show another account while open.

Keep disposable source copies under a target directory. The text
lint for structured logging picked up the nested vendor directory even
under .reports. The screenshots and preview helpers remain.
