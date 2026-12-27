# Master chat

One server conversation, one job, one draft per window. The id comes
from the server and binds decisions, speech and private output paths.
The old events.jsonl stays untouched. Finish old deploys before switching
builds as the new conversation.jsonl has no record of an old supervisor.
Event times are optional Unix seconds in page order.

`MASTER-SESSION` owns session changes, the command and model context.
`WINDOW-TOP` owns the workspace row. The old chat controls are gone.

Inspected Bash, Nano and a stand-in reply in Xvfb on bygg. Pictures
under `.reports/gui/MASTER-CHAT` stay private.

## Times

Use jiff, already in the dependency graph, for the window's time zone.
Reserve a small line below each dated message. Show the last answer
time on the page and reveal the others on hover. The tooltip includes
the local date, seconds and offset.

## Selection

Sheprd's Apache-2.0 GPUI chat view separates document positions from
shaped text hit testing. Used that approach with event and block
numbers and byte offsets. The mouse uses the current shaped lines.
Clipboard text comes from logical blocks with no layout wrapping.
Herdr-app and tty7 use variants of TextView. No source or assets copied.
The private deploy snapshot is outside the transcript selection.

## Markdown

Keep list and quote depths per block. Use task markers and table cells
from pulldown-cmark. Columns can scroll horizontally. Copy in a code
frame takes the parsed body including its final newline. Web links show
the destination on hover. Other schemes stay inert.

## Effort

Use the actual model and effort reported by the process. On missing
effort, the background poll checks the local server's inherited effort
and user settings path with the existing process environment reader.
Claude Code only loads the user setting source here. Prefer the
environment, then the launch flag, then the saved model setting.
Newer models ignore the top-level user setting. Skip unknowns. The
hover text distinguishes the sources. Managed policy, a provider
fallback and changes between launch and observation can still differ
from inferred values. No Claude prompt was used to test this.

## Verification

The timestamp, selection, Markdown and effort commits used private
source and matching debug siblings while other edits were in progress.
The private gate reached 4255 passes with 10 ignored. Shared attempts
initially saw a key binding visibility error, a voice timing lint and
other preview copies scanned as project files. Keep copies under target.
After the workspace row landed, removed the empty fallback. The caller
in main.rs still passes true. Remove that argument and the unused
parameter together when the window entry point is free.

On bygg, checked two replies, the date tooltip, nested lists, quotes,
tasks, table cells and a long word at 1150 and 545 pixels. Checked a
web destination tooltip and pasted code with indentation and final
newline. Dragged across messages and copied with Ctrl+C and Ctrl+Shift+C.
A selection survived another message, partial output and commitment.
Saved effort low and environment high both appeared with source on hover.
A strict list card accepted typed denial.

In a private headless Gnome Wayland session on plantasjen, used the
compositor's virtual mouse to drag across two stand-in replies and an
owner message. Compared primary and clipboard byte for byte, pasted
into the draft, double-clicked a word and triple-clicked a line.
Inspected the window shots. No browser launch, microphone, real agent,
live deploy, owner desktop or old conversation tested. No claim about
selection spanning unloaded pages or copying a private deploy snapshot.
