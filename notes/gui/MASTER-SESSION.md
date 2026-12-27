# Master session

## Storage and lifetime

Resume by exact Claude session id for every step. The private launcher
still selects the login and prefixes the matching limit generation.
No idle Claude process or speculative login. This costs process startup
and reading the transcript per call. A resident process would save that
and hold the working set, need a separate recovery path after crashes,
and keep its login. With resume the stable prefix can hit the provider
cache across processes. No guarantee after delays, model changes or
system prompt edits. The timer is a warning, never a cache probe.

The native transcript belongs to the Master working directory in Claude
Code's project store. CLAUDE_CONFIG_DIR also changes settings and login
discovery. CLAUDE_CODE_PROJECT_DIR_NAME only renames a project within
that store. Avoid copying, linking or redirecting the login. Native
retention still applies. Shepr stores a private checkpoint in the event
log with the id, last reply time, report and input cursor. It does not
increment the revision. Manual New session moves the policy and input
boundary without renumbering events or private deploy paths.

Only an explicit refused resume triggers one fresh attempt with recent
excerpts and the active order and facts. Tool execution remains outside
Claude. Uncertain calls fail the turn. Restart never replays an action.
A submitted message after expiry is durable. Continue waives the warning
until the next reply. A new order and the choice both check revision.
Expiry itself preserves the revision so a recording can finish normally.

## Sources

Compared t3code's ClaudeAdapter (MIT), sheprd's Claude bridge and
herdr-app's terminal UI. Adopted the live threshold query idea from
t3code and the compact boundary notice also seen in sheprd. Independent
Rust implementation. No code copied. herdr-app delegates agent sessions
to its runtime. The model's full contextWindow is distinct from
autoCompactThreshold. Use the latest assistant input including both
cache counts, never the sum across a session. The SDK summary control
uses the existing stream without a prompt. Unknown is preferable to
a fixed reserve or an assumed 400k threshold.

- [Claude CLI](https://code.claude.com/docs/en/cli-reference)
- [Project directory and login](https://code.claude.com/docs/en/env-vars)
- [Compaction defaults and exceptions](https://code.claude.com/docs/en/model-config#default-auto-compact-thresholds)
- [Context usage summary](https://code.claude.com/docs/en/agent-sdk/typescript#sdkcontrolgetcontextusageresponse)
- [Input accounting](https://code.claude.com/docs/en/statusline#context-window-fields)

## Checks and limits

No real Claude prompt, owner transcript, microphone, desktop, fleet or
sync. In ordinary use check native persistence and cleanup, real resume
errors, replay and session ids, summary support, model aliases and switch,
cache hits, compact boundary timing, and spoken recognition. A different
resume diagnostic may require an explicit New session.

Inspected shepr-gui shot captures on private Xvfb with a stream-json
stand-in. Checked Bash, Nano, 23% of 1M, hover details, compaction,
the refused resume and recap, restart with an aged checkpoint, a held
message, mouse Continue and Ctrl+2 New session. Checked exact ids, call
counts and input deltas in the disposable home. The isolated check passed
4255 tests. Voice completion and expiry during active work use unit tests.

## Account limits

Use the issuing window's existing account projection. This is the same
merged sample and name as the sidebar, with per-host health. Omit the
identity digest. Convert resets and ages on the reporting clock. The
age of a reply window supersedes the sample age. With no window or no
account for a configured host, say unknown. Refresh on a held message's
choice. A long-running order uses its original snapshot, so the warning
can lag a later update. No separate fetch, approval or model turn.
Use the full snapshot on a fresh session, recovery, restart, change or
after observed compaction. Otherwise only advance the previous readings
by the reported elapsed minutes. Low warnings use the sidebar's ten
percent cutoff. Multiple accounts of one provider on a machine can be
candidates. Their labels do not prove which login a launch will use.

Stand-in readings cover merged labels and per-machine failures, unknown
hosts, one old reply window, reset, changed readings, low Claude and an
unaffected Codex order. No provider contacted to verify live numbers.

## Landing and checks

Session landed as 43353dd0 after 4246 tests in the private checkout.
Inspected the two-turn scripts/window.py picture with a compact boundary
and updated context. The menu now shares the new filtered command list.
Restore removed the previous explicit SessionConfig default. Keep the
explicit default for the timer. For a nested build use a short scratch
root such as the main checkout's target/ms for Unix socket tests.
The account changes are the separate commit containing this section.

## Left

Only the real-use checks above. No live account, agent or fleet tests.
