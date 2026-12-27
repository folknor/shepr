# `AGY-LOGIN`

The server's agy worker now chooses between two paths. The selected file
still gets the private home, marker and file storage settings. Only a
missing file permits desktop lookup. A file read failure gives no answer.
The desktop path uses the real home and a clean environment without SSH
markers or storage overrides. Both run only agy usage --json, with updates
disabled, null input, a private working directory, temporary files and log.

On each desktop attempt, use the effective user's /run/user/UID/bus.
Ignore inherited addresses that may predate a logout. Ask busctl for just
the default collection's Locked property without starting a service.
A missing service, bus, default alias, busctl or xdg-dbus-proxy means the
desktop login is unreachable. Do not try an unfiltered connection.
The lock check alone would race a relock. Give agy an xdg-dbus-proxy
connection allowing Secret Service lookup and renewal but excluding the
Prompt interface and desktop portals. No display variables, and `BROWSER`
points at false. Check the lock again on CLI failure. This assumes a
Secret Service implementation that uses the standard prompt protocol.

Only the fresh log's unambiguous applyAuthResult email provides a digest
for merging, even for files. Quota JSON alone never identifies a login.
The worker runs on attached-client ticks only, at most once per five
minutes including failures and switches. A file change clears old results
on the next tick. A desktop switch is observable only at the next query.

## Verification

Stand-ins cover private file writes, selection changes, desktop environment,
a changed and a missing identity, conflicting log evidence, four full
buckets without reset times, missing agy, unavailable bus, locked collection,
signed out and an older CLI. No live lock, sign-out, account change, token
renewal, multi-host merge or client session was attempted.

On plantasjen over SSH the filtered query returned both groups and one
usable identity marker per run. File metadata changed for
conversation_summaries.db and onboarding.json. The CLI can maintain its
ordinary state even on usage. No conversation was requested. Did not
inspect database contents or confirm whether list entries changed.

The Rust harness linked shepr-usage, started Probe over SSH and required
a digest. Gemini and Claude and GPT each returned weekly and 5h at 100%.
Only Gemini had reset times. Build for x86-64-v3 on bygg as the GUI
preview does. Its native target faults on plantasjen. Removed both
harness directories. No staged trial, owner window or sync involved.

## Client wording

The server maps Locked and Unreachable to separate protocol health
states. Only agy's own sign-in diagnostic maps to LoggedOut. The TUI
summary and GUI per-host details use the shared messages "keyring locked"
and "keyring unreachable". The compact GUI badge still says "No limits".
The server logs failures without CLI output.

A disposable Rust harness compiled the protocol types and the server's
unavailable reading constructor with the TUI summary and GUI explanation
functions extracted from this checkout. Both produced both exact strings.
This checked the text paths without opening either client. Removed the
harness. The earlier gate failures came from a nested preview source
copy that has since been moved.
