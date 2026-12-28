# Findings: the Master server, its policy, journal and deploys

1. An entry is removed entirely when completely resolved. No historical record
   stays here.
2. Stable IDs never change and are never reused; removal leaves a gap.
3. An entry adjudicated against, verified incorrect, or whose outcome is that no
   action is taken owes comments at the code sites it names - and, where the
   claim touches a documented contract, the relevant `reference/` or `docs/`
   page - before the entry is removed, so the finding is not hunted again.
4. Once all findings are resolved, the file gets deleted.
5. Finding IDs are never written into the code or other documents. They are
   stable only until this document is drained; the next hunt writes new ones,
   and they are never deduplicated through git history. Carry the context
   inline instead.

Entries with a defect hunt account come first. The order carries no other
meaning, and nothing here has been verified. Accounts are the hunters' own
words; where several describe one mechanism, each is kept. Every report has its
own path shorthand, listed at the end.

## MST-001 - The pinned route snapshot hides the host's project registry

**Defect hunt, master-server.**

*The route snapshot hides speilegg's project registry*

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

**Defect hunt, drive-api.**

*Master can start in a checkout that direct drive refuses*

High impact, high confidence. The cause is outside the CLI, in the environment passed across the Master to CLI boundary.

`docs/drive.md` requires the target's hrafnar registry to participate in project resolution, conflicts to block starts and project profiles to be checked against global profiles. In `crates/shepr-server/src/app/master/process.rs`, `drive` calls `Routes::pin` for every sibling CLI invocation. In `app/master/routes.rs`, that function writes just a private shepr client config and sets the child's entire `XDG_CONFIG_HOME` to the temporary directory. In `src/cli/drive.rs`, local lists call `Catalog::inventory` and starts call `project_path`. Both reach `Catalog::local` in `crates/shepr-config/src/projects.rs`, which resolves hrafnar under that same XDG directory. The real registry is invisible.

On speilegg, let `~/Programs/oak` exist and register oak as a different directory in the real hrafnar host table. Ordinary drive finds the conflict. Master's local list sees only Programs, lists oak as available and reports hrafnar unknown. Its unprofiled start resolves the same way. The server takes the absolute path without another catalog check and starts there. A hrafnar-only project instead disappears. Even for an uncontested Programs directory, `inventory` suppresses the project's profile map when hrafnar is unknown, so Master cannot select local profiles. The remote receiver reads its own host environment.

Pin the validated fleet mapping as part of the private invocation, independently of the XDG root. Exercise the actual pinned sibling environment with a conflicting checkout, a registry-only project and a named profile. The route tests check which labels survive. The profile tests cover other parts of the path.

**Hygiene hunt, master-server.**

* routes.rs Routes::pin changes XDG_CONFIG_HOME for the entire sibling command. It populates only the projected client.toml. src/cli/drive.rs local uses Catalog::inventory for list and project_path uses Catalog::local for start. Both read hrafnar/config.toml under that substituted root in crates/shepr-config/src/projects.rs. Local Master loses the registry, host-only projects and profiles, even when ordinary local drive sees them. Worse, a hrafnar path conflicting with an existing Programs directory disappears from conflict detection. An unprofiled start can use that directory. Remote receiver resolution is on the remote host. Local subprocesses such as cowbell also inherit the substitution, though I did not verify which settings they use. Pass validated routes in the private stdin request, independent of the real config root. Check an isolated local list and start against ordinary drive with a registry-only project, a profile and a conflict. routes.rs tests currently check labels only.

**Design hunt, master-server.**

*Pinning the route changes local project resolution*

High confidence. routes.rs current reads the validated client config, drops MachineLabel and SshTarget into String pairs and Routes::pin writes a temporary client.toml with an invented palette. process.rs drive sets up this snapshot for every call. The child gets XDG_CONFIG_HOME pointing at a directory containing only that shepr configuration.

Trace the local case through src/cli.rs CliCommand::MasterDrive, src/cli/drive.rs run, local, Action::method and project_path. The same child calls Catalog::inventory for list and Catalog::local for start. In crates/shepr-config/src/projects.rs, Catalog::local uses shepr_core::env::xdg_config_home_with, and Catalog::hrafnar reads hrafnar/config.toml underneath it. This child cannot see the real registry. Catalog::inventory also skips local profile enrichment when hrafnar is unknown.

Consequences on speilegg include losing registry-only projects and profiles. Worse, if hrafnar names a different directory for a project also present under Programs, Catalog::add normally marks the conflict unresolved. With that input missing, the Programs directory can look unambiguous. For an unprofiled start app/drive.rs App::drive_start checks that the received path is absolute and launches there. It does not reconstruct the conflicting catalog. This is a possible wrong-directory launch. The remote receiver has its own environment. I did not find evidence that the same override reaches its catalog.

Keep the full validated mapping comparison before dispatch, the SSH alias refusal set, the special veto for cowbell and independent validation in the sibling. Pass a narrow fleet value on the private pipe. Use the existing config label and SSH target types internally and make one filtered iterator supply both model labels and child routes. Leave the real config environment in place for project resolution. The route test unchanged_label_cannot_be_reassigned proves the projection can be reopened. Add a test through local inventory and start resolution with a registry-only name and a conflicting Programs name under the pinned route. names_remote_profile_order constructs its catalog before the child boundary and cannot catch this.

## MST-002 - A failed project preview leaves automatic sends enabled

**Defect hunt, master-server.**

*Failed project previews can leave automatic sends enabled*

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

**Hygiene hunt, master-server.**

* policy::needs_decision infers what the model saw from field names. It detects cowbell, but process::execute Project creates timeout/error reports without cowbell, and src/cli/drive/project.rs preview omits it on dry_run error even when the CLI adds catalog. A subsequent routine send after just that report can remain automatic, contrary to docs/drive.md's project-report rule. Classify exposure by the producing action at handoff, including failed reports, and keep server-only preflight distinct. Test timeout, failure with catalog, successful preview and a frozen plan.

**Design hunt, master-server.**

- Which data has the model seen? policy::needs_decision guesses from bz, last_reply, cowbell, source and status keys, plus prior sends. process::drive removes last_reply and offer on Show, process::layout invents status except on successful inspect, bz::execute invents bz, and src/cli/drive/project.rs preview attaches cowbell only on some paths. A change of field name can silently change automatic send permission. Record the kind of evidence provided to the model at model_input, with an exhaustive rule per report kind. Preserve the distinction between a frozen proposal undergoing automatic preflight and a new proposal after seeing a report.

## MST-003 - A second failure during resume recovery feeds old orders back as new input

**Defect hunt, master-server.**

*A second failure during resume recovery can replay old orders as new input*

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

**Hygiene hunt, master-server.**

* History::open repairs a Working tail with Fault except for Publish. It does not advance the model cursor past an interrupted order. For example, crash after Owner before the first checkpoint, reopen, then submit another order. model_input sends the old Owner, restart Fault and new Owner as new input. A failed exchange before checkpoint can do the same. Both owners get today's labels and extra readings. Explicit interrupt already advances the cursor to avoid sending the stopped order. Make abandoned turns explicit background or omit them on the next call, and test captured model input after each failure. I found no automatic execution of the old Running row. The prompt tells Claude to ignore interrupted work.

## MST-004 - Ambiguous resume errors trigger automatic recovery

**Defect hunt, master-server.**

*Ambiguous resume errors trigger automatic recovery*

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

**Hygiene hunt, master-server.**

* process::refused matches English substrings in stderr and unsuccessful result data. An unrelated 'session not found' before replay can cause recovery. Localized or changed errors stop instead. response accepts nonempty session ids of any shape and reuses them as --resume arguments. Require provider-specific refusal evidence and validate the id as an opaque argv-safe value. Preserve the exact replay and model session checks. Test misleading stderr, translated errors, option-like ids and shared stream fixtures. The control request id shepr-context occurs in request and response code, and a failed optional write is discarded. Use one constant and represent an unavailable summary explicitly. I did not probe a real Claude installation.

## MST-005 - A held order loses the submitting client's readings

**Defect hunt, master-server.**

*A held order loses the issuing client's readings*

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

**Defect hunt, usage.**

*A session choice can replace the submitting client's readings*

High confidence in the substitution. docs/drive.md says an order carries its issuing client's snapshot. In crates/shepr-server/src/app/master/mod.rs, Command::Say sets readings.current and records Held when a session choice is needed. Held retains the text. Command::Session unconditionally replaces readings.current before turning that held text into Owner. The native client supplies its current display in shepr-gui/src/master/mod.rs and the web service supplies its own watch value in shepr-web/src/main.rs.

Submit on a desktop that sees a low account, then choose Continue on a phone whose fleet has not attached yet. The order now reaches the model with the phone's empty list and loses the warning. A held order is also recoverable from history without its original readings. Bind the submission snapshot to the held order, including through recovery, or explicitly change the contract if the choosing client's view is intended to win.

## MST-006 - Interrupt and Continue change session expiry without a Claude reply

**Defect hunt, master-server.**

*Interrupt and Continue change expiry without a Claude reply*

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

**Hygiene hunt, master-server.**

* docs/drive.md and default-server.toml describe time since the last reply. dispatch writes session.reply = now on any successful interrupt, even when cancelling an unpolled call or abandoning a deploy observation with no Claude reply. Continued clears reply even without a held order. A choice followed by prolonged inactivity therefore has no timer until the next reply. Define which activity renews or consumes the TTL, use one event reducer and test the two cases. Held remains actionable even at TTL zero, which is appropriate for an already submitted order.

## MST-007 - An uncertain send can be offered for approval again

**Defect hunt, master-server.**

*The model can be offered the same uncertain send again for approval*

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

**Hygiene hunt, master-server.**

* policy::same_attempt special-cases Start, ignoring show, profile and resolved. Prompt uses full equality before replacing model fields. A repeated bare prompt with empty defaults usually differs from the prior checked prompt with an offer and directory. A new batch exempts every Start from the duplicate comparison even across earlier calls in the turn. needs_decision can still demand approval and drive rechecks offers. These mechanisms do not implement a consistent retry identity. Define a logical send key before enrichment and distinguish repeated entries frozen together from a later proposal after unknown delivery. Test both with and without changed metadata.

**Design hunt, master-server.**

*Repetition is currently a property of representation*

High confidence on the comparisons, more limited on practical retries. policy::same_attempt excludes show, profile and resolved for Start, but compares the entire Prompt. It runs before the new prompt gets its observed agent, directory and offer. A normal second proposal with default fields compares unequal to its enriched predecessor even with identical machine, pane and text. Conversely starts with different named profiles can compare equal. The batch exemption uses turn.orders.is_some(), which includes an empty remaining vector and a newly proposed batch later in the same turn. It does not identify the batch in which an earlier start occurred.

For example, a single start with a lost report and no submission produces no implicit wait and can return to the model. A new multi-start response can include the same start. needs_decision requires review, but the batch exemption can let the repeat reach review where an identical standalone start would be refused. This is not an automatic resend. Single-use offers also protect prompts independently. Define an attempt key from intended destination and task before enrichment, specify profile identity explicitly, and give each frozen batch its own identity and ordinal. Permit intentionally identical starts within that batch (only_frozen_batch_runs_after_receipts exercises this). Do not extend the exception to an earlier uncertain delivery. Test an ambiguous single send followed by a new batch and a prompt before and after enrichment.

## MST-008 - A deploy card can show a parent repository's HEAD

**Defect hunt, master-server.**

*Deploy approval can display a parent repository's HEAD*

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

**Hygiene hunt, master-server.**

* tree runs git status in the project directory with inherited GIT_DIR, GIT_WORK_TREE, GIT_INDEX_FILE and related overrides. crates/shepr-git/src/runner.rs explicitly removes them. Git can also discover a parent checkout in a plain project directory. The card can describe the wrong HEAD. Reuse a shared Git environment policy and verify the worktree root. Test an unrelated inherited repo and a non-repository subdirectory of another tree. Also specify the untracked policy. User status configuration can hide untracked files. The card compares only HEAD, clean/dirty and a cached behind count, so two different dirty trees with those facts equal pass the recheck. Document exactly what is bound or include the intended content identity. Test a change between two dirty states.

## MST-009 - Deploy outcome and progress can contradict the evidence

**Defect hunt, master-server.**

*Deploy outcome and progress can contradict the evidence*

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

**Hygiene hunt, master-server.**

* deploy::outcome reads only the last MASTER_OUTPUT bytes via observe and shepr_paths::deploy_tail for the live result. Exit 2 is always failed. Exit 1 plus 'build failed' and no retained uncertainty word is failed, so an earlier lost connection outside the suffix can change unknown to failed. An unrelated 'ssh' can make an otherwise definite failure unknown. The existing incomplete_attempts_and_filtered_output test only covers cues retained together. Classify from a documented exit contract or a structured terminal record. Keep ambiguous evidence unknown. Test truncation, signals, code 2 with uncertain text and noisy logs. External code meanings were not verified.
* tail still extracts arbitrary matching substrings, seven or forty hex characters, time-shaped strings and original-cased allowlisted words from private output. Negation is lost, so 'not ready' can become 'ready'. An unrelated journal line resembling a deployment marker can become a commit claim. No raw log dump found, but these extracts enter Answer and later model_input. Prefer canonical typed progress generated by the supervisor, keep journal summaries clearly separate from confirmed state, and test private markers, misleading lines and redaction. tail collects every match before retaining 20. inspect Logs writes already truncated, lossy stdout then stderr, losing interleaving and potentially the actual last lines shown by the GUI. Capture a bounded ordered private stream in the attempt directory and use a ring for public summaries.

**Design hunt, master-server.**

Two evidence losses deserve attention.

- observe collapses lock errors to false, exit errors to None and tail errors to empty. outcome uses exit code and substring evidence from only the last MASTER_OUTPUT bytes. With exit 1, "Build failed" retained and "Connection lost" outside the tail, classification can differ from the complete output in incomplete_attempts_and_filtered_output. Distinguish missing, truncated and complete evidence. Require sufficient evidence for a definite failure and use a typed unknown otherwise. An unreadable lock can also prematurely end observation of a still-running supervisor. I did not establish how often these combinations occur.

## MST-010 - A dropped worker request leaves the fleet client without a reply

**Defect hunt, master-server.**

*Dropping a worker request can strand a fleet reply*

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

**Hygiene hunt, master-server.**

* server/headless/master.rs master_query drops a cancelled oneshot with no endpoint reply. A runtime build failure or loop exit with queued requests can cause exactly this. The separate JSON dispatch in server/headless.rs hands its responder directly to master_request. Use a common completion guard that resolves abandoned requests as unavailable with unknown mutation status, preserving request and boot identity. Test worker death during queued reads and mutations on both transports. Failure to send after a client has left is a separate, expected case.

## MST-011 - The guide says unsent orders expire on restart, but a held one survives

**Defect hunt, master-server.**

* High confidence. docs/drive.md says unsent orders expire on restart.
  Held is idle, so History::open retains it. The test
  expiry_holds_an_order_across_restart_and_releases_it_once explicitly
  requires that behavior. Clarify the distinction between a submitted held
  message and unexecuted items of an in-memory batch in the guide.

**Hygiene hunt, master-server.**

* docs/config.md lists toggle_speech and toggle_speech_master twice together with different capitalization. A table key uniqueness check would catch it. docs/drive.md says unsent orders expire on restart just before the strict-mode discussion but also describes the durable held message. Say explicitly that unexecuted plan entries expire while a submitted order awaiting a session choice survives, as tests.rs expiry_holds_an_order_across_restart_and_releases_it_once verifies.

## MST-012 - The Publish action is documented as never a model input, but is one

**Defect hunt, master-server.**

* High confidence. The Publish variant in crates/shepr-api/src/schema/master.rs
  says "Never a model input." model_input skips Held, Continued, Compacted
  and Recovered but serializes both Approval and Running with Publish,
  including the internal binding. A preview followed by denial and another
  Say is enough. The model checkpoint predates the preview. I found no
  raw script in this path and policy rejects a model-proposed Publish.
  If the intent is only to forbid model construction, correct the comment.

## MST-013 - The interrupted-turn fault has an undocumented Publish exception

**Defect hunt, master-server.**

* High confidence. The same schema says an interrupted turn ends with a
  fault on reopen. Running Publish is explicitly exempt and resume_deploy
  observes the attempt instead. Document that important exception. Also,
  docs/config.md lists toggle_speech and toggle_speech_master twice in
  adjacent rows with different capitalization and wording.

## MST-014 - An approval prints a pane ID in a different base from Fleet

**Defect hunt, web-chat.**

*The approval can identify a different-looking destination from Fleet*

High confidence. The source is across the boundary in
crates/shepr-api/src/schema/master.rs, Action::description.

The API requires the exact target to be displayed. Fleet and drive use the
canonical PublicPaneId. The shared description prints workspace_id().number()
and number().get() in decimal. crates/shepr-protocol/src/ids.rs uses
bijective base 32. For example wB:p1 is described as workspace 11, pane 1,
while w11:p1 is another valid destination, workspace 33. The phone has the
canonical pane_id on the action but entry renders only description and task
for approval. This affects follow-ups and also show, read and wait. Routing
still uses the original ID. The problem is what the owner is asked to verify.

Display the canonical ID in the shared description. Check both IDs together
in the approval and attempt views.

## MST-015 - Host ownership is gated on hostname alone while clients also need the label

**Hygiene hunt, master-server.**

* mod.rs owns_master and app/mod.rs App construction gate solely on the kernel short hostname, ASCII case insensitive. docs/config.md under session says the machine label must also match. routes.rs current takes whatever local label validated client config supplies. The JSON socket can have a working Master under a different label even if a window cannot find it. Keep the short hostname gate and document the separate client routing requirement. Test a matching hostname with a different local label and the converse. Schema HOST is shared, but process.rs INSTRUCTIONS spells speilegg several times, including for layout, and embeds example labels. Use HOST to render the factual clauses and check the examples separately. The multi-client routing requirement makes some documentation repetition necessary.

## MST-016 - The whole client config is reloaded and validated before every call

**Hygiene hunt, master-server.**

* Routes::checked loads and validates the whole live client file before each model call and each drive call, including waits. Even an unrelated key typo can break a running conversation or prevent receipt observation after sending. current erases all config diagnostics. This is an exception to the launch-only reading described in AGENTS.md. Preserve the documented changed-route refusal in docs/drive.md. Give a route owner the validated startup projection and an explicit change check, distinguish unreadable from changed, and report the offending key or location safely. Test a non-route edit, invalid edit, fleet_clients change and remap between send and wait. Rechecking labels and SSH strings also assumes stable SSH alias resolution. A change to the alias behind an unchanged string cannot be detected by Mapping. State the boundary in docs or bind a checked endpoint identity where available.

## MST-017 - Routes::pin writes a temporary config tree with its own lifetime problems

**Hygiene hunt, master-server.**

* Routes::pin knows the TOML section names, JSON string escaping, required palette (blue), config parent and basename. It resolves AppPaths again after checked. Snapshot::drop silently ignores recursive removal errors and cannot run after a crash. A timed out Project explicitly leaves its process alive but drops its config directory. A delayed reader can see a missing file, which config IO treats as optional. This is a lifetime mismatch even if the reader usually opens immediately. Eliminate the temporary tree with typed stdin. If retained, make shepr-paths own the private runtime subtree, tie deletion to actual child exit, report failed removal and clean abandoned entries under the lease. Test a delayed reader. No evidence that these files belong outside shepr runtime.

## MST-018 - Each action's destination machine is enumerated in several places

**Hygiene hunt, master-server.**

* Routes::missing and policy::unavailable separately enumerate machine-bearing actions. One is exhaustive and one has a wildcard. missing returns no objection if OnceLock is empty. Tests that inject proposals without a model call can exercise that path. observe discovers refused labels and aliases by matching exact ssh strings only after a report arrives. labels removes refused names while missing still calls them configured. A parallel fleet list can already have contacted two labels with the same target before observe runs. Use a required pinned routes value, one exhaustive Action target accessor and a per-target refusal set. Test refusal before a second list, explicit requests, aliases and the wording given to the model. Different aliases for one server require knowledge beyond these strings.

**Design hunt, master-server.**

Specific decisions that deserve owners:

- Which machine does an action address? routes.rs Routes::missing and policy.rs unavailable enumerate the same list, show, read, wait, project, start and prompt cases. They agree today. The latter has a wildcard so an addition can skip the refusal check. Put destination on the drive request. Keep "configured", "refused" and "preview would contact other hosts" distinct.

## MST-019 - Sibling tools inherit the environment and have no build handshake

**Hygiene hunt, master-server.**

* process.rs child sets an explicit cwd and strips four shepr markers, but otherwise inherits the daemon environment. prepare reopens the launch executable, drive uses its sibling shepr, layout uses shepr-gui. shepr-platform/src/host.rs launch_executable deliberately follows an install replacement. The private digest prefix, hidden drive argv and layout JSON have no sibling build handshake here. Missing siblings fail late, updated ones can disagree with a still-running server even though drive later checks target builds. Pin a compatible tool set or check private protocol versions before handing over work. Test replacement and missing siblings. Keep the independent deploy supervisor exempt from any need to reopen shepr.

## MST-020 - Expiry and checkpoints sample the wall clock at several sites

**Hygiene hunt, master-server.**

* history.rs now samples SystemTime directly for each append. mod.rs request, dispatch and complete sample it separately for expiry and checkpoints. This uses the clock-io-ok escape for policy as well as persisted timestamps. A backward jump postpones expiry, a failed epoch conversion silently disables it and a forward jump can demand a choice early. history::expired already takes time. Pass one wall sample per transition through the worker and reserve actual reads for the adapter. Test clock loss, backward time and exact TTL with a fake clock. Keep wall time for restart. The server clock lint can exclude only that adapter.

## MST-021 - The journal tells its record types apart by the first byte

**Hygiene hunt, master-server.**

* History::open distinguishes an id, a checkpoint and an event by the first byte of each line. An object unconditionally replaces Session, a quoted row resets the whole index, and a valid checkpoint can set an arbitrary cursor and resume id. Invalid complete lines take the worker down without reporting the file or offset. The incomplete last line is truncated silently. The wire Event and Action are also the durable format. Changing required fields or variants can strand the single retained transcript on upgrade, even though same-build wire changes are free. Use a tagged journal record with checked transitions, one generation header and explicit format identification. Exercise malformed, out-of-order and torn rows, preserve a readable diagnostic with offset and no row content. A checked-in synthetic transcript can gate intentional format changes without a general migration layer.

## MST-022 - One decision spans several journal lines and can commit halfway

**Hygiene hunt, master-server.**

* Service::complete syncs the checkpoint before appending the corresponding event. An Answer sets cursor one past the current revision, so a crash between writes can put the restart Fault at the exact position the cursor skips. dispatch likewise checkpoints before the stop notice. Session with held text appends the choice and Owner separately. After just the choice, Thread::push retains held until Owner and the user must decide again, potentially after NewSession already reset the session. These are observable partial commits. Journal each logical transition atomically, derive the cursor from the committed rows, and reopen at every byte boundary in tests. Preserve the separate durable Running barrier before external effects.

**Design hunt, master-server.**

*Make transitions durable at the same granularity as their meaning*

High confidence. history.rs History::append syncs each line. An intact line is recoverable, but several user decisions span lines.

- In Service::request Session with a held order first records Continued or NewSession and then advances Owner. Thread::push clears held only for Owner. If the server stops after the first append, the reopened state is Idle with the choice applied and the order still held. History::expired returns true again. Another choice can be requested and appended. That can even ask for Continue after a NewSession already erased the old session.
- Which event belongs to the sender? crates/shepr-gui/src/master/mod.rs poll, crates/shepr-client/src/shell/master/follow.rs Follow::held and crates/shepr-web/src/master.rs handle each predict the future Owner index as the Say index plus two. They agree for Held, choice, Owner and all miss the extra-choice case. Assign a stable order identity at Say and carry it across release. Return it in the mutation acknowledgement, keep follow authority local to the submitting view, and retain live checks. No client needs to predict log positions.
- Service::complete checkpoints cursor at revision plus one for a model Answer before recording that answer. A stop in between can leave the cursor pointing at the restart Fault inserted by History::open, so model_input skips the fault. Interrupt similarly checkpoints before appending the stop notice. The transcript and resume position should describe the same committed transition.

Use a typed journal record containing the events and optional session checkpoint of one transition. Commit it in one recoverable append, index individual public events inside it and keep the existing torn-tail discard. No need to transact across a child invocation. Preserve the durable barrier before execution and never replay interrupted work. Replace the first-byte string/object/array discrimination in open with a journal enum. Test reopen at every complete record and truncated final record around choice, result, approval and interruption.

The restart decision also has two owners. History::open exempts Running Publish from the generic restart fault and Service::resume_deploy independently matches exactly that tail. They agree today. Return a recovery disposition from one replay reducer (idle, expire approval, interrupted, observe existing deploy). Storage should not need to know which child can outlive the daemon.

## MST-023 - Opening and indexing the journal has no size bound

**Hygiene hunt, master-server.**

* History::open and read use unbounded read_until. The entire log is decoded at open and offsets, times and owner indices grow for the full life of the chat. A giant unterminated tail allocates before repair. Retention is intentional. Bound encoded records before writing and while scanning, use a recoverable paged index beside the journal in Master's profile data, and test a large retained history and torn oversized tail. Directory sync covers creation of conversation.jsonl inside master, but create_private_directory_all does not sync the parent of a newly created master directory. Truncation also has no dedicated sync. If power-loss durability is required, exercise the directory and repair barriers with fault injection.

## MST-024 - The context byte budget decides authority and does not bound the turn

**Hygiene hunt, master-server.**

* MASTER_CONTEXT is 256 KiB in server limits.rs. History::page adds the row before checking, recent admits one oversized row and Service::request can add another proposal, and context ignores the cap until it has an Owner. The entire current turn is retained, including up to 12 tools. This preserves policy facts but defeats a model byte budget. A valid large report can also push the prior launch link out of view and require extra approval. Separate typed admission evidence from model excerpts and account for encoded bytes, draft, timestamps and the nested endpoint JSON. Test grouping and progress at limits. Do not silently trim a decision card.

**Design hunt, master-server.**

*Separate turn evidence from scrolling and model context*

High confidence. History::context walks backward from Thread::start, guaranteeing the latest Owner even beyond MASTER_CONTEXT, then includes older events as space permits. policy::check uses that slice to prove a prompt belongs to a previous start via started and origin. Thus a large unrelated report can evict proof and force approval in the same session. This is conservative, but it makes a byte limit affect authority. Conversely the latest turn may be much larger than 256 KiB. Multiple 128 KiB reports are possible, and bz bounds stdout and stderr separately. process::response caps an individual stream line at 2 MiB and requires an exact replay of the escaped input. Large recovery inputs may exceed the replay line limit. I did not exercise Claude's framing.

Keep session-scoped start identities if that is the intended trust lifetime, or specify an explicit shorter retention rule. Clear them at NewSession. Track turn facts incrementally from committed transitions (attempts, listings, reads, refused routes, inspected layout, attempted writes, accepted receipts and pending previews). Keep model recap, replay size and page byte budgets independent. Today policy::preview, unavailable, needs_decision, allow_show, check and layout_order all locate the active turn by their own reverse scans, windows or last-owner index. They mostly agree on the boundary. Provide a current-turn view and a separate session view so crossing that boundary is explicit.

Schema Page puts events and times in parallel vectors and omits the returned range. History::page pages forward, recent pages backward, Service::request Recent repairs groups using the GUI's folding rules and may prepend one more approval. GUI view.rs receipt and message_row reconstruct those groups again. Recent strips leading Wait rows even for a standalone model-requested Wait, while receipt requires a matching send and four events. A standalone wait can therefore be deferred to the previous page without belonging to a send. Use indexed timed events with an explicit range and a shared grouping function or association IDs. Preserve progress for an oversized group and visibility of a start before its wait completes.

## MST-025 - Model replay, stored reports and endpoint frames have unrelated limits

**Hygiene hunt, master-server.**

* process.rs response limits each stream line to 2 MiB, including the exact replay of the serialized model input. It does not bound total input before submission. Repeated reports, nested escaping and accounts can exceed that line even with individually legal responses. Conversely 128 KiB of bz stdout plus as much stderr can grow on lossy UTF-8 conversion and JSON escaping. A nested MasterMessage can exceed shepr-protocol/src/limits.rs MAX_FRAME_SIZE of 2 MiB. Test worst-case encoded pages and actual replay envelopes. Deep serde_json::Value reports also gain nesting when written inside an Event. A value near the parser recursion limit can be accepted alone and then fail journal decoding. Round-trip the stored representation before committing or enforce a smaller schema depth at ingress.

## MST-026 - History slicing relies on callers to check ranges

**Hygiene hunt, master-server.**

* History::owners, times, page and recent use unchecked slice arithmetic. Service::request validates cursor bounds before calling them and recent's approval insertion checks space. I found no direct user-triggerable slice panic here. Keep this true by passing a checked range or returning InvalidRequest at the owner of the index. Property-test zero, end, reversed and maximum usize ranges. Schema describes Read from zero, but request rejects even after=0 for an empty conversation. Web poll special-cases end zero. Return an empty page or document and test that exception.

## MST-027 - Conversation and attempt ids are drawn from ambient randomness and trusted on load

**Hygiene hunt, master-server.**

* History::open and Routes::pin draw unpredictable_token internally. History, deploy and route tests cannot choose ids or force entropy failure without the OS. Inject a generator at creation, keep production randomness in shepr-platform, and test collision and failure. history.rs trusts the stored conversation id when composing a deploy stem. Dots alter with_extension and separators can introduce path components in a damaged log. Validate the generated id format on load and give shepr-paths a typed stem.

## MST-028 - Worker startup and terminal errors are discarded

**Hygiene hunt, master-server.**

* mod.rs App::master_request silently discards thread spawn and runtime build errors. Worker::drop drops the join result. serve discards History::open, dispatch and complete errors. Failed open serves unavailable forever, later failures terminate the loop and leave a closed sender installed. try_send full and closed get the same instruction to check storage and restart. Full can be transient. Map Full to EndpointBusy, surface worker startup/terminal failure separately and log the failing phase, operation, revision, safe path and error kind through shepr_platform::structured_log! per scripts/check_structured_logs.py. Never log prompts, offers, model streams, config source or deploy output. Test each failure and verify redaction with marker strings.

## MST-029 - Endpoint queries can pile up behind the completion queue

**Hygiene hunt, master-server.**

* Every endpoint query spawns a task even after immediate rejection and awaits the completions queue. The 64-entry worker queue from shepr-api MAX_APP_REQUESTS_IN_FLIGHT limits neither completed messages waiting to enqueue nor their encoded sizes. Potential accumulation depends on outer scheduling, which I did not load test. Reserve a bounded completion slot before admission or measure and test the outer bound with a stalled consumer. The JSON socket's ordinary 15 second deadline in shepr-api/src/limits.rs does not cancel queued work. A delayed mutation can run after the caller timed out. Test late completion and keep the documented no-retry rule.

## MST-030 - The command loop performs blocking filesystem work

**Hygiene hunt, master-server.**

* The current-thread worker polls jobs, handles commands and performs synchronous history reads, fsync, config scans, child spawn, deploy lock probes and catalog reads itself. tokio::time::timeout cannot preempt these. A stuck mount can block Status and Interrupt and eventually retirement. reference/session-save-shutdown.md explicitly acknowledges the unbounded join. Keep one ordered journal writer under the data lease, isolate potentially blocking probes from the command loop and test with a gated filesystem adapter. Do not free the lease on a timer while the writer lives. Worker::drop joins implicitly, so keep the existing retirement ordering test and make retirement ownership explicit in the type.

## MST-031 - Turn state is spread over independent options

**Hygiene hunt, master-server.**

* Service holds job, report, interrupt, draft, pending and orders in separate Options. run_job takes the job only after await, complete consumes report and pending by convention, dispatch drains only the model and discards the result, and resume_deploy reconstructs just a draft and job. There is no assertion that a completion belongs to the phase consuming it. Replace these with a phase enum carrying its job, cancellation, preview, receipt or frozen batch as appropriate. Bind completions to revision. Test races between stop, child completion, denial, restart and preflight. I found no ordinary mutex held across await in this scope. Keep watch borrows short.

**Design hunt, master-server.**

*Organize the worker around the job it actually owns*

High confidence. Service.job, Service.report and Turn.interrupt, draft, pending and orders are independent Options. A Job returns (Event, Vec<Action>) even for a deploy observer. complete infers the source from these options and history.last. advance builds channels for one branch, then the future inspects context.last again and has a "missing model call" fallback. dispatch handles cancellation differently depending on an optional sender. Tests in tests.rs can inject arbitrary events into complete with combinations the worker cannot produce.

Keep the dedicated worker, serialized requests and ownership of the journal. Both server/headless.rs dispatch_api_request and server/headless/master.rs master_query already converge on App::master_request. Keep the small transport adapter. Split the rest along these seams.

- A turn reducer should take typed inputs such as a model proposal, preflight observation, send result, receipt, decision or interrupt and emit transitions plus the next effect. Put pending preflight and remaining sends together in one ordered plan. Today response reverses a vector, complete iterates the tail in reverse for navigation and later pops it. An ordered queue would make "first requested start" straightforward.
- An active job enum should own the matching progress and cancellation channels. A model job owns its replay and session evidence. A tool job owns a checked invocation. A deploy observer can only observe. Use a single source for the job kind and its timeout. Preserve the race rule that a stopped job's proposal is discarded.
- Split process.rs into Claude stream exchange, model input and proposal language (including INSTRUCTIONS and mod.rs model_input), drive adapter, layout adapter and child setup. Keep the instruction examples close to the accepted grammar. Put reducer tests next to the transitions and keep end-to-end restart and subprocess fixtures at the worker boundary. The current tests.rs includes process, projection, policy, persistence, shutdown and host-routing scenarios in one file.

The model stream needs a smaller state machine too. response maintains local replayed as well as Call.replayed. Call also has refused, finished, compacted and an optional id. exchange sets finished only after process success. complete and dispatch each interpret combinations for recovery versus cancellation. Preserve the exact replay, consistent session ID, end-turn and successful exit requirements. Represent pre-replay refusal, replayed interruption, verified completion and other failure as distinct results with separate live telemetry. Keep the text classifier refused at the provider boundary. Its stderr and result inputs are two sources for one rule.

## MST-032 - Error text mixes operator wording, diagnostics and model input

**Hygiene hunt, master-server.**

* mod.rs advance wraps arbitrary IO errors into permanent Fault text, including their Display strings, while deploy::run replaces every spawn failure with Required tool unavailable. process::execute Project collapses even changed-route errors into a generic advisory. policy::unavailable interpolates raw row errors into an Answer. These histories can enter later model input. Use phase-specific error variants with separate safe operator wording, diagnostic fields and model projection. Keep refusal, unknown delivery and failed observation distinct. Test a missing executable, permission failure, changed mapping, invalid JSON and an error containing private text. I did not find a direct tracing leak of conversation content. Schema opaque Debug and protocol MasterMessage redaction are useful existing gates.

## MST-033 - One Action type serves as proposal, plan, card and record

**Hygiene hunt, master-server.**

* Schema Action serves as model syntax, admission state, executable plan, approval card and storage. It permits Publish, Start.resolved and Prompt.agent/directory/offer from model JSON. policy::check rejects Publish, clears resolved and replaces prompt evidence. Those checks matter. The approval exception in Service::complete depends on the preceding event and on response only producing Approval for unwrapped Start/Prompt. Separate deserializable proposals from checked actions and a server-only reviewed deploy type. Make execution require checked data. Test crafted fields, including nested routine and orders. I found no direct bypass of the Publish card.

**Design hunt, master-server.**

*A proposal, an authorized operation and a recorded attempt need different types*

High confidence. Schema Action includes Publish, resolved profiles, prompt agent, directory and offer. process::response deserializes that entire type, including in Routine. Orders checks for a nonempty bounded send-only vector, Routine accepts every Action. The parser emits Event::Running before admission, or Approval for an unwrapped send. policy::check clears resolved and replaces prompt evidence, rejects Publish, and Service::complete recognizes a publish card by inspecting the preceding Running action. process::execute re-inspects it, compares whole actions and only then calls deploy::publish. I found no working model-to-publish bypass. The safety argument depends on understanding several callers and the parser's choice of Running versus Approval.

Use a model Proposal enum with no Publish, resolution or offer fields, a send-only Routine and bounded nonempty Orders, and a separate checked action. A checked prompt should contain the observed offer and directory. A profiled start should carry one checked profile rather than independent name and optional resolution. Share prompt validation with ../drive.rs Submission::new (4096 bytes, nonblank and restricted controls). Today a model can propose a task that is displayable for approval but impossible to submit. Likewise bz.rs args validates project syntax, literal "-" and title controls after review. Validate bz scope and literal fields when admitting a proposal. Keep BzTool::writes as the common read/write rule for review and uncertain exits.

Represent review as a reason attached to the checked operation. Currently process::response determines the model's preference, Service::complete upgrades the first send and maps the remainder through policy::invoke, policy::check adds strict mode, origin and write rules, and advance separately applies strict mode to automatic previews. The implicit wait is covered by the send and bypasses the ordinary approval path. These are different inputs to one final decision. Make that combination explicit, including the wait exception. Only a successful server survey should produce a reviewable deploy plan. Only the displayed revision's approval should supply it to the recheck. Persist Running before starting any side effect.

## MST-034 - The model instructions restate the action grammar by hand

**Hygiene hunt, master-server.**

* process.rs INSTRUCTIONS independently defines action spellings, enum values, examples, wrappers, default agent and ordering. response parses text up to three ways. Orders accepts only sends while Routine accepts any Action. Empty/oversize batches fall through, and malformed action text becomes a fault only if it begins with a brace. draft repeats the brace heuristic. Fenced tool JSON or a leading explanation becomes visible prose. Pin examples with a build test using the real proposal parser, restrict wrappers by type and test the draft/final classification together. Human-language intent, including Codex choice, quoted tasks and a request to navigate, still needs model evaluation and cannot be guaranteed by a text lint.

## MST-035 - Model input carries offers and fields the model never needs

**Hygiene hunt, master-server.**

* model_input uses serde_json::to_value(Event) directly. A Read report's opaque offer and a checked Prompt's offer are forwarded although the model never needs to choose that token. process::drive already strips offer and last_reply for Show. Schema's privacy comment says offers belong only on the wire and in private history. crates/shepr-web/src/master.rs render filters actions but passes Report through. Project a minimal model DTO and test markers in report, prompt, recap and draft. Keep the full evidence in the private ledger. This is unnecessary disclosure to the provider, not evidence of a log leak.

**Design hunt, master-server.**

Keep unstructured external payloads where needed inside typed variants. Event::Report currently permits an arbitrary output paired with an unrelated started link. model_input serializes almost every event wholesale, including offer strings in read reports and resolved prompts. The model has no job supplying these. Use an explicit model projection, separate from the owner's transcript and the server's evidence. This reduces accidental exposure of new fields and makes the Show omission structural.

## MST-036 - Master talks to its sibling drive process through a command line

**Hygiene hunt, master-server.**

* process::args and drive convert typed actions into CLI strings, then insert -- at position 1 or len - 3. src/cli.rs MasterDrive reparses through src/cli/spec.rs and src/cli/drive.rs. Show deliberately becomes read. Unrelated actions map to an empty vector which relies on execute never calling drive for them. Use one typed private request and result in shepr-api, shared with ordinary drive after CLI parsing. Keep shell-free stdin and independent receiver validation. Test leading dashes, multiline text, profiles and the Show projection.

**Design hunt, drive-api.**

*Use a typed drive call between Master, the caller and the target*

High confidence. server/app/master/process.rs args and drive turn typed actions into a JSON array of command-line words, calculate where to insert "--" by counting trailing positionals, and pass the array on stdin. src/cli.rs MasterDrive asks clap to parse it again. src/cli/spec.rs drive_command and src/cli/drive.rs parse reconstruct Action. That is serialized for Receive, converted to Method by Action::method, returned as Report, rewritten into Value by render, then indexed in process.rs link and server/app/master/policy.rs wait, accepted and check. Show has a special subtraction of sensitive fields from a generic read. A new flag can silently change how an internal call is interpreted.

Define a shared serializable call with List(All | One), Project(RemoteMachine, ProjectName) and single-machine Start, Read, Prompt and Wait. Keep a separate target request with no forwarding destination. Today Command::Call { machine: None, action } permits broadcasting a Start or Prompt through run's None arm. The public parser requires machine for those, so this is a type hole, not a demonstrated CLI broadcast. Use the typed call on the existing private stdin channel, preserving the subprocess boundary, pinned routes and no argument echo. Decode human argv to the same type. Keep Master authorization and owner intent outside this contract. Return typed rows with a distinct preview result and safe Show projection. Put shared vocabulary below both consumers, for example in api/schema/drive.rs with config-owned catalog projections consumed through a shared adapter where dependencies permit. Keep execution and fleet access in the caller.

There is one question about agent choice. api/schema/drive.rs DriveAgent has a serde spelling and default. src/cli/spec.rs lists and defaults the strings again, src/cli/drive.rs parse matches and defaults them again and process.rs args spells both again. They agree. Use one enum vocabulary, a typed clap parser and one default. The test drive_start_defaults_to_claude_and_accepts_either_agent only samples agreement. Similarly parse expected-profile with a typed parser if it stays. A malformed value currently falls through .ok()? to typed_parser_mismatch_message.

Keep raw pane text only where the API needs to distinguish InvalidPaneId from PaneNotFound. src/cli/spec.rs already has a PublicPaneId parser for detect, yet drive takes arbitrary strings and src/cli/detect.rs turns its parsed ids back into text. server/app/api.rs json_pane_with_id parses them. drive_start stringifies a just-created id, and drive_prompt resolves the same text before, during and after submission. Pass a resolved pane { public, internal } to domain operations and build the wire answer once. The endpoint path already has typed targets. Preserve the distinction between public stable id and local PaneId.

**Design hunt, master-server.**

*Replace the private CLI round trip and give evidence a producer*

High confidence. process.rs args and drive turn a typed action back into argv, insert "--" by counting the last three positional arguments for start, serialize the vector, and invoke drive master. src/cli.rs reparses it with clap and src/cli/drive.rs parse constructs another Action. That module already serializes Action and Report for its remote hop. Report::render then flattens DriveStatus, DriveLaunch, Acceptance, Catalog, errors and refusal evidence into public JSON. Master reverses parts of that rendering with Value indexing. Even a missing key is just null. Changing a CLI flag, default wait duration or output spelling changes the orchestration contract.

Move the private call and result vocabulary below both binaries. Reuse schema/drive.rs types, give the caller a typed local or named destination and a separate all-machines list request, and keep receive and nested master calls unrepresentable. Use a lower shared module for the fleet/catalog projection where dependencies permit. Keep process isolation, private stdin, bounded reads, partial fleet results, the CLI's process supervision and human CLI rendering. Give the private route its own encoder instead of driving clap. This also removes the empty argv fallback in args for non-drive operations.

## MST-037 - Drive results are read back by JSON key at many sites

**Hygiene hunt, master-server.**

* Report::render in src/cli/drive.rs constructs machine, local, outcome, projects, login_refused and other keys. process::drive ignores all exit statuses despite the comment describing useful exits 0 and 1. It accepts any JSON, even null. policy::accepted, wait, preview, machine_row, unavailable, check, routes::observe, process::link and Service::complete implement separate fragments of that contract. A null preflight can trigger another identical lookup until the step limit. A Show report has pane identity but no offer, so a later Prompt can treat it as a definitive unavailable read. Validate the action-specific envelope and supported exit pairs once, preserve partial fleet results, and associate evidence with its producing action. Test wrong machine, missing fields, unexpected exit, Show then Prompt and fleet partial success.
* policy::wait verifies the machine and unknown outcome, then takes a pane and submission from the row. For Prompt it never compares the returned pane to the requested pane. accepted checks the resulting Wait exactly, which cannot catch the original mismatch. tests.rs wait_uses_only_returned_identity covers a start, where the pane really is new. Require a matching Prompt pane and nonempty submission before minting a receipt key. Use that key for link, wait, acceptance and preview. Test a valid receipt for a different prompt pane. The current sibling normally reports the requested pane.

**Design hunt, master-server.**

- Which returned identity belongs to a send? process.rs drive/link builds AgentLink for starts. policy.rs wait independently extracts machine, pane and submission for starts and prompts. preview accepts a remote start row with matching machine and any string submission, even without a pane. policy::accepted compares all three fields on a wait and excludes errors. crates/shepr-gui/src/master/view.rs receipt reconstructs the same triple on both reports to fold them. crates/shepr-client/src/master_pane.rs MasterPane::report additionally requires a nonempty start submission and no failure or error. The different thresholds for navigation, preview and acceptance are legitimate. The parsing of identity is inconsistent on incomplete rows. Introduce one SendIdentity with distinct SubmissionId, machine label and PublicPaneId. Bind a prompt result to its requested pane as well as its machine. Derive the start link, wait and receipt match from it. Keep live pane verification independent and immediate.
- Which result proves delivery? src/cli/drive.rs check handles a replaced submission and Report::render gives failed launch priority over acceptance. policy::accepted uses a rendered word plus identity and error absence. The exact-match recheck is valuable. Carry a typed observation and one classification function, then require the matching observation at the batch boundary. Preserve unknown for missing evidence. A failed preview is advisory, as process::execute already recognizes. Keep it a different outcome type from send failure.

## MST-038 - Skipped and abandoned batch entries leave no record

**Hygiene hunt, master-server.**

* Service::complete pops a following batch entry after an accepted wait, then replaces unavailable entries in a loop. Each explanation is discarded if there is another entry. A skipped machine can disappear from the record of intended work. Conversely a preflight listing without the requested project returns the report via advance, which clears the rest of the batch and hands control to the model. Preserve an explicit skipped or abandoned result per unsent entry. Test a failed middle machine and a missing project after the first delivery. Never let the model reconstruct and silently repeat parts of that batch.

## MST-039 - The step limit is not reserved or explained

**Hygiene hunt, master-server.**

* Service::advance counts Running events and reserves a wait. response accepts up to MASTER_STEPS sends even though 12 sends plus their waits cannot fit in 12 steps, before any discovery. The implicit wait and project actions are recorded by different branches outside the ordinary admission guard. At the limit a remote send can be confirmed with no advisory preview. Expose remaining capacity and reserve costs using one planner. Test bounds for preflight, approvals, waits and previews and explain any omitted checks. Keep the docs/drive.md action count in sync with a doc test.

## MST-040 - Two resolvers decide what a launch profile means

**Hygiene hunt, master-server.**

* policy::check builds LaunchProfile from JSON, including the Codex read-only fallback and available names. app/drive.rs resolve_profile repeats this on typed configuration, also rejects empty, leading-dash and control values and Claude sandbox settings. profile_args has a third read-only default. Master can display a card for settings the target will reject. Factor the pure resolver over typed profile data and invoke it independently on live target data before comparing the approved value. Keep the target recheck. Test malformed settings, local/global collisions and changed profile. Move named_profile out of server/headless/names/matching.rs into shared policy so app admission does not depend on a transport module.

**Hygiene hunt, drive-api.**

- server/app/master/policy.rs constructs LaunchProfile from JSON, server/app/drive.rs resolve_profile constructs it from typed settings, and profile_args supplies the Codex read-only default again. The first two separately select harnesses, list names and default sandbox. Only the target refuses Claude sandbox and empty, control-bearing or dash-leading settings. Even there an arbitrary other sandbox string passes. A typo can reach an approval or become a child launch problem. API/schema/drive.rs LaunchProfile also accepts unknown fields inside expected_profile despite the outer request's strictness. Use one validated harness-specific selection and one default before display and at recheck. Compare the selections as today. A shared low-level type or a server function taking the typed catalog projection avoids making API depend on config. Test wrong harness, typo, whitespace, duplicate profile and changed settings through both consumers.

**Design hunt, drive-api.**

The question "what does profile P mean for this project and agent?" has multiple owners.

- config/projects.rs local_profiles checks layer overlap. Catalog::inventory retains the layers separately. effective_profiles reads the local layer again and merges them.
- server/app/master/policy.rs check indexes the listed JSON by harness name, gathers available names and constructs LaunchProfile, defaulting Codex sandbox to read-only.
- server/app/drive.rs resolve_profile selects the agent settings and enumerates names independently. It also rejects empty, leading-dash and control-containing values and Claude sandbox settings. The caller can describe and submit a profile the target will refuse. profile_args independently defaults missing Codex sandbox to read-only again and tests for workspace-write beyond the agent branch. The latter relies on the earlier Claude validation.
- server/server/headless/names.rs profiles projects raw harness settings for a wider set of agents. That inventory can legitimately include agents drive cannot launch. Keep that distinction.

Use a pure config-owned profile resolver on either a listed pair of layers or freshly loaded layers. Return validated agent-specific settings, with the effective sandbox explicit for a profiled Codex launch and no sandbox field for Claude. Preserve unprofiled defaults. Use one available-profiles query and a typed refusal. Keep the owner naming decision in Master and re-resolve on the target before comparing the reviewed value. Those are separate checks. Replace independent optional profile and expected_profile with Unprofiled, Named and Reviewed variants. The test helper server/app/drive.rs test_arguments asserts equality for one path. It cannot enforce these invariants.

**Design hunt, master-server.**

*One launch profile resolver, evaluated on two snapshots*

High confidence. policy.rs check walks catalog.entries[project].profiles and catalog.profiles by JSON key, chooses a harness, builds the available list, selects settings and supplies the Codex read-only default. ../drive.rs resolve_profile does this again from Catalog::effective_profiles and typed settings, called by ../../server/headless/names.rs profile_start. The target rejects empty, leading-dash and control-containing settings and Claude sandbox settings. Master can display those as resolved and request approval. The lists also have different ordering. The target comparison in App::drive_start prevents a changed profile from running and should stay.

Give the inventory and fresh lookup a shared operation on effective Profiles, DriveAgent and profile name returning a checked LaunchProfile or a typed reason. Keep merging and conflict rules in shepr-config projects. Keep latest-owner name evidence separate. policy currently reaches up into crate::server::headless::named_profile, implemented in server/headless/names/matching.rs. Move pure spoken-name matching to a module shared by both callers so application admission has no dependency on the headless transport. The pairwise test names_remote_profile_order checks a good profile through test_arguments. It does not align the two validators on invalid settings.

## MST-041 - Drive and bz text is validated only after approval

**Hygiene hunt, master-server.**

* Start and Prompt text can fit the model's 128 KiB response and be displayed for review yet fail app/drive.rs Submission::new at 4096 bytes, blank or control characters. The owner's 16384-byte order is a different limit. Share the drive text validator at proposal time and keep target validation. Test multibyte boundaries and carriage returns. A machine/project check also rejects slashes in policy::check and process::drive while projects.rs valid additionally rejects empty, dot, dot-dot and control names. Use a shared project-name type for drive and keep distinct bz and deploy grammars.
* bz.rs args validates project syntax, '-' sentinels and title controls only at execution, after the approval. Schema BzTool::writes uses matches! with a default false for future variants, independently of the mutating argv and --no-commit flags. Tie validation, effect and argv to an exhaustive operation mapping. Test every op, literal dash, embedded NUL and large text before offering a card. The local PATH must supply a compatible bz with those flags. Body, title, comment and search go in argv, visible to process inspection and subject to Linux argument limits even when JSON fits. Prefer a documented literal stdin mode if available or document and cap argv. I did not verify bz capabilities. Both stdout and stderr, even on success, go into history and model input. docs/drive.md discloses reports. Separate tool data from diagnostics and test with a private stderr marker.

## MST-042 - Spoken and typed decisions are parsed in more than one place

**Hygiene hunt, master-server.**

* Schema decision and mod.rs Say agree on the parser. The warning text is repeated in shepr-gui/src/master/mod.rs. Web assets/app.js independently trims punctuation and enumerates yes, ja, no, nei for speech. Its publish exclusion is deliberate per docs/web.md. Share Rust wording and a cross-language corpus including punctuation, negative cases and publish speech. Schema Action::description uses Debug for the agent and hand-writes the pane label. Pin visible agent names independently of enum refactors. It also says Nothing is sent for Show and Read while actually making observations. Name the effect on the pane explicitly.

**Hygiene hunt, web-chat.**

- app.js duplicates schema/master.rs decision in the record handler, including
  trimming, punctuation and four answers. JS lowercases Unicode and trims
  different whitespace from Rust's ASCII case conversion and Rust trim.
  For example a leading U+FEFF is trimmed by JS. The deployment exception is
  a negative string test against 'publish', so an unrecognized future action
  qualifies. Return typed voice eligibility from the action owner and use
  decision on the corrected or fallback words in Rust. Test all action kinds,
  punctuation, whitespace and unknowns against the shared decision fixtures.

**Design hunt, web-chat.**

*Put Master semantics at the API boundary*

High confidence on the differences. Two policies in app.js already have Rust owners or close equivalents.

- Which words decide an approval? The Record callback lowercases, strips punctuation and tests yes, ja, no and nei, then tests the positive subset again. shepr-api/src/schema/master.rs decision does this for shepr-gui/src/master/mod.rs send_at and the server's blocked Say path. The basic vocabulary agrees. JS trim and Unicode lowercase differ from Rust trim and ASCII lowercase. For example a leading U+FEFF trims in JS. Have the web adapter classify the corrected words with decision, including the uncorrected fallback, and return an explicit undecided outcome for review. Keep the browser's visibility and revision checks. There is a separate policy difference worth resolving explicitly. The phone excludes Publish from dictated decisions. GUI speech_target accepts any painted Approval and speech_with_original reaches send_at. I found no Publish exclusion there. Preserve the phone exclusion and encode permitted decision sources on the proposal so a new action needs a conscious choice. I did not verify all desktop capture entry points.

## MST-043 - Order and turn limits are repeated, and the phone counts other units

**Hygiene hunt, master-server.**

* Service::request hardcodes 16384, 8192 and recent count 32. Schema documents 16384, shepr-gui/src/master/mod.rs and shepr-client/src/shell/master/{input,mod}.rs repeat order and Turns limits, and shepr-web/src/assets/index.html maxlength counts UTF-16 code units rather than UTF-8 bytes. Put public limits in shepr-api and page policy in server limits.rs. Generate or expose browser limits and test non-ASCII requests. brokkr.toml's numeric rules explicitly miss comparisons and function arguments of these forms. Add a scoped text rule for these literals.

**Hygiene hunt, tui-shell.**

* The message ceiling lives as 16384 in shell/master/input.rs (comparison and
  warning), crates/shepr-gui/src/master/mod.rs, crates/shepr-server/src/app/master/
  mod.rs Command::Say, crates/shepr-api/src/schema/master.rs prose and
  crates/shepr-web/src/assets/index.html. HTML maxlength counts UTF-16 units,
  Rust counts UTF-8 bytes. For example 9000 two-byte letters pass that HTML
  constraint and fail the server check. The Turns range limit of 8192 lives in
  the same server and GUI modules and shell/master/mod.rs recent. GUI chunks
  requests while the TUI silently gives up following beyond the limit. Put
  both budgets and range construction in the API crate, derive warnings and
  web byte validation from them, test exact and one-over boundaries including
  multibyte input and off-page turns. Preserve refusal to jump without evidence.
  brokkr.toml's numeric-consts and duration-and-capacity rules miss comparisons
  and arithmetic with naked literals. Add a scoped check for the old spellings.

**Hygiene hunt, web-chat.**

- The order limit has diverged. index.html maxlength=16384 counts UTF-16
  units, shepr-server app/master/mod.rs Command::Say, shepr-gui master/mod.rs
  send_at and shepr-client shell/master/input.rs count 16384 UTF-8 bytes.
  9000 Norwegian non-ASCII two-byte letters pass the editor and fail as
  "invalid order". Dictation and Keep assign value directly, bypassing HTML
  maxlength. Put the byte rule and refusal in shepr-api schema/master.rs,
  export the limit for TextEncoder checks and test typed, pasted and dictated
  text either side of the byte boundary in all clients.

**Hygiene hunt, window.**

- **Multiple protocol limits and cadences.** master/mod.rs uses 8192 for turn chunks, also in shepr-server/app/master/mod.rs and shepr-client/shell/master/mod.rs. The GUI and shepr-client/shell/master/input.rs use 16384 for the draft error and check, also enforced on UTF-8 bytes in the server and documented in shepr-api/schema/master.rs. shepr-web/src/assets/index.html maxlength=16384 counts UTF-16 units, so multibyte orders can exceed the server limit. GUI limits.rs and shepr-client/limits.rs both specify 20 s reply and 2 s idle, but stream intervals are 100 and 200 ms. Share API limits and generated or fixture-checked web byte validation, and label intentional per-client cadence differences in a single polling policy. Test exact limits, Unicode and one over. No need to couple the unrelated Lua source limit of the same size.

**Design hunt, web-chat.**

- How long is an order? index.html maxlength counts UTF-16 code units, GUI send_at, TUI shepr-client/src/shell/master/input.rs submit and the server's Command::Say branch count 16384 UTF-8 bytes. 9000 Norwegian a-ring characters fit on the phone and exceed the server limit. Programmatic additions from Keep and dictation bypass maxlength. Put a nonblank, byte-limited order type or constructor and limit in shepr-api. Use that constructor at Rust boundaries and give the browser the limit and a TextEncoder count for immediate feedback. Leave oversize drafts editable.

**Design hunt, window.**

*Master limits and effort vocabulary already drift*

High confidence. Master::send_at, shepr-client/shell/master/input.rs submit and shepr-server/app/master/mod.rs Say enforce 16384 UTF-8 bytes independently. shepr-web/assets/index.html uses maxlength 16384, a different unit for non-ASCII input. The native turn loop chunks at 8192, TUI Chat::recent tests 8192 and server Turns rejects larger ranges. Put both limits and checked order/range constructors in shepr-api/schema/master.rs. Preserve editable oversized drafts. Validate at send and provide byte-aware phone feedback.

**Design hunt, master-server.**

- **Input and range units.** Service::request Say, GUI master/mod.rs and TUI shell/master/input.rs each enforce 16384 UTF-8 bytes. shepr-web/src/assets/index.html uses maxlength 16384, which counts UTF-16 units. Non-ASCII input reaches different limits. Turns uses 8192 in Service::request, GUI master/mod.rs poll and TUI shell/master/mod.rs. Put the byte and range limits and validation in the API contract, expose them to the phone and preserve server validation. Keep drive task bounds separate.

**Design hunt, tui-shell.**

Put the 16384-byte order rule and 8192-event Turns bound in shepr-api/src/schema/master.rs. The order check is repeated in shell/master/input.rs submit, shepr-gui/src/master/mod.rs and shepr-server/src/app/master/mod.rs Say. The Turns bound is repeated in shell/master/mod.rs recent, GUI poll and the server's Turns branch. The Rust byte checks agree. shepr-web/src/assets/index.html uses maxlength=16384, which counts UTF-16 code units. That control alone cannot enforce the byte limit. I did not audit the web submit path. Keep validation on the server and allow clients to choose how to present the same limit.

## MST-044 - The low-limit advisory has no size bound

**Hygiene hunt, master-server.**

* readings.rs warning uses <= 10, as do shepr-gui/src/usage.rs and shepr-web/src/assets/app.js. shepr-client/src/usage/summary.rs uses USAGE_LOW_PERCENT. docs/drive.md repeats it. Share the threshold and boundary fixtures across 9, 10 and 11, missing and expired. Schema Limit.left accepts up to 255 and accounts allow arbitrary strings and list sizes within the outer request. No percentage, control or aggregate projection checks precede warning, which repeats the account name per low window. One long name with many short windows can multiply the request into an enormous advisory. Bound projected text and validate typed percentages at ingress. Test expansion and keep unknown values unknown.

## MST-045 - The unchanged-limits shortcut can keep a stale unknown-machine list

**Hygiene hunt, master-server.**

* Readings::attach computes unknown_machines from labels only for a full snapshot. elapsed compares accounts alone and returns zero for two empty sets. Changing configured machines with identical readings can therefore reuse an obsolete unknown list. Cache the labels too or send unknown_machines every time. Session choices overwrite current with the choosing client's accounts. Held stores only text so the original submitting snapshot is lost even without restart. Clarify the issuing-client wording in docs/drive.md or retain the intended snapshot. Test two clients with different accounts and a held order across restart.

**Hygiene hunt, usage.**

- Master app/master/readings.rs elapsed compares only the displayed account fields. New login
  with the same label, host, health and figures is indistinguishable. attach also skips
  recomputing unknown_machines on the shortcut because delivered stores only accounts, though
  app/master/mod.rs obtains routes.labels afresh and separately sends machines. A changed
  configured list can leave the prior unknown list obsolete. The comment promising detection of
  every new sample or membership change is stronger than the data permits. Compare a complete
  redacted snapshot including unknown membership, or send it each time. Test equal-looking
  replacements and changed routes. Keep the existing relative-to-last-full semantics in
  master/process.rs.

**Design hunt, usage.**

*Master compresses only part of the evidence it delivers*

High confidence in the omitted input, medium in operational impact. In shepr-server/src/app/master/readings.rs attach computes unknown_machines from routes.labels and current hosts only after the elapsed shortcut. delivered contains only accounts. app/master/mod.rs records only readings.current in process::Call.snapshot and installs it on completion. routes.rs labels filters refused machines and checks a mapping for that route. If accounts are unchanged and the next order has a different list of unobserved machines, elapsed can return zero while the full unknown list has changed. model_input still supplies the new machines, so a model could recompute the difference. The shortcut is not an exact reconstruction of the full object as advertised.

Use an internal LimitsSnapshot with accounts and the derived unknown labels. Construct it from typed route labels before JSON encoding, compare the entire snapshot modulo clock advance and remember exactly the full snapshot sent on successful completion. Keep the last full snapshot as baseline across successive deltas. Extend sidebar_snapshots_cover_unknown_hosts_and_only_repeat_changes with unchanged accounts and changed labels, empty accounts, and two successive deltas. Keep the existing reset on new session and compaction.

**Design hunt, master-server.**

- **Limits snapshot identity.** readings.rs attach derives unknown_machines from configured labels and accounts but elapsed and delivered compare only accounts. With identical accounts and a newly configured unmeasured machine between turns, the delta can claim unchanged even though the full snapshot differs. The owner row still has fresh machines. Bind the baseline to the full projection, invalidate on mapping changes, and use a typed full-or-elapsed result rather than checking extra.get("limits") in advance. Schema Limit.left accepts 101 through 255 and hosts are bare label/health tuples. Use a bounded percentage, named host readings and minutes distinct from Unix seconds. The low-limit warning is appropriately advisory.

## MST-046 - Low-limit warnings quote ages frozen at submission

**Hygiene hunt, master-server.**

* Readings are frozen at submission and warning renders age and remaining percentage unchanged even after other approvals and waits. shepr-client/src/usage/master.rs suppresses due windows only when projecting them. A reset may have passed by the next start. Timestamp the projection and age it at warning time, or label the age as of submission. Service::complete clears delivered on compaction but only Owner/Recovered calls attach readings. A compacted call can lose them for the remainder of this turn. Test a delayed batch and compaction before a follow-up.

**Hygiene hunt, usage.**

- Master readings.current is set by Say and Session. warning later prints "seen N min ago" from
  that frozen payload when an Approval or Running event is recorded. A long model turn or
  earlier steps can pass a reset or stale boundary without advancing age. docs/drive.md
  describes an order snapshot, which is appropriate, but the advisory reads as live. Record
  receipt time and advance or qualify the warning as of submission. Test a delayed batch and
  expired window without extra provider calls. The API schema accepts raw names, u8 percentages
  and host health combinations. A trusted caller can still send 101, contradictory fields or
  huge names. Validate the semantic shape once at ingress and bound advisory output. Do not
  derive authority from any of these figures.

**Design hunt, usage.**

Separately, current is captured from Say or Session, not continually refreshed. warning uses those original ages and countdowns when a start is proposed. After a long batch a 'seen 1 min ago' advisory may be considerably older or past reset. If preserving order-time evidence, say the age was at submission or advance it by elapsed server time since receipt and withdraw due figures. Do not query providers from Master or change the requested target.

## MST-047 - Reported model, effort and compaction values outlive their model

**Hygiene hunt, master-server.**

* process::reported updates model and effort independently. summary sets compact_at only for true and never clears a prior threshold on false. response clears only used at compact_boundary. Status falls back to the entire previous report for the same model with missing used, masking newer effort or compaction data. A new model without effort can inherit the old effort. Track model-specific samples and clear dependent values on identity change. Test model switch with omitted effort, repeated summaries and partial live reports. app/usage/readings.rs uses MASTER_ACTIVE * 2 to evict cached windows. That name in server limits.rs looks like a session count, but its consumer bounds reply windows and independently enumerates two durations. Rename and derive the multiplier from the duration table.

## MST-048 - The Claude launcher drops lookup errors and shares one helper budget

**Hygiene hunt, master-server.**

* claude.rs exec searches absolute PATH entries then HOME/.local/bin, drops inspection and exec errors, and uses ambient current_dir. The latter is required after pane chdir. helper assumes /bin/sh, valid HOME, 4 seconds and 32 to 4096 printable token bytes. The static ChildBudget of one is shared across meter calls in a process, not keyed by directory despite the comment. Launcher processes each have their own budget. Inject program lookup and helper runner at the boundary, document the actual scope, test noexec, missing shell and concurrent readers. Explicit environment credentials bypass helper output checks by design. Never include token or helper command text in diagnostics.

## MST-049 - Private launcher failures reach Master as an unexplained exit

**Hygiene hunt, master-server.**

* The private launcher writes a 32-byte digest before checking HelperFailed. Errors before the prefix yield EOF in process::exchange, later failures typically yield Claude exited unsuccessfully. shepr-daemon/src/main.rs prints the safe launcher reason to stderr but exchange uses stderr only to guess resume refusal and ignores the stderr drain result. It reads the prefix before starting the drain. A noisy failing launcher can block there. Use a typed private launch result with digest or safe failure code and drain stderr concurrently. Test missing Claude, helper failure, malformed prefix and noisy exit. Keep the actual digest private. The warm-child comment in claude.rs is stale for this path, since process::claude calls prepare on each step. The digest handoff itself is live.

## MST-050 - One output constant governs several unrelated protocols

**Hygiene hunt, master-server.**

* Server limits.rs collects MASTER_CALL (180 seconds), MASTER_PREVIEW (5 seconds), MASTER_INTERRUPT_GRACE (2 seconds), DEPLOY_POLL (500 ms), MASTER_STEPS, MASTER_CONTEXT, MASTER_OUTPUT, MASTER_STREAM_LINE, recap and deploy display bounds. The same output constant governs Claude replies, retained stderr, drive, layout, each bz pipe, deploy tail and even the amount discarded by deploy::drain. MASTER_STREAM_LINE doubles as deploy capture size. These are independent decisions. In particular drain(..MASTER_OUTPUT) can panic if the line cap is ever tuned below the discard step. The current values are safe. Give each protocol a documented budget, derive coupled bounds or assert the inequalities at compile time, and inject budgets for tests.

## MST-051 - Preview, wait and output budgets do not fit each other

**Hygiene hunt, master-server.**

* process::drive inherits the wait default of 30 seconds from src/cli/spec.rs. shepr-launch/src/limits.rs sets the maximum to 300 and cowbell to 60 seconds and 120 KiB. Master abandons a project after 5 seconds, leaving its CLI alive to reap cowbell. The CLI's one-child budget is process-local. Successive slow checks can overlap across processes and the extra catalog plus JSON wrapper can exceed the 8 KiB remaining in MASTER_OUTPUT. Make the private request carry an explicit budget and retain a bounded reaper for outstanding previews. Test delayed CLI startup, multiple slow previews and a maximum report plus catalog.

## MST-052 - Tool children have scattered termination and overflow policy

**Hygiene hunt, master-server.**

* process::drive and layout duplicate stdin/write, bounded stdout read, wait and decoding. bz::read refuses overrun per pipe, deploy::drain retains a rolling suffix, exchange keeps a stderr prefix and drains the rest. These differences can be legitimate, but termination, pipe errors and exit semantics are scattered. process::child kill_on_drop covers the immediate child. Only explicit Claude interruption uses terminate, a process handle, grace then kill. A timeout, dropped job, failed pipe or shutdown does not take that path. Descendants can outlive the immediate child. dispatch ignores termination errors and still says stopped. Use a shared cancellable runner with explicit per-stream overflow, deadline, group cleanup and wait policy, drawing on shepr-platform supervised. Keep Publish detached and preserve unknown effect for abandoned writes. Test descendant-held pipes, failed waits and stop before first poll.

## MST-053 - Deploy and login tests depend on real timing and host tools

**Hygiene hunt, master-server.**

* Tests deploy_cards_recheck_and_consume_one_attempt and deploy_survives_worker_stop_and_recovery_never_launches use fixture tools but real /usr/bin/python3, session detachment and file locks. The latter needs the simulated deploy to remain alive across a reopen and a 20 ms observation within a 500 ms sleep, then finish within five seconds. A slow runner can race it. Gate the fixture on an explicit release, inject a poll clock and keep one declared platform integration test. claude.rs fallback_is_host_local_and_never_overrides_explicit_credentials depends on /bin/sh and its printf, test and read behavior. Separate pure login selection from shell conformance. The test setup uses isolated homes and scratch directories. I found no test purpose requiring a write to another tool's real checkout or cache.

## MST-054 - A deploy survey combines separate reads of the catalog

**Hygiene hunt, master-server.**

* deploy.rs inspect reads HOME each time, loads deployments, then Catalog::local reads the checkout again. It discards the resolved path except for is_none and reconstructs HOME/Programs/PROJECT in tree. publish reads HOME again. projects.rs Catalog::load already supplies that path for deploy entries, so agreement normally follows. Concurrent edits can combine surveys from different sources. deployments turns missing, malformed and unreadable files into the same missing-project error. Pass one validated deployment snapshot per survey including root and resolved path. Keep the fresh survey after approval. Test unreadable and changed manifests and path conflicts.

## MST-055 - Nothing ties the installed deploy tool's repository to the displayed tip

**Hygiene hunt, master-server.**

* inspect compares deploy --version to exactly deploy 0.1.0 and list to a project/kind prefix and host suffix. It ignores the intervening repository text. plan checks a separate English INFO line and script delimiters. published queries gh api using the checkout's repo and branch or HEAD. No comparison here establishes that the repository and branch behind the installed tool match the tip being displayed. The same kind and destination can pass with a different middle field. This is a gap in local evidence, not a claim about deploy's own startup checks. Require a machine-readable survey identifying repository, branch and destination, or refuse when agreement is unknowable. Pin realistic fixtures including a same-host different repo. Preserve the warning that execution fetches again.

## MST-056 - Deploy accepts fewer project and commit forms than discovery lists

**Hygiene hunt, master-server.**

* policy::check tokenizes the owner's deploy names with alphanumeric, underscore and hyphen. deploy::line_id accepts only ASCII alphanumeric, underscore and hyphen with no leading dash. config projects.rs valid accepts dotted projects too. Such a catalog entry can be listed but cannot be deployed here. published further restricts owners, repositories and branches, commit assumes 40 hex characters and tail recognizes abbreviated commits only at seven. Unsupported refs or object formats fail, other abbreviations silently lose progress. Put tool-supported names and formats in the deploy adapter, surface eligibility during discovery, and test dotted names, slash branches, alternate abbreviations and private target tokens. The prompt asks for an order naming the project while policy and docs require both names. Generate the instruction from the actual requirement.

## MST-057 - The plan binding hashes lossy and truncated output

**Hygiene hunt, master-server.**

* plan hashes lossy UTF-8 stdout with every occurrence of the first ATTEMPT_ID replaced and stderr unchanged. A short or incidental id can erase meaningful differences. An id also printed to stderr causes spurious differences. drain silently drops prefixes after 2 MiB, so an early stderr difference can disappear while the required INFO line survives. Lossy decoding also collapses distinct bytes. Hash or compare a complete validated survey, normalize only known volatile fields, and reject overflow for evidence. Keep raw scripts out of history. Test changed prefixes, invalid UTF-8, repeated id text and varying diagnostic ids. DefaultHasher is also used for dotted private targets in projects.rs. Its representation is not a specified persistent format, so displayed identifiers may change with toolchain updates. Use a documented stable identifier if those names must survive updates.

**Design hunt, master-server.**

- deploy::drain silently drops prefixes over MASTER_STREAM_LINE. plan hashes the remaining stdout and stderr as if complete. The stdout header check catches typical truncated scripts. stderr only needs a matching INFO line. Track truncation explicitly and refuse incomplete surveys while still draining pipes.

## MST-058 - Deploy card steps are unbounded substring matches

**Hygiene hunt, master-server.**

* plan builds steps from substring hits in every stderr line, with no size or repetition bound beyond capture. Repeated WARNING lines expand into a much larger card, and unknown warnings all become the same label. A changed binding can therefore ask for approval of visibly identical steps. Give reviewed steps a bounded typed representation, surface an explicit change requiring review and refuse a survey that cannot be described safely. Test repeated warnings and two different plans with the same public summary. Do not expose raw tool output to explain a difference.

## MST-059 - Private deploy output and records can fill the data directory

**Hygiene hunt, master-server.**

* publish gives both streams to a regular .out file without a byte ceiling. A noisy or stuck build can fill the same filesystem needed for conversation sync and the exit record. The 32 KiB GUI view and observer's 128 KiB read cap do not limit writes. Logs requests create more files. Retention without automatic expiry is documented, and .running and failed .pending files can accumulate too. src/cli/stop.rs deploy_notice scans the directory and probes historical locks. Have the detached owner drain into a bounded private tail, retain required final evidence separately and provide a safe explicit archival policy. Test output overrun, disk full and many completed attempts. No blind deletion of live files.

## MST-060 - The detached supervisor rests on undocumented host assumptions

**Hygiene hunt, master-server.**

* The supervisor embeds Python import, subprocess, lock inheritance via stdin, fsync and rename semantics. /usr/bin/python3 -I, setsid, a deploy executable found on PATH from HOME, shared lock semantics and atomic rename within the data directory are deployment prerequisites. setsid cannot promise survival of a service manager killing its whole control group. os.fsync(1) failure prevents recording even a known exit. The exit file is synced before replace but the containing directory is never synced afterward. Missing result correctly stays unknown. Document these assumptions, use a small dedicated supervisor with a tested record protocol or keep an explicit Python conformance test. Inject spawn, fsync and rename failures. No live service-manager behavior was checked.

## MST-061 - Deploy observation swallows lock, exit and output errors

**Hygiene hunt, master-server.**

* publish drops task.wait errors. observe twice uses deploy_running(...).unwrap_or(false), silently suppresses exit read/parse and output read errors and reads the whole exit file. src/cli/stop.rs deploy_notice likewise treats listing, entry and lock errors as no warning. An inaccessible lock can end observation prematurely, commit unknown and prevent resume_deploy from observing a later success. Use a bounded exit reader and a typed observation of running, completed, absent or unreadable. Surface uncertainty and log safe phase/error kind, never replay. Test missing, malformed, permission-denied and temporarily inaccessible records. A genuinely stuck supervisor currently keeps the worker observation alive indefinitely until interrupted. Give prolonged observation a visible state and injectable polling without killing the detached deploy.

## MST-062 - The master directory and attempt file names are repeated

**Hygiene hunt, master-server.**

* shepr-paths/src/lib.rs owns deploy_record but not the master root or suffix set. mod.rs, shepr-gui/src/master/view.rs and src/cli/stop.rs repeat data_dir().join("master"). history.rs adds conversation.jsonl. deploy.rs publish, inspect and observe and the paths and stop helpers split .running, .pending, .exit and .out naming. Put a MasterPaths and attempt paths value in shepr-paths, extend brokkr.toml profile-file-paths-come-from-shepr-paths and test a single synthetic attempt across server, GUI and stop. The detached process must keep working after replacement. Passing explicit paths as today and testing the exit format against the next reader is the right boundary.

**Design hunt, client-remote.**

- High confidence. P/lib.rs deploy_record belongs with layout, but deploy_running takes a lock and deploy_tail seeks and reads private output. src/cli/stop.rs deploy_notice, shepr-server/src/app/master/{mod,deploy}.rs and shepr-gui/src/master/view.rs separately know the master directory or extension conventions. Give AppPaths a master directory accessor and a record type with lock, exit and output paths. Keep generic shared-lock and bounded-tail IO in shepr-platform and interpretation of missing evidence with the deploy owner. No need for a server dependency in the GUI.

**Hygiene hunt, window.**

- **Private output path and cause.** master/view.rs private_tail resolves AppPaths again and joins data_dir()/master independently of shepr-server/app/master/mod.rs, then collapses every path and deploy_tail failure into "Private output unavailable." The local-machine UI check alone does not guarantee a GUI and socket-selected server use the same data root. Put the root and record path under shepr-paths and bind availability to the owning profile. Return a safe reason such as missing, unreadable or different root. Test differing roots and verify no private bytes enter diagnostics. The 32 KiB GUI cap has a necessary copy in docs/drive.md that a manual check can pin.

## MST-063 - Small leftovers in model input and process helpers

**Hygiene hunt, master-server.**

* mod.rs model_input takes io::Result<Value> for machines even though advance has already applied ? to routes.labels and supplies Ok(labels). The tests also supply Ok. Pass a typed slice of labels. process::prepare is exposed to its parent but only used by claude in the reviewed production flow. Keep the constructor private unless a caller requires it. The comment on history::Thread attempts in advance describes counting across restarts, but reopen faults interrupted non-deploy turns and the next Owner resets attempts. Do not remove the counter, which still enforces the per-order budget across approvals. I found no evidence for deleting a whole module or a live session setting.

## MST-064 - Deploy survey, plan and observation need separate types

**Design hunt, master-server.**

*Deploy safety and outcome evidence*

High confidence in structure. External output conventions unverified. deploy.rs mixes local inventory admission, gh and git probes, a version-specific dry-run parser, presentation, private output, Python supervision and restart observation. process::execute owns final comparison. Separate a survey adapter, a checked plan and a durable attempt observer. Give PublishedCommit, tree observation, sanitized destination, plan binding and attempt record distinct types. Compare the structured observations and normalized survey binding, then render the card. Currently whole Action equality includes English tree and steps prose. A wording change can participate in authorization. Keep the final fresh survey and the warning that deploy fetches again.

The lock inherited by the supervisor, private output file and atomically renamed exit record are a good seam. Keep them and the absence of a PID-based recovery or relaunch path. shepr-paths/src/lib.rs deploy_record, deploy_running and deploy_tail already share file conventions, but publish and observe build extension sets by hand. Give one attempt handle ownership of these names. Only expose the private read path to the local viewer.

## MST-065 - Server notices are recorded as Claude's answers

**Design hunt, master-server.**

Deploy status, logs, completion, owner interruption and many policy refusals all become Event::Answer alongside Claude prose. model_input recovery even treats them as the same recap speaker. Give server notices and deploy outcomes distinct provenance and render only the sanitized summary. Keep private output out of both the model and transcript.

## MST-066 - Conversation coordinates are bare strings and numbers, and refusals collapse

**Design hunt, master-server.**

- **Conversation coordinates and errors.** Schema Command repeats String id and usize revision, with independent booleans for session choice and decision. History::Session.id is a different Claude identifier. Use ConversationId, ClaudeSessionId, a displayed revision together with its conversation, separate event indices and explicit choice enums. Bind once before state mutation. Keep Event::state and decision as common rules. Service::request, dispatch and invalid currently reduce stale generation, stale revision, busy, held, missing proposal and invalid text to InvalidRequest. App::master_request maps both full and closed try_send to the same advice to check storage and restart. Distinguish overload (ApiErrorCode::EndpointBusy exists), unavailable worker, lost response and definite rejection. The headless master_query task currently returns without a reply on a dropped oneshot. An explicit unknown outcome would avoid leaving clients to infer it from a timeout. Never imply a lost mutation is safe to repeat.

## MST-067 - Clients predict an order's log position instead of being told

**Hygiene hunt, web-chat.**

- Three clients infer Held, choice, Owner by adding two in master.rs handle,
  shepr-gui master/mod.rs poll and shepr-client shell/master/follow.rs held.
  The actual sequence belongs to shepr-server app/master/mod.rs Session.
  Return an order identity from the accepted submission and carry it through
  release. At minimum share the index derivation and pin both choices against
  server events, including another client choosing.

**Hygiene hunt, tui-shell.**

* shell/master/follow.rs held advances by two positions, relying on the server
  appending a choice then Owner in crates/shepr-server/src/app/master/mod.rs.
  candidate additionally expects adjacent Running and Report events.
  shell/master/mod.rs recent uses a turn index only when Owner is off-page.
  These are cross-boundary copies of the transcript grammar. An intervening
  event can silently lose a jump. Give the order a server-issued identity
  carried into the report and checked by the submitting view, or test actual
  server pages for held, intervening receipt and page-boundary cases. I found
  no proof of a wrong jump in current fixtures. Chat::newer in master/mod.rs
  and scroll in input.rs also keep a usize per older page indefinitely during
  a history walk. One page of events is retained as advertised. A reversible
  page cursor would bound even the return stack. Test a long walk both ways.

**Design hunt, web-chat.**

- Which owner event belongs to this view? shepr-web/src/master.rs handle derives it from a Say's old revision and first returned event. shepr-gui/src/master/mod.rs and shepr-client/src/shell/master/{mod,follow}.rs independently implement the Held adjustment of two events. The server's Session branch in shepr-server/src/app/master/mod.rs appends the choice then Owner. The arithmetic agrees. The TUI checks conversation, advancement and submitted text on the reply. Web accepts any MasterPage and checks just the first event kind for follow. The GUI also has a submitted-text check. Have the mutation response identify the accepted order, including a stable reference carried through Held and release. Alternatively give shepr-client one checked receipt constructor for all three. No client should be able to arm from polling alone.

**Design hunt, window.**

*Move the order and pane proof into existing shared APIs*

High confidence. The GUI poll and shepr-web/master.rs handle infer Owner at the sent revision or two events later for Held. TUI Follow::held adds two. This agrees with the current server's Held, choice, Owner sequence. That sequence belongs to shepr-server/app/master/mod.rs. Return an order identity with the mutation and associate the later owner and explicit open request with it. Keep the right to follow in the submitting view only. A transcript reader must never acquire it merely by reading that identity.

## MST-068 - Each client decides on its own which report proves an open pane

**Hygiene hunt, web-chat.**

- shepr-client master_pane.rs MasterPane::report and probe already own the
  evidence test for native clients. master.rs render prunes Action by string
  keys, app.js followRequest reinterprets adjacent events, fleet.js open
  converts evidence and fleet.rs link reconstructs ObserverAction. Differences
  include testing error truthiness versus field presence, selecting an
  existing agent by truthy boot_id versus action kind, and exact machine
  lookup versus the TUI's ASCII-insensitive endpoint lookup. Missing boot on
  a Show with a submission could take the start branch. This is a shape
  difference, not a demonstrated server output. Preserve the live observer
  check in shepr-server server/headless/endpoint_requests.rs. Produce a typed
  candidate from MasterPane in Rust, including across page boundaries, and
  share probe construction. Compare all clients on malformed, failed, stale
  and valid start/show pairs.

**Hygiene hunt, window.**

- **Two implementations of live pane verification.** master/jump.rs live_link launches sibling shepr drive read with Command::output, re-reading client.toml via src/cli/drive.rs and src/cli/fleet.rs. It depends on the install directory, fresh config and a second connection. No GUI budget bounds child runtime, stdout, stderr or concurrent stale clicks. visit discards stale results but does not cancel the work. sidebar.rs OPEN_PANE_TIMEOUT starts only after that check. Spawn, parse, nonzero exit and identity mismatch become false. shepr-client/master_pane.rs already has probe and shell/master/follow.rs sends a bounded ObserverAction::Follow on the existing connection. Expose that through WindowSession, sharing one check for manual and automatic visits with a deadline covering probe and frame. Test config edits after window launch, a stalled probe, repeated clicks, lost connection, changed origin and same pane ID on a replacement boot. Keep receipt waits separate.
- **The two follow policies differ beyond transport.** master/jump.rs requested requires the last Owner index and searches only the current recent page. shepr-client/shell/master/follow.rs candidate explicitly rejects a later Held or NewSession as well. Those events need not create an Owner. GUI visit checks navigation and the machine target on return but does not recheck turn evidence after the probe. A later session boundary or a long turn pushing the pair out of Recent can change the answer. GUI compares labels exactly, while the TUI target lookup and sidebar.rs master_target use case-insensitive matching. Conditional on accepted labels and polling races. Extract a common turn-bound candidate with explicit invalidation rules. Test a new session during probe, a later held order, mixed case and a report outside the latest page. The shared MasterPane::report and matches already protect several identity fields.

**Design hunt, web-chat.**

*Follow entitlement, report interpretation and live verification*

High confidence. Three distinct questions currently meet in app.js followRequest.

- Which report is a candidate? app.js followRequest, shepr-gui/src/master/jump.rs Chat::requested and shepr-client/src/shell/master/follow.rs Follow::candidate each look for Running Show or Start with show followed by Report. The native clients use shepr-client/src/master_pane.rs MasterPane::report. The phone reconstructs that function in JS, fleet.js open picks the evidence kind by truthiness of boot_id, and fleet.rs link picks it by field presence. Web rejects a truthy error, MasterPane rejects any error field. Web prefers started even for Show, where MasterPane reads output. These distinctions matter for malformed or evolving reports. The ordinary successful cases agree.
- Does this agent still exist? fleet.rs link independently builds the same ObserverAction::Follow as MasterPane::probe, which is crate-private. master_pane.rs itself represents existing evidence as an optional pair of strings, parses the agent back through JSON and carries origin separately. Use an enum for a started submission with nonempty origin or an existing agent with boot, agent and optional origin. Give MasterPane a shared candidate constructor and a public probe operation. Generate the candidate in Rust, retaining the preceding event across page boundaries. Carry a typed candidate or socket-local reference through the browser. Keep the separate live check in shepr-server/src/server/headless/endpoint_requests.rs observe_pane. Checking drive evidence and taking the first frame in one turn is valuable. Keep receipt waits independent.

**Design hunt, window.**

master/jump.rs live_link starts sibling shepr drive read, buffers stdout with output(), parses JSON and calls shepr-client/master_pane.rs MasterPane::matches. Every error becomes false. OPEN_PANE_TIMEOUT starts only after that process returns. Cancellation invalidates the callback but does not stop that work. The TUI already uses MasterPane::probe and ObserverAction::Follow. shepr-server/server/headless/endpoint_requests.rs checks live drive_read evidence and can pin a runtime. The phone builds its own evidence in assets/app.js followRequest, assets/fleet.js and shepr-web/fleet.rs. GUI matches checks boot, machine, pane, origin and existing agent. The server compares launch, origin and optional agent against a routed pane. Those checks serve the same identity question through different encodings.

Expose a narrow verify-follow request on a normal fleet connection, with a typed existing-agent or started-submission proof and a typed failure. WindowSession::observe in shepr-client/client_loop/window.rs currently requires observer mode and MasterPane::probe is crate-private. Simply calling observe from the GUI would fail. Share the server check without giving a surface session general observer input or fetching terminal text for a yes/no result. Route replies through session.rs with cancellation and a deadline covering verification too. Keep the snapshot and paired-frame checks. They establish different facts.

**Design hunt, tui-shell.**

*Share the evidence for following a Master order*

High confidence in duplication and a revalidation gap. Medium confidence that a different candidate can replace one during a live check.

- shell/master/input.rs submit arms Follow with a conversation String and revision usize. shell/master/mod.rs receive checks the submitted text and follow.rs held adds two to find the eventual owner. shepr-gui/src/master/mod.rs poll independently uses index + 2 for Held. shepr-server/src/app/master/mod.rs Session records Continued or NewSession before Owner. A change in event placement has three owners.
- shell/master/follow.rs candidate and shepr-gui/src/master/jump.rs requested separately scan adjacent Running and Report events for Show or Start with show set. Both then use master_pane.rs MasterPane::report. The TUI uses the page plus a Turns check when the order is off-page. The window uses the last turn index. The TUI drops follow beyond 8192 events, while GUI poll chunks turn queries. The TUI matches destination labels ignoring ASCII case and GUI visit uses equality. I did not establish whether mixed-case labels reach both.
- Probe in follow.rs stores a location, request ID, deadline and Option<bool>. After a successful check while chat.ready was false, follow_master accepts any subsequent Some(Ok(_)) candidate and opens the old location. It does not compare the candidate with the one probed. A sliding page can lose a pair. I did not establish whether two eligible pairs can occur in one turn. Even a disappearing pair deserves an explicit obsolete outcome.
- master_pane.rs represents a started launch and a shown agent with origin: Option<String> and existing: Option<(String, String)>. probe converts the latter agent string through JSON, while matches compares JSON strings. The meaning of missing origin depends on the other field.

Give shepr-client a shared, single-use follow state issued only by an acknowledged Say. Bind it to a conversation, owner event and exact report identity. Prefer an explicit owner reference from the server for held orders. Share candidate selection and the typed evidence for Started versus Existing, with boot, agent and submission parsed at the boundary. A successful live check should authorize only that candidate. Keep the TUI observer transport, GUI live lookup, client-specific interruption controls and independent receipt waits separate. No poll, history view or session choice alone should mint the capability. Extend shell/master/tests.rs a_live_agent_check_can_finish_between_status_and_a_receipt with a changed page and a missing or changed candidate.

## MST-069 - The window and server both know which transcript events form one action

**Design hunt, window.**

*The window and the server both know which transcript events form one action*

High confidence. master/view.rs receipt looks for exactly four adjacent events and compares machine, pane and submission on both reports. action_row folds the result into the send. message_row hides that Wait and all standalone Report rows, folds Approval into Running, and hides Denied after row zero. shepr-server/app/master/mod.rs Command::Recent trims initial reports and running waits, and pulls a preceding proposal back in for Denied or Running. master/navigation/mod.rs fetch compensates for trimming with two different before values. A server page boundary now depends on a particular native row layout. For example, a standalone running Wait at the start of a page with later ordinary events is trimmed even though the GUI only folds a matching receipt. History may recover it later.

The result label has another independent decision. action_row trusts outcome before checking error, and falls back to checking the send output even when the displayed result is the wait. shepr-server/app/master/policy.rs accepted requires exact identity, accepted and no error. A contradictory report with both accepted and error can read as accepted in the window. I did not establish that a normal producer emits such a report. master/review.rs observed_agent separately walks machine, workspace and pane JSON within the recent suffix. It can miss an earlier observation in a long turn. A missing observation should remain unknown.

Define typed report evidence and an action group over indexed events in the Master API. Include an exact receipt key, explicit missing or conflicting evidence, proposal disposition and the independent start link. Use the same grouping rules to find safe cuts and to build native rows. Keep raw output for details. The server still decides whether to continue. Test a split at every event, standalone waits, unmatched and contradictory receipts, oversized groups, and a start that should open before a wait completes.

# How each report spells its paths

**Design hunt, client-remote.**

I would change three boundaries first. Bind restart consent to a boot before asking. Make one machine own its SSH attempt, evidence and next action from preflight through reconnect. Give every outstanding protocol request an owner that can finish it on rejection or disconnect. The most consequential failures below occur where those facts cross boundaries.

Paths below use C for crates/shepr-client/src, E for C/endpoint, R for crates/shepr-remote/src, L for crates/shepr-launch/src and P for crates/shepr-paths/src. Other src paths start at the repository root unless a crate is named. Confidence is high for code paths unless qualified. Suggested checks are tests to add. This was static inspection only. I did not run builds, tests, SSH, servers or either UI, verify timing on Linux, or survey every server handler and caller outside the scope.

**Defect hunt, drive-api.**

Static review only. I read the implementation, contract documents and relevant test fixtures. I did not run builds, tests, agents, servers, SSH or external tools against any installation. The examples below are proposed regression cases, not observed production incidents. Confidence refers to the code path, not how often the triggering condition occurs.

**Hygiene hunt, drive-api.**

Static reading only. I followed the CLI, JSON socket, server dispatch, catalog, hook and follow-up paths, including the typed endpoint handlers housed in app/api. I traced consumers across the Master and SSH boundaries only where needed to compare contracts. I excluded schema/master.rs. I read the drive manual, relevant configuration and shutdown contracts, the technical spec guidance, and checked the other manuals and voice reference for intersections. I checked the existing lint, dependency, structured log and fixture conventions. I did not build, run tests, inspect live agents, read host configuration, contact servers or verify third-party behavior outside this tree.

Findings below have high confidence for the code paths described. Examples are static counterexamples or proposed tests, not results of running them. Timing, third-party behavior and host-dependent consequences are predictions unless explicitly established by the code. I call out uncertainty where it changes the decision. Paths below use API for crates/shepr-api/src, server for crates/shepr-server/src, hooks for crates/shepr-integration/src and catalog for crates/shepr-config/src/projects.rs.

**Design hunt, drive-api.**

I would change the drive contract first. A follow-up can be handed off successfully and then lose its submission id because the previous reply was long. A wait for that id can say "failed" or "unknown" for the same lack of evidence. Both problems come from making a pane snapshot do the job of a submission result. Fixing that boundary also simplifies the server, the CLI and the caller in Master.

This is a static reading. Paths below use api for crates/shepr-api/src, server for crates/shepr-server/src, integration for crates/shepr-integration/src and config for crates/shepr-config/src. CLI paths start at the repository root. Confidence is high for the code paths described unless qualified. I inspected selected tests as evidence of intended distinctions. I did not run them, exercise a live agent, measure timing, consult external tool specifications or inspect actual registries. I followed Master only into the drive adapter and consumers of its evidence, and SSH only to the fleet interface.

**Defect hunt, master-server.**

Static review only. I traced requests from the shared schema and headless
dispatcher through the worker, history, model stream, admission and child
commands. I followed the drive CLI, catalog, usage and client boundaries where
they affect these results. I did not build, run tests, invoke external tools
under review, or inspect live sessions. File names without a directory below
are under crates/shepr-server/src/app/master/.

**Hygiene hunt, master-server.**

Static review only. I read the production scope, checked relevant tests, documentation and build rules, and followed contracts across the CLI, config, paths, usage, transport and client boundaries. No builds, test runs, live requests, real credentials, host inspections or external tool checks. Below, bare filenames refer to crates/shepr-server/src/app/master/. Server paths are relative to crates/shepr-server/src/. Schema means crates/shepr-api/src/schema/master.rs. Each item gives the evidence and a way to keep the fix in place. Confidence is high for code paths and literal comparisons. Where consequences depend on timing, installed tools or data, I call that out. The order follows the flow of work.

**Design hunt, master-server.**

I would change two boundaries first. Give Master and its sibling drive process a typed private request and reply, including the pinned routes. Then make the worker own a turn state machine whose outputs are durable transitions and specific jobs. The current design uses the public transcript as a model language, an execution plan, an evidence store, a presentation format and a recovery protocol. Several real differences in behavior follow from that choice.

Paths below are relative to crates/shepr-server/src/app/master/ unless qualified. "Schema" means crates/shepr-api/src/schema/master.rs. Confidence is high for code paths and differences described below. I call out inferences about runtime effects separately. I read production code, selected tests and related consumers and producers. I did no builds, executions, fault injection, live provider or fleet checks. I have no evidence about the owner's actual routing, registry contents or external tool versions.

**Hygiene hunt, tui-shell.**

Static reading only. Paths below start in crates/shepr-client/src/ unless they start
with crates/, docs/, reference/, scripts/ or a root file name. Findings are grouped
by ownership. Confidence is high for code paths and literal comparisons unless
qualified. Failure scenarios are deductions. I did not run the program, tests,
helpers or host probes, check actual terminal behavior, or inspect live files.
I followed calls into other crates where they explain the shell. I did not audit
the connection machinery or usage figures independently.

**Design hunt, tui-shell.**

Paths below start in crates/shepr-client/src unless they name another crate. This is a static review of production paths and selected tests. I did not build, run tests, reproduce timing windows, or exercise a real terminal, window, server or fleet. I followed calls outside the shell to check their contracts. I did not audit connection management, usage figures or all the other clients.

I would start with the identity of what the user acted on. The shell already distinguishes the latest snapshot, the surface paired with it, and the frame the host accepted. Several input paths throw that distinction away at the last step. The next largest win is to give the full and incremental surface paths the same state transitions. Then I would separate the shared session from the two host interfaces.

**Defect hunt, usage.**

Static review only. I traced the provider adapters, scheduler, server projection, wire types, client merge, Master input and warnings, and all three displays. I read the relevant contracts in docs/config.md, docs/layout.md, docs/drive.md and docs/web.md and checked the reference material for usage requirements. I inspected tests as examples. I did not run tests, build, launch a client, inspect real logins or query any service. The examples below are code traces. Confidence refers to the code path, not how often the input occurs in production.

**Hygiene hunt, usage.**

Static review of the repository only. No builds, tests, services, live credentials, provider
documentation or captures. I followed the production path from discovery to the three displays
and Master, checked adjacent callers, relevant tests, docs/config.md, docs/drive.md,
docs/layout.md, docs/web.md and the build rules. I found no additional usage contract in the
named reference material. All paths below are relative to crates/shepr-<component>/src unless
otherwise indicated. "Usage" means shepr-usage. Function names are search anchors.

Confidence is high for the code paths and arithmetic below. Examples are deductions, not
reproduced incidents. Host, provider, filesystem and timing scenarios are conditional. In
particular I did not establish what a deployed agy version stores, which old provider responses
still occur, actual clock skew, or how often resource exhaustion happens. Checks below are
proposals unless identified as existing.

**Design hunt, usage.**

I would change two boundaries first. Give the usage worker one decision about what a source proves now, and give every consumer a typed view of what a limit means now. There are concrete failures at both boundaries. I would keep fleet merging in the client. Only that client knows which machines it can see.

This is a static reading of the Rust and browser code and relevant tests. All source paths below are relative to crates/. I did not run tests, exercise provider responses, inspect real logins, contact services or verify the behavior of external programs. Examples are traces through the code. Confidence is high in the code paths unless qualified. Likelihood in the owner's actual fleet is unknown.

**Defect hunt, web-chat.**

Static review only. I read the web service and embedded client, shared chat
parser, relevant user and implementation contracts, and the browser scenarios.
I followed the wire types into the client observer, pane input, drive reports,
Master page and command handling, native renderer and voice session boundary.
I did not run a build, test, browser, service, microphone or model, or contact
another host. The sequences below are deductions from the code. Paths like
assets/app.js and fleet.rs are relative to crates/shepr-web/src.

**Hygiene hunt, web-chat.**

Static review of both crates, all embedded assets and docs/web.md. Paths below
are relative to crates/shepr-web/src unless qualified. JS, HTML, CSS and the
manifest live under assets. Chat means crates/shepr-chat/src/lib.rs. Other
crate references start at their src directory. I followed relevant shared
client, model, API, server boundary, unit, harness, documentation and build
rules. I did not run programs, tests, browsers or deployment, inspect real
declarations or logs, or check live devices, hosts or proxies. I did not audit
server execution of orders or decoder internals. Confidence is high for the
source paths and differences below. Timing scenarios are deductions from
those paths. Host and device effects and resource exhaustion are conditional,
not measured incidents. Each item includes a way to enforce the change.

**Design hunt, web-chat.**

I would change three boundaries first. Give Master requests and their outcomes identities, move the proof for opening a pane into shepr-client, and keep a recording alive as a delivery operation through name correction and dispatch. There are observable failures at all three boundaries. The largest opportunity in chat is to preserve what the parser knows about a link all the way to the viewer.

This is a static review. I read the Rust and browser sources in both crates, followed relevant contracts into the other clients, protocol, API, voice and server, and inspected the browser scenarios in scripts/web/test.py. I did not run them, simulate browsers, inspect live reports, or test model, proxy or service behaviour. Examples below are traces through the code. Paths below use crate names relative to crates/ and assets relative to shepr-web/src/assets/. Confidence refers to the code path, not the frequency in use.

**Hygiene hunt, window.**

Static review of the native window, its layout worker, the example layouts and the layout guide. Paths below start at crates/shepr-gui/src unless qualified. Other crate names refer to crates/<name>/src. I followed shared contracts into client, server, platform, config, API, paths, web and the CLI. I looked at the preference helper used by Settings across the voice boundary. I did not audit dictation or the shared endpoint loop themselves.

These are independent findings in traversal order. Confidence is high about the source behavior unless marked conditional. Examples of failure sequences are reasoned from the code. I did not build, run tests, open a window, contact servers, inspect host settings or check the installed GPUI, SSH, Claude or filesystem behavior. Checks below are proposals. Existing tests named below were read only.

**Design hunt, window.**

I would change three boundaries first. Bind Master actions to what the window showed, carry the identity of a submitted order through pane arrival, and separate saving a layout from proving which windows accepted it. All three currently discard evidence and try to recover it later.

Paths below start at crates/shepr-gui/src unless qualified by crate. Other crate paths start at their src. This was a static review of the native window, the layout worker and the three Lua examples. I followed selected questions into the client, API, server, web assets, configuration and detection code. I did not run anything, inspect live files, audit dictation internals, verify third-party behavior or exhaustively review the other clients. High confidence means the branch or representation follows directly from the source. Timing and user-visible effects that need a running window are called out separately.

# What the hunters would keep, and what they did not check

**Defect hunt, master-server.**

I found no separate defect in the short-host ownership check, ordinary
stale decision rejection, exclusion of pre-NewSession history, exact
machine/pane/submission comparison for releasing a frozen batch, bz write
approval and one-change accounting, or the Claude launcher's helper
selection. I found no path that launches a deploy again during recovery.
I reviewed the detached lock and exit protocol statically. I did not
verify actual bz option semantics, Claude stream versions, installed deploy
output, filesystem crash behavior or client rendering.

**Hygiene hunt, master-server.**

* No general remedy here requires trusting a client to decide an effect, reading private deploy output into chat, or moving writes to a build or foreign cache directory. The ownership split worth preserving is one journal writer, one checked action per revision, an independently live deploy supervisor and a separate private output reader. I would rewrite the worker transitions and private drive boundary around those owners. A lint can police paths and constants, but correctness of rollback, refusal, receipt and recovery needs state-transition and failure-injection tests.

**Design hunt, master-server.**

The single short-host ownership check, the two transports feeding one worker, server-side held text, the session boundary separate from transcript retention, revision-bound decisions, durable attempts before effects, explicit unknown receipts, original launch identity checks, the model stop race handling and observation-only deploy recovery are valuable. The repeated live profile, route, layout revision, deployment and pane checks protect against changes over time. The opportunities above are to share the meaning of evidence and make the transitions explicit while keeping those checks at the points where they matter.
