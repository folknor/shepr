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

## Landing state

Session source integrated on 84d2fdc1 in `target/MASTER-SESSION`. The
session diff is relative to that detached HEAD. The next change is
`.reports/gui/MASTER-SESSION/usage-final.patch`. Apply it excluding this
handoff, then append its Account limits section. Earlier isolated
checks passed 4262 and 4264 tests. Shared checks failed on concurrent
edits. The orchestrator switched to isolated checks and private indexes.
`MASTER-CHAT` already landed the single conversation and effort tooltip.
Preserve `WINDOW-KEYS` command dispatch and the accessible labels added
in parallel when merging. The original private copy and exported patches
can go once both commits land.

## Left

Land session, then the account snapshot from the issuing window. Only
the window knows the merged labels across hosts. Use its read-only
sidebar view, with a warning at 10% left and no extra provider request.
