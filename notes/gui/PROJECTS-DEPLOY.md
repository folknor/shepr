# Projects and deploy

Read catalogs at the point of use on each target. Use exact names,
coalesce canonical paths, and refuse conflicts. Programs still works
alone. No per-project settings in shepr. Hrafnar expansion is restricted
to home because expanding arbitrary variables into history risks exposing
secrets. The short host follows the login lookup. Unreadable or invalid
global TOML supplies no login override. A configured helper that fails
still stops the launch.

Cowbell's help and version exit before its gates. Version is a release
counter, no manifest digest. Its JSON run can fetch. Read the checkout
as advisory top-level membership only, including host exclusions and
login root remapping. No nested research, build graph or sync inference.
Only the existing caller preview consults the installed binary.

Deploy uses one compiled manifest at ~/Programs/deploy/deploy.toml.
The gate checks the checkout and publication of deploy itself. Version
alone cannot identify a build. Compare the local list and recognize
the managed dry run. The source workstation matters for config bases
and local directories. Keep it local. A deploy locks the workstation
and project and can provision and change service and Caddy state.
Do not run another command as recovery on a tool error. Check status
and follow deploy's recovery instructions for that attempt.

## Owner decisions

Deploy fetches the configured branch or default branch on the target
during the real run. There is no pin argument or transaction spanning
survey and execution. Recheck the published tip with gh, local Git
state and dry run after approval. Suppress volatile attempt IDs before
comparing plans. Changes after recheck remain possible, as do changes
to the contents of seeded directories. For a strict guarantee add
expected commit and plan support to deploy before relying on Master.
Consider a structured, sanitized status and journal interface there
too. Free text from services and builds is unsafe for model history.
Dotted hostnames are private identifiers. Prefer short SSH aliases.

Restart could be a separate reviewed operation later, respecting the
recovery flag. Release needs its own artifact identity, installer and
attempt evidence. There is no generic rollback command. Keep rollback
and recovery manual, and provisioning inside deploy. Do not infer
permission for force, config pushes, service control or web uploads.

## Checks and remaining work

The server tests use fixture stand-ins with exact operands for deploy,
plus Git and gh doubles. Covered a missing tool, old version, changed
commit, stale and repeated approval, failure, lost connection, success,
status and logs. Catalog tests cover host restriction, aliases, path
conflicts, fallback and broken files. A generated proposal alone cannot
start a deploy. The model still interprets intent and negation. The
server requires both names in a new order and a separate owner decision.
Only the recognized state and progress words in output are retained.
The window can now read a private journal tail separately.

Private Xvfb on this host with disposable home and stand-ins. Inspected
Bash, Nano, the initial card, a second card after a simulated push and
the denial transcript under `.reports/gui/PROJECTS-DEPLOY/`. A stale
GUI build in the first preview showed connection refused. Rebuilt all
siblings and verified matching build identity. No desktop, microphone,
real Claude, deploy, SSH, gh, cowbell or live project configs tested.
The server records the attempt before executing. The detached supervisor
inherits an exclusive file lock through stdin, gives deploy closed input
and sends both streams to the same private file. It atomically publishes
an exit record before releasing the lock. A stopped server drops only
its waiter. The next Master worker observes the same chat and revision.
No process number or command line is evidence. A missing result and free
lock mean unknown. No automatic replay. The owner window reads a bounded
tail directly, outside the model API and Markdown renderer.

The two private root images trip the debris gate. Used temporary exact
local exclusions for the checks. Brokkr also warned of under ten percent
free space on the build filesystem. Removed my private build copies only.

Closed the private GUI during a four-second stand-in run. Reopened to
one approved attempt and a successful answer with filtered tail. See
running.png and reopened.png. Repeated with explicit progress messages
and verified the running message. The window also says Writing while a
progress message streams. The matching fixture test checks the message. Different build identities are
easy to hit during concurrent edits even with successive debug builds.

## Detached execution and private output

Ran two isolated dev server stop trials with the fixture deploy, gh, Git
and model on Xvfb. Local stop warned both times. Reopening during the
run showed running and then failed. Waiting until after completion before
reopening showed failed immediately. Each trial produced one exit file.
Inspected still-running.png, recovered.png, output.png and journal.png.
The private output buttons showed the complete invented messages with
the privacy notice. Verified those messages in the private files and their
absence from events.jsonl. The window shows the last 32 KiB, as plain
text with control characters removed. The files do not expire. Decide
separately if retention needs a limit.

The worker test also leaves a stale record containing a live but unrelated
process number and expects unknown. No actual deployment, installed update,
host reboot or power loss tested. Losing the supervisor itself can leave
the result unknown. One unrelated platform deadline test failed once
during the shared check and passed on rerun without changes.
