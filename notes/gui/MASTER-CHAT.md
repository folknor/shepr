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
