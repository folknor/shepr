# Findings: drive, the JSON API, the project catalog and the CLI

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

## DRV-001 - A build or boot check can pass against a different server than the one that acts

**Defect hunt, drive-api.**

*The build check can succeed against a different server than the one executing the command*

High impact, high confidence in the race. Execution requires a replacement that understands the request shape.

`docs/drive.md` requires matching builds. In `src/cli/drive.rs::local`, ping checks the build and startup flags. `ApiClient::request` then opens a new connection to the socket path. Suspend the caller after ping, replace the server with a different build, then resume. A compatible-looking drive.start can launch on the replacement. The observed boot and build are absent from the request. In `crates/shepr-api/src/server/api_service.rs::route_request`, ordinary methods check stopping only. Even a replacement still restoring can queue the request. Only read checks the boot afterwards, too late for a mutation. A fresh offer normally protects prompt against replacement, but start has no equivalent guard.

The same split occurs in `src/cli.rs::send_request` for live detection and `src/cli/status.rs::print_full_status` for summary. Status can combine boot A's identity with boot B's counts. Keep the small cross-build controls unchanged. Bind ordinary requests to the expected boot and build at admission, using a request form older builds reject. Test replacement between probe and request.

**Defect hunt, client-remote.**

*Drive checks the build of an earlier process*

High confidence in the missing binding, conditional on replacement and compatible request shapes. docs/drive.md requires matching builds. Both boundaries that enforce this have a gap.

- shepr-remote/src/fleet.rs, DriveReceiver::discover verifies a candidate and sibling, then retains a pathname. DriveReceiver::send runs that path in another SSH command. Replace the install between commands. The hidden receiver in src/cli/drive.rs deserializes just Action and runs local. A replacement CLI and its matching replacement server can run a start for a caller of a different build. Project needs no server to demonstrate this.
- In src/cli/drive.rs, local checks a ping, then ApiClient::request opens a fresh connection in shepr-api/src/client.rs. A successor can take the socket between them. The DriveStart request has neither the observed boot nor the caller build. A replacement that understands the request can create the workspace. The extra ping for Read cannot protect a mutation. The same split in src/cli/status.rs, print_full_status, can combine A's identity with B's counts in one fleet row.

Carry the initiating build in the receiver envelope and validate it in the process consuming the action. Bind the API operation to the observed server at dispatch, using a method that cannot silently ignore the guard. For a summary, omit counts if identity changed. Test by swapping the receiver after discovery and the socket after ping independently. Never resend a mutation to resolve uncertainty. I found no replay loop in DriveReceiver::send.

**Hygiene hunt, drive-api.**

- Ping and request are separate connections. drive::local checks build and lifecycle first, checks boot again only for read, and turns any second ping failure into "server changed during read". src/cli.rs send_request checks only build, status.rs reads summary from a fresh connection. A replacement between calls can receive a request intended for the observed build, or mix one boot's identity with another's counts. A failed probe alone cannot establish replacement. Put an observed boot/build guard on matching-build operations and enforce it at dispatch, or return identity with observations. Test socket replacement between calls and preserve the actual second-probe error. Leave the small cross-build ping and conditional stop surface intact.

**Hygiene hunt, client-remote.**

- **Verification and execution are separate SSH invocations.** R/fleet.rs
  DriveReceiver::discover verifies a pair, then send runs the remembered pathname with only the
  action. src/cli/drive.rs Receive deserializes it and calls local with no caller build. A
  reinstall at that path between calls can execute a command of a compatible shape on a
  different build. R/machine_ssh.rs connect and attempt have a related gap for Start. R/host.rs
  writes its preamble and immediately calls ensure_remote_server_running. By the time the client
  rejects that preamble, a replaced installation can already be starting a daemon. Conditional
  stop independently protects a boot, not the installation. Conditional on an install race.
  Require the executing receiver to check the requested build before any effect, including
  Start, with a typed request or versioned invocation. Preserve the two raw preambles and the
  deliberately cross-build fleet status and stop. Script a fixture swap after verification.
  Never replay a drive request to recover.

**Design hunt, drive-api.**

*Bind operations to the observation that admitted them*

High confidence for the race window, unmeasured incidence. src/cli/drive.rs local pings for build, readiness and boot, then ApiClient::request connects again. api/server/api_service.rs route_request checks stopping for app requests but receives no expected build or boot. A replacement can answer the actual start between the two connections. Read alone pings again and compares boot. That check cannot protect a mutation already sent. src/cli.rs send_request and ensure_server_build_matches do the same two-connection build check for detect. src/cli/status.rs print_full_status can pair counts from a successor with the previous boot's identity through read_server_summary.

Use a typed observed server identity on same-build app calls that depend on a probe. Verify the expectation on the receiving socket before enqueueing and carry the answering boot in the result. Use an operation or envelope that an older receiver will refuse if it cannot honor the guard. The existing separate server.stop_if_boot method is a good precedent. Keep direct hook calls, cross-build ping and both stop methods distinct. A wait still needs its submission id even on the right boot. Never retry an ambiguous mutation.

**Design hunt, client-remote.**

An adjacent reporting race is visible in src/cli/status.rs print_full_status. read_server_summary opens a fresh connection after the status probe. Neither ServerSummary nor ServerSummaryJson carries a boot. A replacement's counts can be printed under the previous PID. Bind the internal summary answer to the observed boot and omit mismatched counts, keeping the external status shape intact. The same-build summary method can change independently of ping.

## DRV-002 - A previous Codex thread can lend its offer to the pane's new conversation

**Defect hunt, drive-api.**

*A previous Codex thread can lend its offer and receipt to the pane's new conversation*

High impact, high confidence in the state transition. I did not exercise interactive thread switching in the installed Codex.

The drive manual ties origin to the observed session and restricts offers to the original thread. In `crates/shepr-server/src/app/drive.rs`, consider a dev launch of Codex A. Exact notify evidence binds A and installs an offer. The owner switches to thread B in the same TUI. Dev has no session reporting hooks. A completion for B reaches `Session::codex_turn`, where the different id causes an early error. The saved offer, origin, accepted submission and reply for A all remain. With no persisted identity, `drive_read` accepts any non-Existing launch. Once the detector sees idle Codex, drive can show the old offer on B. `drive_prompt` consumes it and `queue_codex` sends to A. Its receiver stays open without any connection to the TUI. The queue may be picked up later. This is a misaddressed follow-up even though the queue command itself always uses the bound UUID.

There is a related inconsistency before the first notify. With a known current Codex id and no bound session id, the read filter treats any current Codex thread as matching the launch. Also, if persistence has no identity and the detector positively identifies a different agent, read still prefers the launch agent while taking state from the detected agent. `server/headless/endpoint_requests.rs` relies on this read for Follow.

Keep historical submission evidence distinct from authority to advertise a live offer. Require evidence connecting the displayed conversation to the bound thread for follow-ups. Auxiliary notify events also exist, so blindly switching to the latest notifying thread would be wrong. Preserve immediate opening of a pending launch separately. Test A, a thread switch without a runtime restart, then idle B, with and without hook identity.

**Hygiene hunt, drive-api.**

- server/app/drive.rs drive_identity asks current_session_identity_for_persistence. crates/shepr-detect/src/ownership/hooks.rs can return a persisted reference when current hook authority supplies none. drive_read also accepts no identity for any non-Existing launch and prefers the stored agent to the effective one, while state comes from the effective one. With a stored launch, no identity and another detected agent it can describe one agent with another's state. An idle same-kind detection alone can expose the old offer when identity disappears. This fallback matters in dev. I did not prove a real agent switch leaves that combination live. Model launch provenance, current observation and offer eligibility separately, with explicit invalidation on a known switch or runtime replacement. Test lost authority, another detected agent, same-agent thread switch, dev without hooks and restore. Keep exact submission evidence as the only acceptance path.

**Design hunt, drive-api.**

Use one typed view of the current binding in drive_observe, drive_read and drive_prompt. drive_identity takes current_session_identity_for_persistence from shepr-detect/src/ownership/hooks.rs, which can fall back to persisted identity, and flattens the reference into text. drive_read with no identity retains a launched session, prefers its agent, but takes state from whatever effective agent is present. It can thus describe one agent with another's state if those inputs diverge. The offer check does compare agents and requires real Idle. I did not establish that a mismatched pair arises during normal use. Distinguish live evidence, retained identity and launch-only knowledge explicitly. Keep the dev launch case working. Never use the presentation of Unknown as Idle to authorize a send.

## DRV-003 - Claude offers are advertised before the feedback connection exists

**Defect hunt, drive-api.**

*Claude offers are advertised before the feedback connection exists*

Medium impact, high confidence. This breaks the live Stop hook condition in `docs/drive.md`. Acceptance correctly stays unknown.

In `app/drive.rs::drive_observe`, the server stores a sender and spawns `deliver` before it has connected or checked the peer. `Session::offer` tests only whether the receiver has closed. In `crates/shepr-integration/src/drive.py` and `drive_common.py` the hook gives the API four seconds and abandons the listener on an unacknowledged observation. The API allows 15 seconds for app dispatch. After a five-second app stall, a queued observation can therefore install an offer for an already dead hook. A read and prompt drained before the delivery task runs can successfully consume it, replace the submission and lose the message without any possibility of delivery. Even a successful connect can precede the hook receiving the API acknowledgement.

Record the completion independently and publish a sendable offer only after the hook confirms readiness on the connected socket. Correlate readiness with that exact session and offer so a late connection cannot replace a newer turn. Keep disconnects after handoff uncertain and never retry.

**Hygiene hunt, drive-api.**

- drive_observe installs a Claude offer and spawns deliver before connecting or checking credentials. Session::offer tests only whether the oneshot receiver is open. A read can advertise it and drive_prompt consume it before a connection failure. hooks/drive.py also waits for the API acknowledgement before accepting, so even a connected stream can precede a hook abandoning the request. Publish a ready offer only after a handshake and recheck the same pane/session/offer generation. Test connect failure, late acknowledgement, replacement and disconnect. A ready offer still cannot prove receipt.

**Design hunt, drive-api.**

Separate the pure transition from the transport. Session::codex_turn and drive_observe currently spawn tasks directly. A Codex offer allocates a waiting task just to hold a thread string. Store the bound thread as the destination and spawn queue_codex only at consumption. Claude needs the live socket. Its sender is visible before deliver has connected or checked the peer, so !tx.is_closed() can briefly advertise a channel that will never work. Publish readiness after connection with a generation check against replacement or pane removal. Keep transport completion distinct from receipt. A queue can outlive the pane.

## DRV-004 - Clock order can discard the only receipt

**Defect hunt, drive-api.**

*Wall clock order can discard the only receipt and leave an obsolete offer*

Medium impact, high confidence in the comparisons. I did not measure clock corrections or hook scheduling.

`crates/shepr-integration/src/drive.py` assigns sequence with `time.time_ns()` when the async hook runs. `codex_notify.py` uses only the top 48 timestamp bits of the turn UUID, at millisecond resolution. Both Rust admission paths discard every observation with seq less than or equal to the last before checking the receipt. After a backward wall clock adjustment a later Claude turn can carry the exact pending text and still be discarded, including its new reply and offer. A delayed earlier Claude hook can also start later, receive a larger sequence and replace a newer reply. For Codex, two distinct turn ids at one timestamp compare equal. A dropped queue receipt leaves expected set, which suppresses all subsequent offers even when unrelated owner turns complete.

The manual calls last_reply the most recent completion and offers current. Missing evidence can legitimately leave delivery unknown. Here the server received evidence and threw it away. Separate duplicate event identity, exact receipt matching and ordering of the current offer. Test a later matching receipt with a lower clock reading and a delayed earlier notification. Verify the agent's ordering guarantees before relying on any other part of its UUID.

**Hygiene hunt, drive-api.**

- Claude seq is time.time_ns() sampled after starting the hook. Codex seq is the high 48 bits of a UUIDv7 turn, only millisecond resolution. Session rejects <= for both. Clock rollback can reject fresh observations, same-millisecond Codex turns collide, and a delayed Claude process can sample later for older work. The hook event and the clock are different sources of ordering. Prefer agent-supplied causal identifiers where available, track duplicates separately and leave uncertain ordering unknown. Inject equal times, rollback and delayed callbacks. No test can establish upstream ordering without an upstream contract.

**Hygiene hunt, agents-host.**

- **Codex ordering loses information.** codex_notify.py derives seq by shifting the turn UUID right 80 bits. Two distinct version 7 turns in the same millisecond yield equal seq. server/app/drive.rs Session::codex_turn rejects the second with <= even if the offer and receipt differ. valid_thread checks hexadecimal shape only while Python requires version 7 and normalizes via UUID. drive_observe also accepts only strictly increasing Claude wall-clock nanoseconds, with no hook clock reanchor. A backward step can suppress new offers. Use a shared validated identity grammar, separate deduplication from ordering, and require evidence of order when ambiguous. Test two distinct same-time turns, duplicates, reversal and a late earlier observation. Frequency unverified.

## DRV-005 - A drive wait can start a fresh poll after its budget expires

**Defect hunt, drive-api.**

*Wait can start a fresh poll after its budget expires*

Medium impact, high confidence. `docs/drive.md` specifies polling on the target for up to the requested seconds plus transport time.

In `src/cli/drive.rs::local`, remaining time is checked only after ping and read. When less than the 500 ms poll interval remains, the thread sleeps the entire remainder, then starts another ping and ordinary request unconditionally. A one-second wait can begin its final read after the second has elapsed. A stalled app can hold that read for the 15-second request timeout, turning an expired pending wait into a CLI error. This is additional target-side work even on a local socket. The client also gives each request its full independent connect and response allowances.

Keep the last matching pending status, check the deadline before each new operation and use the existing deadline-aware ping and request functions. Test expiry in the sleep and a stall on the last read. Preserve the difference between a matching pending observation and no observation.

**Hygiene hunt, drive-api.**

- cli/drive.rs local uses Instant::now and thread::sleep. The deadline is checked after ping and request, and a sleep that consumes the remaining budget is followed by a new poll. A last poll can add a 2-second ping, 5-second connect and 20-second response wait. DriveReceiver::send in crates/shepr-remote/src/fleet.rs adds SSH_COMMAND_TIMEOUT derived from status, not the drive stages. docs/drive.md does allow transport time. Define exactly which stages may run past the polling deadline, derive the outer allowance and pass a deadline into the existing request_until and ping_until methods. Inject clock and sleeper, as the API clock text rule encourages. Test an expiry during sleep and a stalled last poll without real waits. src/cli/drive/project.rs also directly samples Instant for supervised work.

**Design hunt, drive-api.**

The wait deadline is also weaker than its name. Action::budget caps seconds and local computes a deadline, but only check and sleep use the remaining time. A sleep can reach the deadline and then start another ping and request. api/limits.rs allows 2 seconds for ping, 5 for ordinary connect and 20 for ordinary response. A one-second wait can spend much longer in a single iteration. api/client.rs already has ping_until and request_until. Pass the common deadline capped by the normal per-call limits, check it before starting another poll, and distinguish exhausted wait from transport failure. Test expiry during connect, response and the last sleep.

## DRV-006 - Incomplete cowbell reports can produce a quiet result

**Defect hunt, drive-api.**

*Incomplete cowbell reports can produce quiet and exit 0*

Medium impact, high confidence for malformed or incomplete input. I did not establish that a particular cowbell release emits it.

`docs/drive.md` assigns incomplete checks to unknown. In `src/cli/drive/project.rs::assess`, actions and standings use a boolean predicate comparing indexed JSON values. Missing host or path silently compares unequal. Take a completed schema 2 dry report with exit 0, named selection containing only oak, empty notices and needs_you, and one oak upstream group with empty about and standings. Give its sole update action the target host but omit path. With the directory present, this is quiet. The action cannot actually be ruled unrelated. Missing selection.added also passes and silently removes sync_also_includes. The needs_you branch already treats missing subject fields more carefully.

Validate the minimal fields needed to attribute every relevant row and identify additional scope before declaring quiet. Preserve the supported case of a well-formed unrelated fleet fault. Extend the fixture tests by deleting one required attribution field at a time.

**Hygiene hunt, drive-api.**

- src/cli/drive/project.rs dry_run checks schema 2, mode and exit but assess indexes loose Values. For example, a completed exit-0 report with a matching selection, empty notices and needs_you, and a group containing actions [ {} ] and empty standings can produce quiet. Missing host/path just compares false. Unknown note severity can look non-fault, malformed notices can be ignored and missing selection.added silently omits the extra scope. Unknown subject kinds already fail closed. Decode the consumed fields into typed schema-2 records and return unknown for incomplete evidence. Extend completed_preview_is_scoped_to_the_target with malformed rows and missing scope. Keep the documented distinction between clean silence and proof of membership.

**Design hunt, drive-api.**

*Make preview evidence explicit*

High confidence in the internal behavior, medium in its impact on real cowbell versions. src/cli/drive/project.rs dry_run checks schema, mode and exit. assess then uses Value indexing for pieces of the report. A completed document with the requested selection, exit 0, empty notices and needs_you, and a group containing actions [{}] and empty standings can yield quiet for a present directory. The malformed action compares unequal to every host and path. Other malformed evidence returns None via ?. A malformed notice can also look irrelevant. These are divergent answers to what constitutes usable evidence within a single classifier.

Deserialize the relevant schema-2 fields into typed subjects, cells, notices and groups. Reject incomplete evidence needed for classification, distinguish an absent target row in a valid report from an unreadable row, and keep any raw document separately for display. Use a PreviewOutcome enum for quiet, attention, missing, changes and unknown. Keep the dry run on the caller. I did not verify whether the external tool can actually emit malformed rows.

## DRV-007 - Catalog construction can lose a conflict or publish half a source

**Defect hunt, drive-api.**

*Catalog construction can lose a conflict or publish partial declarations*

Medium impact, high confidence. These are distinct from the intended behavior for absent optional sources.

- In `crates/shepr-config/src/projects.rs::Catalog::hrafnar`, two host keys with the same short name cause an early return after copying global profiles and machines but before adding any projects. For example, desk and desk.example both register oak elsewhere and Programs contains oak. The ambiguity is visible only as an unknown source. The Programs entry stays startable even though the parsed matching host rows disagree with it. `docs/drive.md` says path disagreements block the name. Preserve conflicts for affected names while keeping unrelated sources usable.
- `Catalog::cowbell` mutates machines and fleet as it validates the manifest. An invalid later host, or a host with both only and skip, leaves earlier checkouts and builds published. All local path additions happen after that loop, so even a valid local host's conflicting path can be lost. The report can advertise a checkout for the local host while resolving its project solely from Programs. Stage the source before publishing or explicitly track which declarations are complete.
- `Catalog::load` flattens directory iteration errors and filters out all failed metadata probes under Programs. A directory entry with a symlink loop, for instance, silently disappears with no unknown indication. A registered path with the same failure gets null presence in the final pass. The manual promises unknown presence for failed checks and unknown sources for unreadable inputs. Distinguish failed probes from known non-directories.

**Hygiene hunt, drive-api.**

- Catalog::load flattens read_dir item failures and skips metadata errors and non-UTF-8 names in Programs. A stat failure thus removes one side of a possible path conflict, while a later stat error in the presence pass becomes None. Catalog::resolve synthesizes a fallback even when enumeration failed. Catalog::add treats a failed canonicalization of distinct spellings as conflict. src/cli/drive/project.rs directory turns a non-directory into failure while the listing calls it present=false. Carry per-source and per-entry observations including inaccessible and unsupported separately from absence and disagreement. Test dangling symlinks, failed enumeration, failed metadata and two aliases. Preserve independent usable sources and conservative conflict refusal.

- Catalog::hrafnar installs profiles and machines before checking duplicate host matches. cowbell mutates machines and fleet as it goes, before validating all hosts, root and user mapping. An invalid later host leaves earlier distributions in a source marked unknown and can skip sort/dedup. Its only/skip membership rule appears twice for fleet and local entries. Build a validated contribution before merging, or explicitly represent partial coverage. Use one membership predicate. Test invalid final host, repeated hosts/repos, both filters and reordered manifests. The empty global profile map plus unknown marker also differs from the manual's nullable-map shorthand.

## DRV-008 - The first accepted stop can miss the final save error

**Defect hunt, drive-api.**

*The first accepted stop can miss the final save error*

Low likelihood, high confidence in the concurrency gap. `reference/session-save-shutdown.md` promises the attempted save error to every accepted stopper.

In `crates/shepr-api/src/server/api_service.rs::stop_server`, the worker calls `server_stop.request` and only afterwards enters `wait_for_final_save`. The latter increments unanswered in `crates/shepr-api/src/stop.rs`. Deschedule the worker immediately after it wakes the app. A fast failing save and teardown can run through `wait_for_stop_answers` with zero unanswered. In `server/headless/lifecycle.rs::release_socket_after_save_observed`, a published result skips the fallback wait. The process can exit under the first worker. `crates/shepr-launch/src/stop.rs::send_stop_request` counts empty responses as accepted with no error, so the operator can see a clean stop.

The comment on wait_for_stop_answers accepts a second stop arriving after the wait. This interleaving needs only the original stopper. Acquire a reply obligation before publishing the stop signal and release it on every exit, including timeout and abandoned write. A barrier between wake and wait would make the gap deterministic.

**Hygiene hunt, drive-api.**

- API/server/api_service.rs stop_server publishes server_stop.request before wait_for_final_save increments unanswered in API/stop.rs. A scheduler pause in between allows even the first stopper to miss wait_for_stop_answers. The comment there accepts a late second stopper but assumes the first is protected. Route::StopAnswer also relies on a later manual stop_answered call and saturating_sub hides imbalance. Register an answer guard before signalling, release on drop including timeout, and test a barrier between admission and wait. server/limits.rs STOP_ANSWER_WAIT is 1 second versus a 5-second stream write allowance. reference/session-save-shutdown.md promises an answer to every accepted stopper subject to bounds. Record the actual window. crates/shepr-launch/src/stop.rs treats empty responses and some IO failures as accepted pending disappearance, so a lost final-save error can be invisible. Preserve compatibility with an explicit bare ok separately from transport loss.

**Design hunt, drive-api.**

- **Stop completion, high confidence.** api/stop.rs FinalSaveCompletion has completed plus optional error, wait_for_final_save returns Option<Option<String>> and a successful wait increments a debt paid manually by api/server/api_service.rs handle_connection after Route::StopAnswer. Use Pending or Finished(Result<(), SaveError>) internally and return a guard that settles the unanswered count on drop. ConnectionSlot in api/server/client_protocol.rs is the local precedent. Keep timeout distinct from successful save and keep the older bare ok stop answer. This proposal does not close the late-second-stopper race described in wait_for_stop_answers.

## DRV-009 - Socket writes do not enforce the overall deadline

**Defect hunt, drive-api.**

*Socket writes do not enforce the claimed overall deadline*

Medium confidence on practical impact, high on mechanism. `crates/shepr-api/src/client.rs::request_value_until` documents one deadline across connect, write and read. `request_value_on_stream_until` sets a socket send timeout once before serialization. `write_request` uses write_all and a separate newline write. A partial write can return progress and the next write gets the original timeout again. The deadline reader only takes over after the request is sent. The server similarly sets a single write timeout in `server/api_service.rs` and uses multiple writes for a response. A slowly draining peer can hold a worker past the stated bound even though a completely stalled peer times out. Large detection responses are a plausible case. I did not measure socket buffer sizes. Use an absolute deadline through partial writes, as the reader already does.

**Hygiene hunt, drive-api.**

- API/client.rs request_value_on_stream_until sets a relative write timeout once, ignores InvalidInput from setting it and then write_request uses write_all twice and flush. API/server/api_service.rs write_text_line similarly uses per-write SO_SNDTIMEO. Repeated partial progress can outlive the advertised overall deadline, and the ignored option error leaves no write bound. The client read side already uses LocalStreamDeadlineReader. Use an absolute-deadline writer as in crates/shepr-platform/src/client_stream.rs, including refusal and newline. Test slow readers making partial progress and option failure. I did not measure actual socket capacity or provoke kernel errors.

## DRV-010 - A failed deploy notice can prevent the requested stop

**Defect hunt, drive-api.**

- `src/cli/stop.rs` deliberately defers a remote stdout error until after the local stop. A running deploy makes `deploy_notice(paths)?` a second fallible output path before that stop. With stderr directed to a failing sink, the local stop is skipped, including after remote stops succeeded. High confidence. Preserve the warning error and still perform the requested stop.

**Hygiene hunt, drive-api.**

- src/cli/stop.rs deploy_notice knows the master subdirectory and running extension also used by server/app/master/deploy code and crates/shepr-paths/src/lib.rs deploy_record/deploy_running. It skips directory, entry and lock errors, conflating unknown with no active deploy. Conversely failure to write the advisory to stderr aborts the requested stop, including the local leg after stop_everywhere has already stopped remotes. Remote row stdout errors are deliberately deferred until after local_stop. Put running-record enumeration and tri-state evidence in the paths owner, distinguish a missing directory, and defer notice write errors the same way. Test an unreadable record and failing stderr with a fake stop. The scan also has no time bound before the actual stop budget starts.

**Hygiene hunt, client-remote.**

- **Deploy notice errors have opposite effects.** src/cli/stop.rs deploy_notice ignores read_dir
  failure, flattens failed entries and uses unwrap_or(false) on P/lib.rs deploy_running lock
  errors. Unknown becomes no warning. A failure writing the warning to stderr instead prevents
  the requested stop via ?, even after remote stops in stop_everywhere. A successful remote
  stop's stderr warning is discarded in R/server_lifecycle.rs. Return typed active, inactive or
  unknown evidence alongside the stop, preserve a warning delivery error independently of
  attempting the stop, and test unreadable locks, broken output and remote success. Do not
  expose private deploy output. Move master directory and running suffix construction alongside
  P/lib.rs deploy_record.

**Design hunt, drive-api.**

- **Stop command and output, high confidence.** src/cli/stop.rs Command allows all plus expected_boot even though src/cli/spec.rs excludes it and run_stop_command would ignore the guard on the fleet path. Use All or Local { expected_boot }. stop_everywhere defers remote stdout errors until after the local stop, yet deploy_notice(paths)? can still abort that stop on a failed stderr write after remotes have stopped. Single-host stop has the same warning dependency. Collect warning write errors independently of the requested stop and prioritize the actual stop result. I did not induce a broken stream.

## DRV-011 - Program prediction accepts overlapping wildcards and guesses the build layout

**Defect hunt, drive-api.**

- `crates/shepr-config/src/projects.rs::expand` accepts overlapping prefix and suffix for a single star. Pattern `ab*bc` selects directory `abc`, which cannot match because the literals need four bytes. This can add a spurious package or invalidate a whole program prediction. Require enough bytes for both literals. High confidence.

**Hygiene hunt, drive-api.**

- programs and bins reconstruct Cargo and brokkr selection with a partial manifest grammar. They assume ~/.cargo/bin, whereas crates/shepr-remote/src/discovery.rs also knows CARGO_HOME. Copy targets only count in three hardcoded home bin paths, and are skipped if source observation is unknown. include disables prediction and install_enabled=false returns before copy steps. expand matches prefix and suffix without checking they do not overlap (ab*bc matches abc) and skips symlink directories on wildcard expansion. bins takes file_stem even for a dotted src/bin directory. These are predictions, and observe deliberately reports mode bits per docs, not actual ability to execute. Prefer a declarative installation inventory from the build owner, or pin a supported subset and yield unknown outside it. Test custom install root, wildcard overlap, symlink, dotted directory and copy-only projects. I did not verify the external build tool's exact semantics.

## DRV-012 - A single project preview does the work of the whole inventory

**Defect hunt, drive-api.**

- `src/cli/drive.rs::local` enriches every project before retaining one for project preview. It also finishes the entire local inventory before starting any remote list calls. An unrelated stalled mount or blocking read of a project manifest can hold up all rows. The CLI has no local inventory deadline. Prefer resolving the requested entry first and isolating enrichment from machine discovery. This is a performance and availability observation, not a claim that all filesystem reads have a documented deadline.

**Hygiene hunt, drive-api.**

- inventory enriches every present project even in src/cli/drive.rs local Project, which only afterwards retains one entry. machines, fleet and global profiles remain for all projects. Catalog::local even for a plain start stats the entire root and registered paths. read_to_string, workspace member expansion, directory enumeration, package maps and resulting JSON have no local size or elapsed bound. A slow unrelated mount, FIFO manifest or large tree can stall a local command. drive list runs its local row before remote fanout. Split index, targeted resolution and optional enrichment, with explicit file, entry and aggregate limits, bounded blocking work and incomplete results. Test unrelated stalled project, large files, partial list and catalog overflow. The asynchronous profile lane protects the server loop only.

**Design hunt, drive-api.**

Keep program prediction in a separate enrichment module. src/cli/drive.rs local(Project) currently calls inventory on every present project before retaining one entry. An unrelated slow checkout can delay a single directory check. It still serializes all fleet data and global profiles. Enrich just the selected entry. A concrete prediction bug in expand is that pattern ab*bc accepts directory abc because starts_with and ends_with overlap. Require length at least the sum of both literal lengths. I did not compare the rest of this partial Cargo/brokkr interpreter to those tools. Preserve Unknown for unsupported constructs.

## DRV-013 - Profiled and plain starts take different dispatch paths

**Defect hunt, drive-api.**

- The comment in `server/headless/api_dispatcher.rs` says no socket method changes topology. DriveStart creates a workspace, and profiled starts commit later through `server/headless/names.rs`. Both routes invalidate the view by different means. The comment is stale. I did not establish a missed render.

**Hygiene hunt, drive-api.**

- server/server/headless/api_dispatcher.rs says no socket method changes topology. drive.start creates a workspace. server/server/headless.rs dispatch_api_request branches on profile presence before draining internal events, syncing titles, observing projection changes, creating an automatic workspace and using send_api_response. names.rs instead posts a completion that calls drive_start, marks the view on success and drops the reply send result. app/api.rs would pass None for every start if called directly. The comment is false today. I did not establish a missed repaint or a launch after shutdown. Give both paths one commit handler with the same lifecycle check, effects and reply handling. Test completion racing shutdown and a pane death with and without a profile. The typed workspace endpoint already models committed effects separately from success.

**Design hunt, drive-api.**

*Route by execution owner and settle workspace creation once*

High confidence in the split, medium in visible consequences. api/schema.rs define_methods already provides a sound single source for wire names, logging and socket versus app routing. Inside the app route, server/server/headless.rs dispatch_api_request intercepts Master and profiled starts. server/app/api.rs still has a Master error arm and calls drive_start(params, None) for everything that reaches its start arm. The profiled half is in server/server/headless/names.rs profile_start beside dictation vocabulary. It runs lookup in a bounded lane, then posts a closure to call drive_start and mark_view_changed directly. Ordinary starts drain internal events, synchronize titles, compare projection revisions and check automatic workspace creation. The two paths also answer through different send helpers.

server/server/headless/api_dispatcher.rs says no socket method changes topology. drive_start creates a workspace through app/creation.rs create_workspace_with_agent. app/api/workspaces.rs handle_workspace_create turns the same WorkspaceCreationOutcome into EndpointEffects. app/api/endpoint.rs treats membership changes as immediate PTY source changes and server/headless/endpoint_requests.rs reconciles locations and syncs focus. Drive discards the creation outcome after obtaining the root. The paths already disagree on how to settle the same mutation. A newly added headless workspace may have no viewers, so I am not claiming a demonstrated focus or resize bug.

Give the headless dispatcher an explicit preparation route and a common commit for both starts. Extract the bounded filesystem lane facility from names, preserve fresh uncached lookup, and return a prepared launch or typed failure. Feed the committed workspace effect to one settlement routine with optional requester navigation. Never navigate a client because a drive workspace appeared. Keep shutdown admission and response completion explicit. Test both launches with attached clients, a pending pane death, lookup delay and shutdown. App-only tests cannot reach the profiled dispatch.

Move endpoint-only layouts, workspace, pane copy, geometry, cwd and navigation out of app/api into an endpoint module. Move panes/reports to JSON integration handling, and session.rs ProjectionInput beside app/agents.rs and shell projection. Today panes.rs imports two protocols and reports.rs receives its JSON vocabulary through use super::*. Split panes/tests.rs along copy, geometry, focus and launch behaviors. Keep the shared projection revision observer and typed effects on errors. A refusal can follow a real mutation.

## DRV-014 - Drive describes an agent by the workspace's construction directory

**Defect hunt, drive-api.**

- Drive list and read use the construction directory from `Workspace::identity_cwd`, as does the shell projection. Git and blank workspace rename use `resolved_identity_cwd`, which follows the root pane. A manual agent started after changing directories can therefore be described by an older directory. The manual explicitly calls this workspace identity. I would distinguish it from the agent's working directory when interpreting an approval, without treating the difference alone as a proven drive contract violation.

## DRV-015 - A start's project means a name in one place and a path in another

**Hygiene hunt, drive-api.**

- The same DriveStart.project string means a name in src/cli/drive.rs Action::Start and an absolute path by the time server/app/drive.rs drive_start receives it. Action::method converts it using the receiver process's HOME, XDG and hostname. An unprofiled socket request only needs an AbsolutePath. It can use a path that the catalog would refuse as conflicting. A profiled socket request goes through server/server/headless/names.rs profile_start, which loads another catalog under the daemon's environment and checks membership by path, under any name. Thus the name can cease to refer to that path while an alias still does. The JSON fixture in API/schema/drive.rs actually supplies /project. This is a contract split on a trusted socket, independent of access control. Separate a named request from an internal resolved launch. Resolve the exact name once on the owning server off the loop, compare any displayed path and profile there, then pass only that resolved type to creation. Test two names for one directory, remapping between list and start, conflicting registries and different client/server homes. Preserve the documented fallback and child-side chdir check. shepr-pty/src/command.rs agent already calls require_cwd.
- src/cli/drive.rs local also attaches the CLI's inventory to the server's workspace list. It can advertise an unusable profile or miss one the daemon can read. A serverless project preview genuinely needs a local loader. Share an explicit catalog context across the two entry points and return the host identity with the inventory. Test that a named preview and list use the same fixture inputs. Do not make preview depend on a running server.

**Design hunt, drive-api.**

*Make resolved projects and profiles first-class*

High confidence. The same DriveStart.project string names a project in src/cli/drive.rs parse and an absolute directory after Action::method. project_path drops PathBuf into a String. server/app/drive.rs drive_start rebuilds AbsolutePath. An unprofiled direct JSON request accepts any absolute directory. A profiled request asks Catalog::effective_profiles for any present entry at the same path. Neither operation can still identify which catalog key was selected. An entry that moves between listing and launch can be silently selected at its new location even with an unchanged expected_profile. I did not establish whether direct absolute-path starts are intentionally a separate capability.

Use ProjectName for the target lookup and a resolved project carrying key, absolute path and provenance for launch. If explicit absolute directory starts are desired, name them separately. Keep the target responsible for its own registry, retain Programs fallback and conflicting-path refusal, and make a changed listed path observable when the caller depends on that listing. The final chdir is a necessary recheck. shepr-pty/src/command.rs agent already calls require_cwd, so the fresh shell's fallback does not accidentally apply to drive.

## DRV-016 - The guide overstates the Codex read-only default

**Hygiene hunt, drive-api.**

- No profile bypasses profile_args entirely, including approval, summary and sandbox switches. docs/drive.md says omission uses agent defaults, then describes Codex as taking read-only by default and never approval. Qualify the latter as profiled launches. Pin separate argv fixtures for bare, profiled default and workspace-write. Keep profile defaults out of a second prose-only policy.

## DRV-017 - Profile starts share the name service's lanes and errors

**Hygiene hunt, drive-api.**

- Profile work shares the name service's eight lanes and NAME_LOOKUP_TIMEOUT (3 seconds). names.rs Service::lane and lookup collapse saturation, poisoned lock, spawn failure, timeout and dropped work to unavailable. profile_start maps this to InvalidRequest like bad settings. A slow mount can occupy a lane beyond the timeout by design. Keep that bound, distinguish transient infrastructure failures from bad input, and give launch its own explicit budget or document the coupling. Inject a blocked reader, a full lane table and a spawn error. Keep refusal before launch distinguishable from unknown delivery.

**Hygiene hunt, voice.**

- **Profile starts compete with dictation.** N profile_start uses the same eight-key map and three-second lookup wrapper as vocabulary refresh. Eight slow unrelated directories can refuse a launch as InvalidRequest "Profile lookup unavailable". Poisoning, capacity, spawn failure, worker death and timeout all collapse through .ok() and Option. name_query similarly returns Unavailable and unknown ["names"]. Separate launch and speech admission, distinguish refusal from malformed parameters, and emit bounded reason counts without prompts. Test launch amid saturated name reads and channel loss. Holding the owned lane guard across blocking work is deliberate for quarantine, and the cache mutex itself is released before IO.

## DRV-018 - Launch failures lose their stage and cause

**Hygiene hunt, drive-api.**

- server/app/creation.rs create_workspace_with_agent launches before commit. A refused commit drops the runtime after the child could have started. drive_start erases all creation errors into "cannot create agent pane", including ID exhaustion before launch. The CLI maps ServerUnavailable to unknown for sends. Preserve the stage and safe cause, distinguish definitely unlaunched from possibly executed, and keep unknown for the latter. Test both failure points with a fake launcher. The typed workspaces.rs handler already retains the creation error. server/app/pane_launch.rs records a later start failure but DriveStatus only reports Failed, with no reason. Include a bounded failure category. The mux spawn log in crates/shepr-mux/src/pane/runtime/spawn.rs launch_inner names inherited_command.program() even after cmd.agent selects a different program. Log the selected executable role without argv and assert it in a fixture.

## DRV-019 - Follow-up transport results are dropped

**Hygiene hunt, drive-api.**

- drive_prompt consumes the channel before transport. deliver drops connect, credential, read, write and timeout details. queue_codex drops spawn errors, nonzero status and timeouts, discards stderr and has no completion path to the session. A missing codex executable can thus look like an indefinitely pending submission. codex_turn with an outstanding unmatched submission withholds further offers, whereas Claude installs a new one even without a match. Make those distinct policies explicit in the session reducer. Return typed transport results keyed to the submission, log safe stage, pane and result, and test missing executable, early EOF, nonzero exit and late results after replacement. Never turn transport success into acceptance or replay an uncertain send.

## DRV-020 - The Codex queue command runs with a different path and directory from the launch

**Hygiene hunt, drive-api.**

- queue_codex runs a literal codex from the server's PATH with cwd /, while launch uses Agent::executable() in the project. Relative PATH components, project-specific wrappers, a changed installation or different config discovery can give different binaries or queue state. Confirming which Codex versions use cwd for this would require external testing. Pin the launch executable and required environment in a queue adapter, explicitly document cwd policy and test a fake tool in two directories. Tokio command.status under timeout with kill_on_drop also gives no explicit process-group or concurrency budget. Replacing a session cancels a waiting receiver but cannot recall a dequeued child. Use the existing supervised child machinery or an equivalent bounded runner and test slow overlapping queues. I found no proof of unbounded retained session entries after ordinary pane removal.

## DRV-021 - Drive sessions are a second lifecycle map beside pane runtimes

**Hygiene hunt, drive-api.**

- Sessions is a second lifecycle map beside terminal_runtimes. server/app/runtime.rs shutdown_pane_runtime removes both, pane_launch.rs LaunchOutcome::Failed removes only the runtime, Sessions::launched mutates any entry by pane, and drive_read overlays terminal.start_failure on the stored launch. Retaining the failed submission for wait is useful. Encode failed-with-receipt separately from a live session holding a sender. Test failed launch, placeholder closure and replacement, including that an old sender cannot survive. Submission::message similarly relies on calling before observe clears expected and uses expect. Split prepared text from pending/accepted evidence with a consuming constructor. No current operator-triggered panic established at that expect.

## DRV-022 - Thread and turn ids are validated differently by the hook and the server

**Hygiene hunt, drive-api.**

- hooks/codex_notify.py requires UUIDv7 thread and turn, canonicalizes via uuid.UUID, uses the last input only and expects codex-tui and agent-turn-complete. server/app/drive.rs valid_thread claims canonical UUID but accepts uppercase hex and any version or variant in the dashed shape. drive_observe checks only 32 hex digits for either offer and takes seq independently. The Rust codex_turn test even uses "one" and "two" past that boundary. Parse typed observations once, derive the Codex order from the validated turn and test real Python output through Request and drive_observe, plus invalid versions, upper case, auxiliary threads and missing fields. Keep the current exact first-message and bound-thread checks.

## DRV-023 - Receipt search assumes a transcript window and exact wrapper

**Hygiene hunt, drive-api.**

- hooks/drive.py receipt assumes a final 1048576-byte JSONL window, exact human or task-notification origin, prompt and session fields and a literal English Stop feedback wrapper. A long turn can push the evidence out, a malformed later row aborts the scan, and seek followed by unbounded read can include subsequent growth. removesuffix accepts a missing closing wrapper. Require the complete wrapper for that evidence kind, cap the actual read, and fixture absent suffix, partial last row, oversized turn and exact whitespace. Keep missing evidence unknown. The format and Codex payload assumptions need captured versioned fixtures, not a claim of universal support.

## DRV-024 - The submission envelope and hook protocol are written several times

**Hygiene hunt, drive-api.**

- hooks/drive_common.py submission and server/app/drive.rs Submission::new independently implement the tag, UUIDv4, nonblank, control and UTF-8 size rules. Server limits, Python, src/cli/spec.rs help and docs/drive.md all spell 4096. Rust generates the UUID manually using two ambient unpredictable_token calls and erases their error. Python hardcodes offsets and length. External hooks need standalone code. Generate constants from a shared contract and pass deterministic IDs into the reducer. hooks/drive_test.py and the Rust exact-evidence tests cover parts separately. Add one shared corpus crossing both directions, including tabs, newline, multibyte boundary, noncanonical UUID and controls. Retain the underlying entropy error in a safe local diagnostic.
- API/schema.rs owns method names and RequestId, yet src/cli/drive.rs uses "cli:drive" for all calls and drive_common.py, drive.py and codex_notify.py spell drive.observe, claude-stop, codex-turn, source names and the ok envelope. The ordinary pane report path in server/app/api/panes/reports.rs uses ReportOrigin::parse, drive_observe uses string comparisons. The abstract address prefix is duplicated in Rust, Python and drive_test.py. Generate a standalone hook contract at embedding or enforce it with a Rust socket fixture that actually parses the hook request and responds with the production encoder. Add drive to Request constructors and distinguish method labels from per-request correlation.

**Hygiene hunt, agents-host.**

- **The drive scripts are a separate handwritten protocol.** integration/drive_common.py submission repeats server/app/drive.rs Submission::new and server/limits.rs DRIVE_PROMPT_BYTES (4096), tag syntax and control policy. observe repeats api/schema.rs drive.observe. drive.py and codex_notify.py handwrite pane variables and official sources. drive.py and server/app/drive.rs drive_observe repeat the abstract socket prefix and 16-byte versus 32-hex offer size. integration/lib.rs claude_drive_hook gives 86400 seconds, drive.py uses 86390 after accept, 5 for accept, drive_common.py uses 4 for socket operations and server DRIVE_IO is 3. These are different phases, with no single total deadline. The scripts must be inline. Render a shared protocol description into them, derive phase allowances from one budget and extend drive_test.py with Rust-produced boundary vectors, delayed acknowledgement and expiry. Keep exact receipt evidence.

**Design hunt, agents-host.**

drive_common.py submission repeats the envelope, UUID spelling, byte cap and text restrictions of shepr-server/src/app/drive.rs Submission::new and uuid plus src/limits.rs DRIVE_PROMPT_BYTES. The 4096 limits agree today. drive.py and codex_notify.py hardcode sources and environment keys, and lib.rs claude_drive_hook takes a free string supplied by registration.rs as "release" and app/drive.rs as BuildProfile::Dev.marker(). Type that argument as BuildProfile. Generate shared literals and boundary cases from a lower-level submission contract, including multibyte limits and disallowed controls. Keep the server's exact receipt comparison and the hook's refusal to forward unrelated text. They are independent checks of the same submission.

**Design hunt, drive-api.**

*Keep the hook envelope contract in one place*

High confidence. server/app/drive.rs Submission::new and uuid, server/limits.rs DRIVE_PROMPT_BYTES, integration/drive_common.py submission and src/cli/spec.rs drive_command independently encode parts of the same envelope and prompt limit. The current 4096-byte limits agree. Python validates canonical v4 syntax and Rust generates it. integration/lib.rs claude_drive_hook sets 86400 seconds while integration/drive.py uses 86390 seconds for the client read. The shorter timeout leaves a margin, but its relationship to the outer timeout exists only in the literals.

Define the byte limit, tag format and hook timeout policy once in shared drive vocabulary or the integration asset builder. Generate embedded constants for both hooks and help. Keep independent validation where data enters each runtime. Pass actual Rust-generated tagged prompts and boundary cases through the existing integration/drive_test.py harness, which today constructs its own example tag. Keep provider-specific extraction separate. Claude checks main session and prompt id, Codex takes only the last input. Searching older inputs for a match would change the proof.

## DRV-025 - The two Claude hook gates exclude different sessions

**Hygiene hunt, agents-host.**

- **The two Claude gates differ.** templates/decoders/claude.gate.sh and claude.py exclude background sessions, presence of CURSOR_VERSION even empty, and cursor_version in the payload. drive.py duplicates background markers but checks truthiness of CURSOR_VERSION and omits the payload check. An event can reach the Stop offer path while excluded from identity reporting. Server matching remains a separate guard. Generate the common exclusion predicate or pin intentional differences with a matrix of both reporters.

**Hygiene hunt, drive-api.**

- Environment filters already disagree. hooks/assets/claude/shepr-agent-state.sh rejects CURSOR_VERSION by presence and cursor_version in the input. drive.py checks only a truthy environment value. Both duplicate background, pane, profile and subagent checks. codex_notify.py checks SHEPR_ENV but no profile marker. Its invocation-local installation differs from Claude's shared registration. hooks/registration.rs supplies literal release while dev uses BuildProfile::marker(). Define the exact per-agent matrix including empty and missing values, generate the shared checks or run each asset against the same fixture matrix. hooks/drive_test.py copies os.environ and adds four markers without clearing the Claude and Cursor exclusions. Explicitly set/remove these in the fixture and test inherited background markers.

**Design hunt, agents-host.**

*Drive reporters bypass parts of the generated contract. High confidence on divergence, medium on impact*

shepr-integration/src/templates/decoders/claude.gate.sh and claude.py decide whether a Claude session belongs to the pane. drive.py main independently excludes background kinds, job directories, subagents and Cursor. The session decoder rejects the presence of CURSOR_VERSION even if empty and rejects cursor_version in the payload. Stop uses a truthy environment value alone. A payload carrying only cursor_version can therefore pass one gate. I did not confirm Cursor emits that Stop shape. Keep event-specific evidence distinct and generate the shared exclusion predicate for both.

## DRV-026 - Hooks assume different Python interpreters and encodings

**Hygiene hunt, agents-host.**

- **Interpreter and locale assumptions differ.** actions.rs searches the server PATH for any execute bit on python3 by inspecting asset text for a command substring. templates/shell_hook.sh uses the agent PATH, while lib.rs hardcodes /usr/bin/python3 -I for both drive reporters. A PATH-only Python can satisfy the warning probe and leave drive unusable. drive.py uses str.removesuffix on feedback and prints non-ASCII text through stderr's encoding. A missing method or a lossy encoding can leave delivery unknown. Declare interpreter requirements on registrations, check the actual command with platform execute access, and write exact UTF-8 feedback bytes. Test different PATHs, an unusable executable and non-ASCII feedback with a constrained stream encoding. docs/config.md already names the fixed drive path.

**Hygiene hunt, drive-api.**

- hooks/lib.rs embeds /usr/bin/python3 -I in both commands, the shell state asset uses PATH python3 and the Rust test harness invokes PATH python3 before running the absolute commands. Python without str.removesuffix can lose feedback receipts. Claude assumes shared Linux abstract socket namespace and native 3i credentials of length 12, compares getuid() while Rust checks effective_uid(). Another namespace or differing IDs can prevent delivery. Pin and check the interpreter capability and peer rule once per installation/launch, use struct.calcsize, and test unavailable interpreter and peer mismatch. docs/drive.md already states the absolute interpreter requirement. No host provisioning change proposed.

## DRV-027 - Hook wait times are spread over five files

**Hygiene hunt, drive-api.**

- Time budgets span hooks/lib.rs timeout 86400, drive.py accept 5, feedback 86390 and line 65536, drive_common.py socket 4 and reply 4096, server/limits.rs DRIVE_IO 3 for both connection/write and queue, and API/limits.rs app wait 15. The hook can give up while its report is still queued. The 10-second margin does not include a bound on transcript processing or all per-operation socket waits. Both Python main wrappers swallow every Exception. Derive the waits and wire sizes from an explicit hook budget, with a short injected test budget. Emit bounded stage codes through an appropriate diagnostic channel, never arbitrary stderr that Claude could interpret as feedback. Test failure before and after observation and preserve exit 2 exclusively for deliberate wake.

## DRV-028 - Hook input and replies are unbounded and failures silent

**Hygiene hunt, agents-host.**

- **Unbounded input and silent failure.** templates/hook_kit.py reads stdin to EOF, drive.py uses json.load on stdin and seeks near transcript EOF then reads without a hard length. A growing transcript can exceed the intended MiB. drive_common.py limits the reply line but serializes unbounded incoming reply text first. Exceptions in both drive entry points disappear. Bound actual reads and encoded fields, refuse partial evidence, record safe failure classes where observable on the server. Keep agent stdout/stderr clean except the deliberate Stop feedback. Test oversized input and a growing stream, including no receipt on truncation.

**Hygiene hunt, drive-api.**

- drive_common.py serializes the whole reply with default JSON ASCII escaping. A large non-ASCII reply can exceed the 1 MiB protocol request cap and lose the receipt and offer too. Codex must first fit its event in a single exec argument, including prior input messages. That host-dependent limit can fail before Python starts. Bound optional reply separately before encoding, preserve exact receipt, report truncation and test encoded byte size. A missing notify invocation requires external agent evidence. server/limits.rs MASTER_OUTPUT is 128 KiB for the entire CLI result, so even a valid smaller observation can fail on the next hop.

## DRV-029 - A long previous reply can cost a follow-up its submission id

**Design hunt, drive-api.**

*Give each send a small, independent answer*

High confidence. In server/app/drive.rs, drive_prompt takes the offer, sends the tagged message, installs the new submission and returns drive_read. That read clones session.reply, which can still be the preceding turn's entire answer. Start also returns a read. Every wait polls the same read. api/schema/drive.rs explicitly allows last_reply to predate submission.

There is a concrete size mismatch. integration/drive.py puts last_assistant_message in drive.observe. The initial line cap in api/limits.rs and shepr-protocol/src/limits.rs is 1 MiB. A 150 KiB plain ASCII Claude reply fits easily. There is no smaller cap at Session. src/cli/drive.rs Report::render serializes the full DriveStatus. server/app/master/process.rs drive reads at most MASTER_OUTPUT plus one byte, rejecting anything above 128 KiB before extracting the link or parsing any fields. Even Show removes the reply and offer only after that check. A successful follow-up after that reply can lose the only answer naming the new submission. A wait can lose an exact positive receipt alongside a large new reply. No transport fault is needed. I have not measured typical agent output sizes.

Introduce separate results for submission, receipt observation and pane inspection. Return the pane, original launch id where applicable, new submission id, launch state and any required profile facts on a send. Ask for the exact submission when polling and return a bounded result even when another submission superseded it. Keep the full reply available on explicit read. Give the Master adapter an explicit bounded projection for large evidence with an omission or truncation indicator. Select the Show projection before serialization. Preserve the human CLI fields where desired by projecting separately. Never recover a lost id by resending. Test with a previous reply and a current reply each larger than MASTER_OUTPUT, including JSON escaping.

This also removes a type hole. In src/cli/drive.rs local, any DriveList result can satisfy a Start or Wait, and a Drive result can satisfy List. api/client.rs checks the envelope id, but every drive request uses "cli:drive". There is no method/result check here beyond that broad match. Model each operation with its expected answer, as ping_until and server_summary_until already do. Have app methods return domain results and wrap them in ResponseResult at dispatch. There is no reason for drive_prompt to destructure a ResponseResult from drive_read with unreachable!().

## DRV-030 - What is known about a delivery is decided in several places

**Hygiene hunt, drive-api.**

- Action::delivery_at_stake includes Wait. A wait ping failure yields failed, a request refusal after ping yields unknown even for InvalidPaneId, discovery failure yields failed and a lost receiver reply yields unknown. The current request is observational throughout. For start/prompt, ordinary ApiClient::request also discards the connect-vs-request distinction that ApiClientDeadlineError retains. Define operation failure and delivery knowledge separately, then render the documented outcome and exit consistently. Table-test before-connect, explicit refusal, timeout after write, changed submission and failed launch for each action. Keep unknown delivery non-retryable.

**Design hunt, drive-api.**

*Decide delivery knowledge once, separately from command success*

High confidence. The question is what the caller knows about a particular send after a failure. The answers are split across these sites in src/cli/drive.rs.

- Action::delivery_at_stake includes Wait. Report::lost and remote_error after send set unknown for Wait. check returns unknown on a replaced submission. local excludes Wait from the definite rejection branch for pane errors.
- The ping inside that same polling loop uses Report::failed on a missing, starting, stopping or mismatched server, even after earlier polls. remote uses remote_error(error, None) on discovery failure, which likewise says failed for Wait. The caller can lose contact just before the ping or just after it and receive opposite verdicts. Failure to send a wait says nothing about delivery of the earlier prompt.
- check decides when to stop polling. Report::render decides again whether a status means failed, accepted or unknown and independently returns a bool for the exit code. The two agree for current well-formed, matching statuses. The wire permits Accepted without a submission and a failed launch alongside Accepted. server/app/master/policy.rs accepted rechecks machine, pane, submission, outcome and absence of error. Keep that correlation check at the consumer.
- server/app/master/process.rs execute even rewrites failed to unknown for a project preview. Here the missing fact concerns freshness. The same outcome string is doing a third job.

Make the receipt result a closed choice of pending, accepted, launch failed, superseded or unavailable for a specific submission. Give the operation a separate success or typed failure. Derive the public outcome and exit code together from those facts, with an explicit branch for an observation that could not be made. Preserve timeout with unknown and no command error, and unknown with a command error for lost contact. Only positive matching evidence can produce accepted. Only a definite refusal before handoff or evidence of launch failure can establish failure of a send.

api/error.rs currently discards even its typed PaneNotFound payload in into_body. server/app/drive.rs invalid folds stale offers, restore choice, invalid text, profile changes and missing launchers together. server/server/headless/names.rs profile_start classifies a lookup timeout, thread creation failure, exhausted lanes and bad settings as InvalidRequest. api/server/api_service.rs dispatch_to_app_result uses ServerUnavailable both for a queue closed before admission and a dropped reply after admission. src/cli/drive.rs local guesses certainty from four error codes, then drops the code. Keep a machine-readable reason and stage through the socket error and Report. A typed pre-dispatch refusal can be definite. A lost reply after dispatch stays unknown. Keep the API's ability to carry an unfamiliar cross-build error code. Avoid reflecting prompt text in diagnostics.

## DRV-031 - One session struct models three different conversations

**Design hunt, drive-api.**

*Model the two conversations and their evidence directly*

High confidence. server/app/drive.rs Session permits an arbitrary Agent, optional string id, optional origin, launch enum, bare sequence, optional pair of token and channel, optional Submission and optional reply. These fields encode three very different states.

- Claude has a known session id, from a launch or an existing integration. A Stop can offer a new feedback channel even without a matching receipt.
- An unbound Codex launch must have a pending tagged message. Only an exact receipt can bind its original thread.
- A bound Codex thread can report an owner's newer reply while a queued send is still pending. It must withhold the next offer until confirmation.

Split these variants and keep the common pane facts separate. Carry a LaunchOrigin with its original id and profile, and a Pending { id, envelope } or Accepted { id } submission. Today Submission::message must expect a field that observe clears, and drive_read infers acceptance from its absence. Use distinct SubmissionId, OfferId, ClaudeSessionId, CodexThreadId and TaggedPrompt types. origin and submission can share SubmissionId because they really are compared. A receipt on DriveObservation is the entire tagged message, not the id called a receipt in parts of the interface. Make that evident in the field type. Keep opaque Debug on all sensitive wrappers.

DriveObservation in api/schema/drive.rs also gives both producers the same source, session, offer and seq primitives. integration/codex_notify.py validates UUIDv7 thread and turn, uses turn.hex for the offer and the high 48 bits for sequence. integration/drive.py uses random hex and time.time_ns(). drive_observe accepts any 32 hex characters and valid_thread checks only hyphens and hex digits. The server will accept an unrelated sequence and token, or a UUID of another version, which the bundled Codex producer would never construct. The server and hook both need to check input. They lack one definition of a valid turn. Decode provider-specific observations, derive the Codex comparison key from the turn, and keep Claude's wall clock in its own type. Two distinct turns in one millisecond compare equal today, and a backwards Claude clock can suppress a later observation. I did not verify provider ordering guarantees. Treat ties as ambiguous unless a reliable order exists. Do not order random UUID suffixes as a substitute.

Test the state machine with sequences of observations, replacements, closure and delayed completion. The existing codex_binds_on_exact_launch_and_requires_the_same_thread_for_later_turns calls the inner method with tokens like "one", bypassing admission. The Claude single-use test installs a sender by hand. Keep focused tests but add a path from decoded valid reports through consumption and replacement.

## DRV-032 - Any drive result is accepted as the answer to any action

**Hygiene hunt, drive-api.**

- local accepts a DriveList response for any action and a Drive status for List. remote parses any Report without checking that it answers the requested action. Report::render can turn such a mismatch into exit 0. A malformed accepted status with no submission also leaves acceptance and outcome disagreeing. Detect and ping already check result variants. Pair requests and legal answers, validate returned pane and submission where known, and test swapped responses through both hops. Preserve read's boot check and check's exact submission comparison.

## DRV-033 - The catalog resolves home, config root and hostname separately from its callers

**Hygiene hunt, drive-api.**

- Catalog::local takes home but resolves XDG config through ambient env::read_path and samples host_names. A supplied home need not match the fallback HOME the environment helper sees. src/cli/drive/project.rs directory samples the hostname again. crates/shepr-config/src/claude.rs token_command repeats the XDG rule and hrafnar/config.toml path. Its select compares lowercased Unicode short names, Catalog::hrafnar compares ignoring ASCII case, and cowbell requires exact host strings. Duplicate matching hrafnar hosts cause login error versus unknown catalog. Keep separate validation for optional discovery and login, share one resolved host and paths object, and test FQDN, case, duplicate short names, absent HOME and invalid XDG. Preserve external tool-specific host rules where required. docs/config.md explicitly keeps these registries separate from startup validation.

## DRV-034 - Project paths assume one home layout and a partial expansion grammar

**Hygiene hunt, drive-api.**

- Catalog::load, resolve and deployments separately construct Programs, Programs/PROJECT and Programs/deploy/deploy.toml. cowbell assumes Programs/cowbell/cowbell.toml and rebases a host user under /home by stripping /home/<default user>. A root elsewhere with a users override returns unknown, a matching prefix on a host whose actual home is elsewhere can predict the wrong directory. Unvalidated absolute user strings can replace the join base. registered rejects dollars in a plain absolute path but accepts ~/a/$OTHER or ${HOME}/$OTHER as literal tails. These are layout and grammar assumptions. Centralize paths and supported expansion, refuse unsupported remappings with a reason, and fixture nonstandard homes, alternate roots, double slashes, literal dollars and mixed expansion. I did not check cowbell's own grammar.

## DRV-035 - Unknown catalog sources are free strings that also control profiles

**Hygiene hunt, drive-api.**

- catalog read<T> maps all IO, decoding and TOML errors to None. unknown is a Vec<String> mixing registry labels, "deploy target" and CLI-created "home". inventory and effective_profiles both search for the exact string "hrafnar" to disable profiles. A single invalid hrafnar project name added via add can therefore suppress unrelated profiles. Unknown names can repeat without identifying the affected entry. Return typed source states and sanitized path/category, never TOML lines. Test a bad unrelated project, unreadable layer, conflict and missing registry independently.

**Design hunt, drive-api.**

*Separate catalog evidence, lookup and prediction*

High confidence. config/projects.rs is a registry reader, host selector, conflict resolver, deploy destination sanitizer, layer loader, workspace glob expander, binary predictor and installed-file observer. Its public Catalog is also the remote report. Unknown source names are strings. Catalog::inventory, effective_profiles and server/server/headless/names.rs Index construction each search for the exact string "hrafnar" to decide whether global profiles are trustworthy. They agree today. A diagnostic spelling is a control input. Catalog::cowbell mutates machines and fleet before validating all machines and the local root. Failure can leave a partial distribution alongside an unknown marker.

Give each reader a typed partial result and source-specific diagnostics. Merge into a project index with explicit resolved, invalid and conflicting paths. Record registry availability as data with a single profiles_available decision. Distinguish missing, non-directory, inaccessible and present. Catalog::load maps non-directory and missing to Some(false), while src/cli/drive/project.rs directory fails on a non-directory and reports false for missing. Preserve the extra information and let listing and preview choose their presentations. Rechecking metadata near preview is sensible. Derive one serializable projection that keeps raw deployment destinations and TOML diagnostics private.

## DRV-036 - Private deployment names use an unstable hash and can leak elsewhere

**Hygiene hunt, drive-api.**

- Deployment::target uses a dot as the privacy boundary and DefaultHasher for history identifiers. An undotted host goes through as an alias and a dotted alias is hidden. The hash algorithm is not pinned across toolchain updates. A literal alias shaped like a private identifier shares that namespace. Catalog::hrafnar and cowbell put raw machine names in machines and fleet, so the masking applies only to the deploy field, not all occurrences of a host. Use a stable versioned mapping with distinct alias/private forms and test the whole serialized projection with the same dotted host in both registries. This is a possible disclosure route, not evidence of any real address in chat.

## DRV-037 - Preview trusts the caller's cowbell and compares little evidence

**Hygiene hunt, drive-api.**

- Preview uses cowbell from caller PATH in / and trusts that installation's schema while the catalog reads a fixed checkout on the target. A missing program or different schema produces an error, a different manifest can still yield quiet. The probe sends only short host and presence as assessment inputs, not account or resolved root. docs/drive.md notes this limitation. Carry available directory and account evidence separately and test the same short host with different roots. Do not add an implicit sync or require freshness for start.

## DRV-038 - Drive report caps do not add up across hops

**Hygiene hunt, drive-api.**

- DRIVE_PROJECT_BYTES in crates/shepr-launch/src/limits.rs caps cowbell stdout at 120 KiB. The CLI wraps it, repeats added entries and includes a catalog. server/app/master/process.rs caps the entire result at MASTER_OUTPUT (128 KiB). A legal preview plus 9 KiB of inventory can fail there. A large list or last_reply can similarly erase an otherwise good receipt at this boundary. Define a bounded consumer projection with mandatory outcome, IDs and scope, explicit omitted detail, and tests at encoded limits. Never truncate a JSON document or silently omit approval-relevant scope.

**Design hunt, drive-api.**

Two budgets deserve explicit treatment. shepr-launch/src/limits.rs allows a 60-second preview and 120 KiB cowbell output. server/limits.rs gives Master five seconds for MASTER_PREVIEW and 128 KiB for MASTER_OUTPUT. process.rs execute deliberately lets the preview child finish after the caller times out. That is a legitimate separation of cleanup and observation. However, the 8 KiB margin has no relationship to the unbounded catalog added by remote_row, or the second copy of selection.added in sync_also_includes. Budget the complete projected row and keep the classification even when supporting detail is too large.

## DRV-039 - The Rust client reads unbounded, unterminated answers

**Hygiene hunt, drive-api.**

- API/client.rs read_json_line allocates until newline or EOF without a byte ceiling, accepts a complete value at EOF without newline and parses into Value. API/server/api_service.rs read_request_line_blocking requires newline and caps the line at the protocol's 1 MiB. hooks/drive_common.py requires newline and caps the acknowledgement. write_request has no preflight size check. Large requests can be closed with no correlated answer. Add a shared bounded line codec with explicit direction-specific caps, account for escaping and test EOF, maximum size and overflow on both ends. The server's assertion in API/limits.rs that ordinary answers are all bounded needs an actual aggregate bound, especially for drive.list.

**Design hunt, drive-api.**

There is a related framing asymmetry. integration/drive_common.py observe requires a newline and exact acknowledgment. api/server/api_service.rs read_request_line_blocking rejects EOF before newline. api/client.rs read_json_line accepts a complete JSON value terminated by EOF, and parse_response_value prefers an error if both branches exist. Decide the Rust response framing contract once, retaining any required cross-build fixtures, and test truncated and contradictory answers. I saw no evidence of a normal server emitting a contradictory answer.

## DRV-040 - Duplicate or contradictory answer fields are not refused

**Hygiene hunt, drive-api.**

- API/schema.rs UniqueKeysValue protects request params from repeated keys. API/client.rs read_response_value first collapses duplicate keys into Value, then parse_response_value chooses error whenever an error field exists. API/schema/response.rs accepts extra envelope fields. A dual result/error can be classified as a definitive refusal and duplicate IDs can lose ambiguity. Python checks the exact success object but json.loads also collapses duplicates. Require one unambiguous envelope before classification and preserve the intentional idless refusal exception. Test duplicate id, duplicate acceptance, conflicting result/error and malformed idless success. Keep tolerant cross-build payload fields separate from envelope validation.

## DRV-041 - Equal API limits hide different decisions

**Hygiene hunt, drive-api.**

- API/limits.rs ORDINARY_CONNECT_TIMEOUT duplicates crates/shepr-platform/src/limits.rs LOCAL_CONNECT_TIMEOUT at 5 seconds with a comment promising agreement. Expose the platform default or assert equality. API_REQUEST_DRAIN_LIMIT in server/limits.rs and MAX_APP_REQUESTS_IN_FLIGHT in API/limits.rs both happen to be 64, but loop fairness and admission are distinct decisions. Document their relationship instead of coupling all equal numbers. ORDINARY_REQUEST_TIMEOUT also indirectly controls FINAL_SAVE_ANSWER_TIMEOUT through ORDINARY_RESPONSE_TIMEOUT despite stop bypassing the app. Name that choice separately and test the derived launcher budget.

## DRV-042 - Busy refusals run outside the advertised connection caps

**Hygiene hunt, drive-api.**

- API/server/listener.rs Dispatch::classify_and_serve drops the unclassified ConnectionSlot before admitting. When admission is full it runs serve inline, including reject_busy_connection or refuse_client. Those threads now hold neither classification nor service slots and bypass the bounded refuser queue. Repeated peers that send their first byte just after classification can create more simultaneously waiting refusal threads than the advertised caps. This is a structural gap, with actual concurrency dependent on scheduling. Keep the slot through inline refusal or route all refusals through the bounded queue. Test delayed first bytes while service slots are occupied and count live workers. hand_off on a full queue also writes an idless refusal on the accept thread. Keep that fallback strictly nonblocking.

## DRV-043 - A queued silent peer gets a fresh identification window

**Hygiene hunt, drive-api.**

- The single refuser starts a fresh BUSY_REQUEST_ID_TIMEOUT for unknown peers when dequeued and can then start another for the line. A queued peer later admitted instead gets the original accepted + INITIAL_REQUEST_TIMEOUT. Sixteen queued silent peers can consume more than the five-second ingress window. Test a delayed queue with an injected clock, define one maximum age from accept and avoid spending another full interval on expired peers.

## DRV-044 - Restoring a missing socket holds a lock shutdown needs

**Hygiene hunt, drive-api.**

- API/server/socket_owner.rs restore_if_missing holds claim across try_exists, old-lock release, filesystem bind and logging. ServerHandle::drop in API/server.rs needs that same lock before wake and join. A slow runtime filesystem can extend shutdown beyond the accept-backoff comment. try_exists errors silently return like a healthy path, and a replacement file intentionally prevents rebind. The listener checks only on a quiet poll. Make probe failure observable with rate-limited recovery, keep exclusive bind ownership with the listener and use explicit stop/retirement coordination. Test EACCES or a failed metadata adapter, replacement and a paused bind racing release. Preserve lease-before-socket retirement. A lock lint alone cannot prove this ordering.

## DRV-045 - App requests queue during restore and can run after their timeout

**Hygiene hunt, drive-api.**

- API/server/api_service.rs route_request checks stopping for app methods but gate.is_open only contributes to pong. Raw app requests can queue during restore and execute later, even after the socket timeout. CLI drive checks starting, src/cli.rs ensure_server_build_matches for detect checks only build. The timeout response explicitly warns work may still run. Decide admission per method at the gate and test a slow restore with a queued start and hook. Keep ping and conditional stop available throughout.

## DRV-046 - A retained reply sender can hold an admission slot forever

**Hygiene hunt, drive-api.**

- API/lib.rs ApiRequestMessage publicly exposes a cloneable std mpsc Sender with one intended reply. api_service.rs dispatch_to_app_result uses an unbounded channel, and after timeout the worker deliberately waits for a result or all senders to drop while holding admission. This bounds abandoned work but makes a retained sender a permanent slot loss. Ordinary dispatch uses send_api_response, profile and Master branches send directly and ignore errors. Use a consuming reply token including method and safe correlation, with explicit cancellation on drop and one late-completion path. Test dropped completion and late reply. I found no actual multiple sends by current handlers.

## DRV-047 - API logging loses codes and uses inconsistent levels

**Hygiene hunt, drive-api.**

- API/logging.rs tests mutates_ui && !routine for info-level starts and successes. API/schema.rs currently marks every UI mutation routine, including drive.start, so the info success branch has no current method. API/error.rs reduces failures to Error or Timeout, dropping the code for logging. API/server/api_service.rs warns for invalid JSON requests, listener.rs logs oversized/invalid UTF-8 input at debug, and busy refusal can bypass the completion event. A failed observation can leave only method, static request ID and generic Error. Define explicit method log policy, log bounded error code, operation and safe pane correlation, and test event fields and levels. scripts/check_structured_logs.py checks vocabulary, not these semantics.

## DRV-048 - Request ids and unexpected results can put private text in logs

**Hygiene hunt, drive-api.**

- Request IDs in API/schema.rs are unrestricted strings, echoed into logs by logging.rs and the malformed request and stop paths in api_service.rs. One ID can approach the entire request cap and can carry personal text. server/app/api/panes/reports.rs logs raw unknown start source and debug session_ref, which can contain a session path or ID. src/cli.rs unexpected_result formats the full Debug response, including DetectionCapture.screen in API/schema/response.rs if the wrong variant arrives. Existing opaque drive Debug tests protect only some payloads. Use bounded safe correlation, source category, reference kind and result discriminant. Test marker absence for malformed requests, unknown start, wrong result and oversized IDs. No live logs inspected.

## DRV-049 - The call type can express a broadcast send

**Hygiene hunt, drive-api.**

- src/cli/drive.rs Command::Call represents every action with Option<String> machine. run interprets None as execute locally and on every machine, regardless of action. src/cli/spec.rs currently requires a machine except for list. I found no current public parse that broadcasts a send. Make ListAll its own variant and require a target for all other calls. This avoids relying on clap and a second parser agreeing on the one omission that is safe.

## DRV-050 - Agent names, defaults and wait limits are listed several times

**Hygiene hunt, drive-api.**

- drive_command, drive::parse, API/schema/drive.rs DriveAgent and server/app/master/process.rs args separately name the agents and select defaults. The hidden master command is literal in the CLI and sibling caller while receive has a shared invocation constant. Master reconstructs argv and inserts -- by counting the final three start positionals. The SSH hop already carries typed Action. Use one typed private request from the sibling through the target, leaving clap at the public edge. Exclude nested receive and fleet forwarding by construction. Test leading dashes, profile JSON, unknown agents, invalid waits and extra fields. The receiver currently accepts zero seconds and clamps excessive seconds via Action::budget while clap refuses both. Help spells 1-300 independently of DRIVE_WAIT_SECONDS and the 30-second default lives in spec.rs.

## DRV-051 - Private stdin envelopes have no size or time limit

**Hygiene hunt, drive-api.**

- cli.rs MasterDrive and cli/drive.rs Receive both deserialize stdin to EOF with no size or time limit. Public prompt size is only enforced in the server after routing and catalog work. A broken pipe producer can keep the receiver waiting or allocate an arbitrarily large argument vector. Bound the private envelope before decoding, reject invalid prompt bytes before routing as well as at the socket and test a never-closed pipe and oversized input. Preserve MasterDrive's deliberate suppression of argument-bearing parser errors.

## DRV-052 - Status loses summary errors and compares two hosts' clocks

**Hygiene hunt, drive-api.**

- In src/cli/status.rs print_full_status the JSON branch drops summary errors via Result::ok while text has the error available. A null summary can mean ineligible build, absent server or failure. render_machines says none configured even when validated config filtered all outbound machines or removed the local entry. Render availability separately from configuration and add an optional summary failure category. Test these states with existing JSON compatibility fixtures. machine_line computes remote uptime from the caller's SystemTime and remote boot wall time. A fast remote clock suppresses uptime and a slow one inflates it. Report remote-sampled elapsed time or qualify it as approximate. The future-boot unit test covers only one direction.

## DRV-053 - Server presence and counts have several representations

**Hygiene hunt, drive-api.**

- Server presence, identity and counts have multiple representations. API/schema/server.rs ServerStatus, ServerPresenceJson and flat fields, shepr-launch's ServerPresence, src/cli/status.rs print_server_status_body, machine_line, render_server and server_status_json each map them. Gone appears as "gone" in JSON and "not running" in keyed text. ServerSummary fields recur in API/schema/response.rs, API/client.rs, API/schema/server.rs and both conversion directions in status.rs. Sharing a counts type and rendering keyed text and JSON from one observation would remove manual copies. Keep the two output spellings deliberate. Existing status tests pin presence, identity and human text. Add fixtures feeding actual CLI output to crates/shepr-remote/src/discovery.rs and server_lifecycle.rs. Those readers use JSON in the paths I traced. I would not remove the keyed interface on that evidence.

**Design hunt, drive-api.**

- **Status identity and counts, high confidence.** shepr-launch/src/status.rs RuntimeStatus contains a lifecycle, then ServerPresence wraps it in another lifecycle variant. api/schema/server.rs ServerStatus already represents each answering phase with just its identity. src/cli/status.rs answered_status and ServerStatusJson::identity independently decide which phases have identities. print_server_status_body and server_status_json each map the same presence for text and JSON. They agree. Use a shared presence with one lifecycle and one identity accessor, projecting the existing spellings and optional fields at the edge. Use one counts struct for api/schema/response.rs ServerSummary fields, api/client.rs ServerSummary and api/schema/server.rs ServerSummaryJson. server_summary_until, summary_json and machine_line currently shuttle four interchangeable usize values back and forth. Keep the literal status formats and absent-summary behavior. Remote attach and fleet stop legitimately use different policies for a stopping server.

**Design hunt, client-remote.**

*Normalize presence once and distinguish silence from absence*

High confidence. shepr-api/src/client.rs Pong carries two flags. L/status.rs RuntimeStatus::from applies stopping precedence and stores RuntimeLifecycle. read_server_presence_at wraps that again as Starting, Running or Stopping with a full RuntimeStatus, allowing Running(Stopping). L/local_server.rs probe_server_at maps this to Probed and drops two identities. src/cli/status.rs answered_status and server_status_json reconstruct the shape already available as shepr-api/src/schema/server.rs ServerStatus and ServerIdentity. R/server_lifecycle.rs reduces it again. R/fleet.rs stop_plan deliberately includes Stopping for a named fleet stop. A restart and a fleet stop have different goals.

Put conversion from Pong to an answering state and ServerIdentity in shepr-api. Reuse ServerStatus for presence, with identity access on the state itself. Keep SettledServer as a useful narrower result. Expose one current-build running check for src/cli/status.rs print_full_status, src/cli/drive.rs local and shepr-web/src/master.rs handle. These agree on initial eligibility. Drive's post-read boot comparison is a separate check. Preserve missing ping flags, both-true precedence and flat JSON.

## DRV-054 - CLI output can panic after the work is done

**Hygiene hunt, drive-api.**

- src/cli.rs write_cli_output panics on IO error. src/main.rs version bypasses it with println!, src/cli/error.rs and preflight.rs use eprintln!/eprint!, while print_client_lines and stop::write_rows handle errors explicitly. Resetting SIGPIPE handles one failure class only. A full output file or bad descriptor can panic even after a send. Route CLI output through a fallible writer, retain special stop ordering and use best-effort error reporting at main. Extend the existing library print lint to permit only the CLI adapter and test failed writes and flushes. Avoid encoding a lost report as proof a send failed.

## DRV-055 - Exit codes are integers until the last moment

**Hygiene hunt, drive-api.**

- src/main.rs ProcessExit translates integers back into ProcessStatus and ServerStopExit. src/cli/drive.rs uses i32::from(error), stop_everywhere spells 0/1, other commands return Ok(0), and clap supplies numeric codes. Return a typed status internally, decode clap codes only at that boundary and keep the existing special stop exit tests. cli.rs root_exit_flags_before_subcommand also rescans raw help/version spellings ahead of clap. Keep precedence tests and derive those flags from the same specification.

**Design hunt, drive-api.**

- **CLI exit values, high confidence.** src/main.rs ProcessExit and src/cli/error.rs CliError::exit_status already express the allowed outcomes. Successful command handlers still return i32, including i32::from(error) in drive, and ProcessExit::from_cli_code accepts stop-specific codes from any command. Return ProcessExit or a smaller success/failure type internally. Reserve integer conversion for clap and process boundaries.

## DRV-056 - CLI parse and endpoint failures lose their reason

**Hygiene hunt, drive-api.**

- src/cli/drive.rs parse discards typed lookup and expected-profile JSON errors with ok(). cli.rs then reports a typed parser mismatch, just as it does for an internal clap schema mistake. status --all with a scope needs a separate all_scope_refusal pass to recover its real usage error. Return a typed parse error distinguishing invalid combination, malformed private input and programmer mismatch. Test errors without echoing private argv. src/cli/fleet.rs failure_label, preflight/words.rs result_notices and drive::remote_error also choose separate wording for the same endpoint failure classes. Use shepr-launch guidance with explicit context for compact rows, interactive hints and sanitized post-send errors. Test login refusal before and after send.

## DRV-057 - The restart prompt maps read errors to a silent no

**Hygiene hunt, drive-api.**

- src/preflight.rs confirm writes the question with a panicking macro before checking flush, maps read errors to a silent no and read_answer_line grows a Vec until newline or EOF. Keeping the server on uncertainty is right. Bound storage while draining just the first line, distinguish IO failure from refusal and test interrupted input, a long line and preserved type-ahead. stdin and stderr being terminals does not establish a common controlling terminal for SSH. Treat an unavailable prompt as an explicit outcome. src/main.rs random_nested_message also samples kernel entropy for presentation with fallback index zero. This is harmless ambient policy at the edge. Pass the selection to the formatter for deterministic tests if retained.

## DRV-058 - Offline detect explain is resolved twice and reads without a bound

**Hygiene hunt, drive-api.**

- src/cli.rs run intercepts every file-based detect explain before resolving paths. The only call to src/cli/detect.rs run_detect_command is the later catch-all, so its ExplainSource::File arm is unreachable through current dispatch. Split local and socket command types at parse time. Keep the test that offline explanation needs no runtime. explain_file reads a whole arbitrary file into a String before decoding. Bound it against a documented capture size and test too-large and incomplete inputs. Both it and server/app/api/detect.rs manually reconstruct DetectionInput from capture evidence. Give DetectionCapture one conversion and test stored/live screen evaluation equivalence, keeping live ownership and gate annotations separate.

**Design hunt, drive-api.**

- **Detection, high confidence.** src/cli/spec.rs manifest_label evaluates an empty screen to get an agent, checks bundled_manifest_source and returns a String. src/cli/detect.rs explain_file resolves it again through explain_for_label. Expose the bundled-agent resolver in shepr-detect/src/manifest.rs and carry the typed choice to explain_with_input. Both explain_file and server/app/api/detect.rs handle_detect_explain assemble DetectionInput from the same three DetectionCapture fields. Put that projection on the capture. In api/schema/detection.rs replace the sequence of with_pane_decision, with_detector_gate and with_last_unapplied_hook_report with one optional live decision beside the screen verdict. Calling with_pane_decision twice today overwrites the screen verdict with the first effective state. I found no double call. Retain the separate effective state and fresh evidence.

## DRV-059 - Narrow hook vocabularies need a round-trip check

**Hygiene hunt, drive-api.**

- API/schema/detection.rs ReportedStartSource repeats agent start vocabulary plus Unrecognized. PaneReportAgentState in schema/panes.rs repeats just the three reportable states, converted in server/app/api_helpers.rs. These narrower boundaries earn their existence. Exhaustive matches check variants, spelling tests pin examples. Add a generated round-trip over every known agent start and keep Unknown out of hook input even though it presents as Idle. API/schema/common.rs PaneAgentState is used only by root detect tests in the search I made. It is a test-facing re-export across the root's dependency boundary, not an additional production state owner.

## DRV-060 - Manual topics are registered by hand and tables count scalars

**Hygiene hunt, drive-api.**

- src/cli/man.rs repeats the topic roster, names, summaries, include paths and test document_path. every_user_manual_is_available_as_a_man_topic already checks content and coverage. Its top-level reference scan and CONTRIBUTOR_ONLY list mean a new contributor reference requires a manual test change. Generate the topic operations from one declaration and check coverage against docs alone. src/cli/man/render.rs render_table and pad count Unicode scalars, as do fleet::render_rows_with_width and stop_everywhere's separate width pass. Wide and combining text can misalign. Use a shared terminal column measure where such text is supported, with wide and combining fixtures. I did not establish that current validated machine labels allow either.

# How each report spells its paths

**Hygiene hunt, agents-host.**

Static inspection only. I followed consumers outside the seven crates, excluding drive project resolution. Paths like integration/env.rs mean crates/shepr-integration/src/env.rs. Confidence is high in the code paths and comparisons below. Conditional consequences are predictions from those paths. I did not run builds, tests, agents, Git probes or host experiments, inspect installed configs, verify external tool versions or consult other reports. There is no evidence here that a particular host has experienced a failure.

**Design hunt, agents-host.**

I would start with process recognition, hook ordering and registration. They can change which agent appears to own a pane, which conversation survives a restart and whether a broken integration is silently skipped. The largest structural payoff is to keep evidence intact from the Linux probe through arbitration, and to let one description of an integration drive installation, inspection and reporting.

This is a static review. Paths below start at crates/ unless stated otherwise. High confidence means I could follow the relevant branches in the source. Medium means the consequence depends on timing, an external program or an unresolved policy choice. I did not build, run tests, inspect live processes or user files, consult upstream, or check the drive project resolver. I sampled tests, defaults, manifests and generated assets. I did not validate individual screen patterns against captures or audit every Linux syscall. Suggested tests are prospective.

**Defect hunt, client-remote.**

Static review only. I traced the Rust paths, their tests and the relevant contracts in AGENTS.md, docs and reference. I did not build, run tests, start processes under review, contact a server or inspect any live installation. Confidence below refers to the code path. I have no measurements of how often the races happen. The suggested checks are for isolated fixtures.

**Hygiene hunt, client-remote.**

Static review only. I read source, fixtures, build rules and the relevant sections of the listed
docs and references. I did not build, execute tests, inspect live settings, run OpenSSH or
shepr, contact a server, or inspect other hunt reports. I followed callers and contracts across
the crate boundaries. I did not try to audit the server implementation, every shell feature, or
external programs. Findings are grouped by ownership, without ranking.

Paths below use C for crates/shepr-client/src, E for its endpoint subdirectory, R for
crates/shepr-remote/src, L for crates/shepr-launch/src, P for crates/shepr-paths/src and G for
crates/shepr-gui/src. Other crate names refer to their src trees. Confidence is high for code
paths and literal comparisons unless marked conditional or uncertain. Failure scenarios are
deductions, not observations on the owner's hosts. Checks described below are proposals unless
identified as existing.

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

**Hygiene hunt, voice.**

Static review only. I traced desktop capture, recognition, settings, actions, correction and delivery, including the shared boundaries with Master, pane input and web. I read the voice reference and installer, relevant manual sections, repository rules and existing checks. I did not run builds, tests, the installer, hardware, a window, models or servers. I did not inspect local model data, the external roest implementation, real agent screens or deployment environments. I sampled tests and the generated dictionary rather than auditing the corpus or licenses. No live failures are claimed.

Paths below are relative to crates unless otherwise specified. V means shepr-voice/src, G means shepr-gui/src/voice, S means shepr-server/src/server, N means S/headless/names.rs and its names/ directory, P means shepr-protocol/src/names.rs. Confidence is high for code and literal comparisons. "Risk" marks an inferred outcome dependent on scheduling, input or host conditions, with medium confidence unless stated otherwise. Each item includes a way to enforce the change.

# What the hunters would keep, and what they did not check

**Defect hunt, drive-api.**

I found no additional concrete defect in the scoped status formatting, command selection, preflight prompts, manual topic dispatch, detection capture and explain, typed layout and pane commands, source validation, conditional boot comparison or socket restoration. I traced agent launches through the PTY command's require_cwd, which prevents the ordinary shell fallback. The drive handlers use argv, Stop feedback and the thread queue. I found no drive path that submits PTY input or counts queue exit, idle state or reply text alone as acceptance. I did not verify provider transcript formats against live versions, inspect real host registries or exercise SSH transport. Master planning and decision policy were outside this review.

**Hygiene hunt, drive-api.**

- The independent literal JSON in API/schema/tests.rs cross_build_ping_and_conditional_stop_json_is_frozen is necessary evidence across releases. Keep it independent of constructors, along with the absent startup flag and old stop-answer cases. Method routing and error wire spellings already have single macro owners. The intentional annotation exception for pane.report_agent has positive and negative tests. No reason found to remove those compatibility paths.
- server/app/api/session.rs projection_input and app/drive.rs drive_list separately walk workspace trees and choose labels. Session snapshots need runtime cwd probes and separate labels, drive uses stored identity and manual-before-agent label. Factor only the cheap ordered traversal and label rule if shared. Pin differences with a moved root cwd and both labels. Avoid adding per-pane process probes to drive list. I found no independent issue in layout epoch admission, copy/scroll geometry, typed right-click input or absolute cwd admission. I did not exercise render or PTY races.
- I found no unintended writes to another tool's cache or ignored workspace directories in the reviewed production paths. The queue operation and explicit preview are intentional external tool effects. The embedded hook test uses command_in_scratch, and the pane report mutation test reaches socket_route via capture_hook. I did not audit the internals of external tools, SSH transport, Master planning or unrelated installation code. No evidence here warrants removing a public command or configuration key.

**Design hunt, drive-api.**

The listener's separate classification, ingress, app and client slots, the late-completion receiver in api/server/api_service.rs, and socket_owner.rs Claim follow distinct resource lifetimes. In particular a client timeout cannot release capacity for work still queued. I would keep these together with socket service, apart from drive policy. Request's duplicate-key check and the distinct conditional stop method preserve real semantics. The two checks of a boot at observation and conditional stop are necessary.

server/app/api/panes/reports.rs already resolves ReportOrigin and AgentSessionRef at the boundary, preserves an unrecognized start separately from omission and distinguishes hook acknowledgment from admission. app/api_helpers.rs delegates presentation to AgentState::presentation_state. These are useful precedents for drive. src/cli/fleet.rs uses validated config, src/preflight.rs leaves SSH and restart policy to their owners, and src/cli/man.rs derives listing and parsing from Topic. I found no comparably valuable rewrite in those paths. I reviewed the manual renderer and peripheral endpoint operations less deeply than submission, catalog and dispatch. I did not audit rendering fidelity, SSH internals, Master planning, or the behavior of third-party binaries.
