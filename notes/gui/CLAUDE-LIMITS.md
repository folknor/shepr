# Claude limits

## Which source wins

The deciding fact is the login selected before exec. Inherited OAuth and
the hrafnar command both mean external OAuth. Neither gets an HTTP probe.
This deliberately also skips any external token that could read usage.
The supplied plantasjen observation of throttling came from the displayed
message. There was no captured HTTP response. A 429 by itself cannot tell
us what the login supports. A saved login still gets the old profile and
usage path with the shepr User-Agent and temporary 429 backoff. Failed
requests log usage.request with endpoint, class and HTTP status if known.
No provider body or credential identifier belongs there.

The worker keeps only the generation for external OAuth. The private
Master launcher prefixes its local pipe with the digest of the exact
external credential it selected, or zeroes for other logins. Master
consumes this before stream-json. A warm child can be older than the
meter's current login. Never rerun the helper to attribute a reply.
The client never sees that digest. Compare only with a usable unresolved
external generation on this server. A helper producing a different token
every time may never match. A verified account still merges by principal
and organization across hosts. Two unknowns cannot safely be identified
as one account, even if the owner knows they are the same.

The server remembers a bounded set of recent window updates in memory
across Master turns and client detach. Updates can beat credential
discovery. Restart clears them. The next usage projection (normally
within ten seconds) shows matching figures and drops elapsed ones.
The worker log's measured count excludes these events. Display ages
come from the reporting server, separately per window. No synthetic
zero for an absent window.

## Sources

Compared t3code (MIT), apps/server/src/provider/claudeUsageLimits.ts
and ClaudeProvider.ts. Used the distinction between normalized stream
fractions and 0 to 100 query percentages and the per-window update
idea. Independent Rust implementation. Prefer the recorded unifiedWindows
entry and fall back to the named top-level window. Only five_hour and
seven_day with a valid fraction and future reset within the window count.
No new SDK, query, prompt or transcript scan. The supplied get_usage
result had no limits for this login.

The [Claude status line](https://code.claude.com/docs/en/statusline)
can receive optional used_percentage and resets_at per subscription
window. Whether this external login receives them is unverified. The
[hook reference](https://code.claude.com/docs/en/hooks) documents
StopFailure errors but no matching pair of window figures. Ordinary
interactive panes do not expose Master's stream. Covering them via the
status line would need owner opt-in to forward from that command, a
local receiver and a trusted binding to the specific pane launch and
credential. It would run on status updates and would still miss panes
without the integration. No changes to status lines, hooks or settings.

## Checks

Used the preview script's private server and Xvfb helpers on bygg with a
disposable home, noninteractive Bash sample and Nano. A stand-in helper
and Claude process exercised the private launcher, replay, result and
weekly-only event. Saw the transition from waiting to 7d 8% left. The
preview build added a simulated normal account and a second view with
the clock advanced by 190 minutes. Inspected the sidebar and details
in `.reports/gui/CLAUDE-LIMITS/` including preview.png, fullscreen.png,
waiting.png, fresh.png and aged.png. No preview fixtures in production.

Tests cover stream parsing, generation isolation, partial updates,
independent expiry, TUI rows, external HTTP suppression and saved-login
429 recovery with a fake transport. No real provider, account, owner
desktop, staged trial, sync or remote test. No live HTTP log capture.
The decision against spending usage to refresh the meter is recorded
in AGENTS.md and beside rate_limit_event.
