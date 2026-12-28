# Master server defect hunt

Static review only. I traced requests from the shared schema and headless
dispatcher through the worker, history, model stream, admission and child
commands. I followed the drive CLI, catalog, usage and client boundaries where
they affect these results. I did not build, run tests, invoke external tools
under review, or inspect live sessions. File names without a directory below
are under crates/shepr-server/src/app/master/.

## 1. The route snapshot hides speilegg's project registry

High confidence, high impact. docs/drive.md promises target-side hrafnar
resolution, conflict refusal and named profiles. A local start can reach the
wrong checkout.

Routes::pin in routes.rs creates an XDG config tree containing only the
projected shepr client.toml. process::drive gives that XDG_CONFIG_HOME to
the sibling CLI for every operation. The MasterDrive branch in src/cli.rs
goes straight to drive::run. In src/cli/drive.rs both the local row of list
and the local start resolve projects inside that process. Catalog::local in
crates/shepr-config/src/projects.rs looks for hrafnar/config.toml under the
temporary root. It cannot see the real registry. Catalog::inventory also
skips project profiles when the registry is unknown.

For example, register fern at ~/work/fern on speilegg and leave a different
~/Programs/fern in place. Ordinary drive sees a conflict. Master sees the
Programs directory as available, approves it as a listed project and resolves
it that way again on start. Without a profile the server takes the absolute
path as supplied. A registry-only checkout instead disappears entirely.
The remote receiver resolves its own catalog on the other host.

Pass the validated fleet mapping as part of the private drive request and
use it only for fleet selection. Exercise the real local CLI path with a
conflict, a registry-only project and a profile. The route snapshot tests
only compare the machine mapping.

## 2. Failed project previews can leave automatic sends enabled

High confidence. docs/drive.md requires approval for new sends after the
model sees a project report. A freshness inquiry before a start is explicitly
supported.

Run List, then Project before any send. In src/cli/drive/project.rs a
dry_run error returns a row with an error and no cowbell field. The caller
in src/cli/drive.rs still adds the remote catalog. A timeout in
process::execute also returns a project report without cowbell. Both go
back to Claude. policy::needs_decision recognizes project content solely by
the presence of cowbell. With no other qualifying evidence, a subsequent
routine Start for the listed project runs automatically. This also works
for a new batch. The catalog can include project-authored profile comments.

Base the decision on the typed Project operation whose result went to the
model. Preserve the existing exemption for completing a plan already frozen
before preflight. Test the whole Service::complete path with an unsuccessful
preview. The existing policy tests exercise the cowbell-present case or call
check directly, bypassing needs_decision.

## 3. A second failure during resume recovery can replay old orders as new input

High confidence in the input sequence. I cannot predict Claude's response.
The schema promises only new events on resume, and docs/drive.md describes
short excerpts plus the active order and reports after explicit refusal.

Start with several completed exchanges in a small session. On the next
order let Claude explicitly refuse resume. Service::complete advances
Recovered. Thread::push in history.rs resets the entire Session, including
cursor, to zero. model_input in mod.rs correctly makes a bounded recap
while Recovered is last. Now let that fresh call fail, for example because
Claude exits unsuccessfully. No checkpoint replaces the zero cursor.
Restarting between Recovered and completion has the same effect.

On the next Say, Recovered is no longer last. The normal count covers the
whole retained session context. model_input emits earlier Owner rows as
ordinary orders together with their tool evidence, even attaching today's
machines and readings to those earlier owners. This includes orders that
were already completed. The explicit NewSession boundary still limits the
range. There is no claim here that a drive command is deterministically
executed twice.

Persist a recovery state or a safe input boundary independent of Claude's
session id. After a failed recovery, send prior material only as background
and keep the failed turn distinct from the next live order.

## 4. Ambiguous resume errors trigger automatic recovery

High confidence in classification, uncertain frequency with the installed
Claude version. docs/drive.md says an ambiguous failure stops the turn.

process::refused searches for substrings including "failed to resume" and
"unable to resume". exchange accepts a match anywhere in stderr on nonzero
exit. response also accepts a match in result errors. With an existing id
and no replay, a diagnostic such as "Failed to resume: temporary I/O error"
therefore causes Service::complete to discard the session and call Claude
again. It says nothing definitive about whether that conversation still
exists. The refusal flag is even set before response checks the error
row's session id, so an id mismatch need not stop recovery.

Require an unambiguous missing-session response for the requested session.
Keep unrelated diagnostics, conflicting identity and transport or storage
failures on the fault path.

## 5. A held order loses the issuing client's readings

High confidence. docs/drive.md assigns the readings to the issuing client.
The clients may have different connected machines and accounts.

In Service::request, Say stores accounts in readings.current but writes
only text to Held. When another client chooses Continue or New session,
the Session branch unconditionally replaces current with that client's
accounts before releasing the text. Reopening history also recovers only
the text. For example, a window can submit an expired order with 7% left
on the requested host, then a phone without that host can release it.
Readings::attach and Readings::warning now see the phone's snapshot, so
the promised warning can disappear. The restart test uses empty vectors
for both commands.

Keep the sanitized snapshot and its sampling time with the held order,
including across restart. Account for elapsed time when releasing it.

## 6. Interrupt and Continue change expiry without a Claude reply

High confidence. docs/config.md defines master_session_ttl_minutes relative
to the last Claude reply.

Service::dispatch sets session.reply to now on every accepted interrupt,
even before the first model poll or during a long drive or deploy wait.
Interrupting a long operation after the TTL therefore gives an old session
a full fresh interval. Interrupting the first order before Claude starts
can later produce a Continue question with no Claude session at all.
Thread::push also clears reply on Continued. Continue without a held
message followed by hours of inactivity never expires again until a
successful reply. The same holds if the released call fails.

Keep the last reply timestamp factual. Represent any permission to continue
separately and define how long an unused choice lasts.

## 7. The model can be offered the same uncertain send again for approval

High confidence in the admission path. This requires another model proposal
and owner approval. I found no automatic second send in this sequence.

The repository says never retry a send with unknown delivery. In mod.rs
Service::complete stops on an unconfirmed receipt only while more frozen
orders remain. For a single or final start, an unknown wait goes back to
Claude, which can propose an orders array containing the identical start
and another start. Service::complete sets turn.orders before calling
policy::check. The batch flag exempts every Start from same_attempt,
including repeats from an earlier model call. needs_decision requires a
card, but approving it launches the duplicate in the same turn. This is
different from two identical starts requested together in one original
batch, which the tests deliberately support.

There is a related mismatch for Prompt. same_attempt compares the full
action before filling the offer, directory and agent. A normal model
proposal omits those fields and so differs from its own previous enriched
attempt. A later read with a fresh offer can let the same task reach a
second card.

Track attempt identity separately from preflight data and give frozen sends
an originating plan and position. Reject retries of uncertain sends across
plans while allowing separate positions within the original plan.

## 8. Deploy approval can display a parent repository's HEAD

High confidence for the Git behavior, conditional on a successful survey.
docs/drive.md identifies the value as the local project HEAD.

deploy::inspect checks Catalog::resolve(...).is_some(), then tree runs
git status --porcelain=v2 --branch in ~/Programs/PROJECT. Resolution checks
path agreement but does not establish a repository root. If Programs is a
Git checkout and PROJECT is an ordinary subdirectory left after a partial
checkout, Git walks up to Programs. tree accepts that HEAD, dirty state and
upstream count. The second check repeats the same mistake. The card can
thus show a plausible unrelated commit for a missing project checkout.
I did not verify whether a particular installed deploy rejects this layout
before returning its dry run.

Verify the worktree root against the resolved project directory, allowing
equivalent symlinks. Report unknown when the checkout cannot be established.

## 9. Deploy outcome and progress can contradict the evidence

High confidence for these input strings. I did not sample live deploy logs.
AGENTS.md requires missing evidence to stay unknown. deploy.rs itself tests
that "did not report completion" with exit 1 means unknown.

* With exit 1 and "Connection lost" followed by "Build failed", outcome
  returns unknown, as the existing test requires for the opposite order.
  Insert 129 KiB of ordinary build output between those lines and observe
  reads only the final 128 KiB. The surviving "Build failed" alone decides
  failed. There is no indication to outcome that evidence was truncated.
  This part depends on the order and volume of tool output.
* Independently, tail matches arbitrary substrings and drops negations.
  A journal line "not ready" becomes "ready", "not running" becomes
  "running", and "no deploy.lock is held" becomes "deploy.lock is held".
  The resulting text is shown to the owner and reaches the next model
  input as an Answer. The originals are private. These are misleading
  summaries even when the query exit code is correct.

Use structured terminal evidence or retain unknown on incomplete output.
For shared status, recognize complete known records and omit ambiguous
free text. Keep the raw lines private.

## 10. Dropping a worker request can strand a fleet reply

High confidence in the lost response. Client-visible duration depends on
the client's timeout. The headless endpoint contract calls for an answer
to each request.

In mod.rs, serve exits on a history I/O error in complete or dispatch.
Already queued requests are dropped along with their callbacks. The same
can happen on worker runtime creation failure. In
crates/shepr-server/src/server/headless/master.rs, master_query returns
from its spawned task without queuing anything when answer.await is
cancelled. The fleet connection can remain up and later commands can get
immediate unavailable errors, while the earlier commands receive no reply.
Return an explicit unavailable result with uncertain delivery semantics
for a cancelled callback. A storage error may occur after a durable write.

## Other contract discrepancies

* High confidence. docs/drive.md says unsent orders expire on restart.
  Held is idle, so History::open retains it. The test
  expiry_holds_an_order_across_restart_and_releases_it_once explicitly
  requires that behavior. Clarify the distinction between a submitted held
  message and unexecuted items of an in-memory batch in the guide.
* High confidence. The Publish variant in crates/shepr-api/src/schema/master.rs
  says "Never a model input." model_input skips Held, Continued, Compacted
  and Recovered but serializes both Approval and Running with Publish,
  including the internal binding. A preview followed by denial and another
  Say is enough. The model checkpoint predates the preview. I found no
  raw script in this path and policy rejects a model-proposed Publish.
  If the intent is only to forbid model construction, correct the comment.
* High confidence. The same schema says an interrupted turn ends with a
  fault on reopen. Running Publish is explicitly exempt and resume_deploy
  observes the attempt instead. Document that important exception. Also,
  docs/config.md lists toggle_speech and toggle_speech_master twice in
  adjacent rows with different capitalization and wording.

## Areas with no additional finding

I found no separate defect in the short-host ownership check, ordinary
stale decision rejection, exclusion of pre-NewSession history, exact
machine/pane/submission comparison for releasing a frozen batch, bz write
approval and one-change accounting, or the Claude launcher's helper
selection. I found no path that launches a deploy again during recovery.
I reviewed the detached lock and exit protocol statically. I did not
verify actual bz option semantics, Claude stream versions, installed deploy
output, filesystem crash behavior or client rendering.
