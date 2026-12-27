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
