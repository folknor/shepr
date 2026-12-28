# Drive API defect hunt

Static review only. I read the implementation, contract documents and relevant test fixtures. I did not run builds, tests, agents, servers, SSH or external tools against any installation. The examples below are proposed regression cases, not observed production incidents. Confidence refers to the code path, not how often the triggering condition occurs.

## 1. Master can start in a checkout that direct drive refuses

High impact, high confidence. The cause is outside the CLI, in the environment passed across the Master to CLI boundary.

`docs/drive.md` requires the target's hrafnar registry to participate in project resolution, conflicts to block starts and project profiles to be checked against global profiles. In `crates/shepr-server/src/app/master/process.rs`, `drive` calls `Routes::pin` for every sibling CLI invocation. In `app/master/routes.rs`, that function writes just a private shepr client config and sets the child's entire `XDG_CONFIG_HOME` to the temporary directory. In `src/cli/drive.rs`, local lists call `Catalog::inventory` and starts call `project_path`. Both reach `Catalog::local` in `crates/shepr-config/src/projects.rs`, which resolves hrafnar under that same XDG directory. The real registry is invisible.

On speilegg, let `~/Programs/oak` exist and register oak as a different directory in the real hrafnar host table. Ordinary drive finds the conflict. Master's local list sees only Programs, lists oak as available and reports hrafnar unknown. Its unprofiled start resolves the same way. The server takes the absolute path without another catalog check and starts there. A hrafnar-only project instead disappears. Even for an uncontested Programs directory, `inventory` suppresses the project's profile map when hrafnar is unknown, so Master cannot select local profiles. The remote receiver reads its own host environment.

Pin the validated fleet mapping as part of the private invocation, independently of the XDG root. Exercise the actual pinned sibling environment with a conflicting checkout, a registry-only project and a named profile. The route tests check which labels survive. The profile tests cover other parts of the path.

## 2. The build check can succeed against a different server than the one executing the command

High impact, high confidence in the race. Execution requires a replacement that understands the request shape.

`docs/drive.md` requires matching builds. In `src/cli/drive.rs::local`, ping checks the build and startup flags. `ApiClient::request` then opens a new connection to the socket path. Suspend the caller after ping, replace the server with a different build, then resume. A compatible-looking drive.start can launch on the replacement. The observed boot and build are absent from the request. In `crates/shepr-api/src/server/api_service.rs::route_request`, ordinary methods check stopping only. Even a replacement still restoring can queue the request. Only read checks the boot afterwards, too late for a mutation. A fresh offer normally protects prompt against replacement, but start has no equivalent guard.

The same split occurs in `src/cli.rs::send_request` for live detection and `src/cli/status.rs::print_full_status` for summary. Status can combine boot A's identity with boot B's counts. Keep the small cross-build controls unchanged. Bind ordinary requests to the expected boot and build at admission, using a request form older builds reject. Test replacement between probe and request.

## 3. A previous Codex thread can lend its offer and receipt to the pane's new conversation

High impact, high confidence in the state transition. I did not exercise interactive thread switching in the installed Codex.

The drive manual ties origin to the observed session and restricts offers to the original thread. In `crates/shepr-server/src/app/drive.rs`, consider a dev launch of Codex A. Exact notify evidence binds A and installs an offer. The owner switches to thread B in the same TUI. Dev has no session reporting hooks. A completion for B reaches `Session::codex_turn`, where the different id causes an early error. The saved offer, origin, accepted submission and reply for A all remain. With no persisted identity, `drive_read` accepts any non-Existing launch. Once the detector sees idle Codex, drive can show the old offer on B. `drive_prompt` consumes it and `queue_codex` sends to A. Its receiver stays open without any connection to the TUI. The queue may be picked up later. This is a misaddressed follow-up even though the queue command itself always uses the bound UUID.

There is a related inconsistency before the first notify. With a known current Codex id and no bound session id, the read filter treats any current Codex thread as matching the launch. Also, if persistence has no identity and the detector positively identifies a different agent, read still prefers the launch agent while taking state from the detected agent. `server/headless/endpoint_requests.rs` relies on this read for Follow.

Keep historical submission evidence distinct from authority to advertise a live offer. Require evidence connecting the displayed conversation to the bound thread for follow-ups. Auxiliary notify events also exist, so blindly switching to the latest notifying thread would be wrong. Preserve immediate opening of a pending launch separately. Test A, a thread switch without a runtime restart, then idle B, with and without hook identity.

## 4. Claude offers are advertised before the feedback connection exists

Medium impact, high confidence. This breaks the live Stop hook condition in `docs/drive.md`. Acceptance correctly stays unknown.

In `app/drive.rs::drive_observe`, the server stores a sender and spawns `deliver` before it has connected or checked the peer. `Session::offer` tests only whether the receiver has closed. In `crates/shepr-integration/src/drive.py` and `drive_common.py` the hook gives the API four seconds and abandons the listener on an unacknowledged observation. The API allows 15 seconds for app dispatch. After a five-second app stall, a queued observation can therefore install an offer for an already dead hook. A read and prompt drained before the delivery task runs can successfully consume it, replace the submission and lose the message without any possibility of delivery. Even a successful connect can precede the hook receiving the API acknowledgement.

Record the completion independently and publish a sendable offer only after the hook confirms readiness on the connected socket. Correlate readiness with that exact session and offer so a late connection cannot replace a newer turn. Keep disconnects after handoff uncertain and never retry.

## 5. Wall clock order can discard the only receipt and leave an obsolete offer

Medium impact, high confidence in the comparisons. I did not measure clock corrections or hook scheduling.

`crates/shepr-integration/src/drive.py` assigns sequence with `time.time_ns()` when the async hook runs. `codex_notify.py` uses only the top 48 timestamp bits of the turn UUID, at millisecond resolution. Both Rust admission paths discard every observation with seq less than or equal to the last before checking the receipt. After a backward wall clock adjustment a later Claude turn can carry the exact pending text and still be discarded, including its new reply and offer. A delayed earlier Claude hook can also start later, receive a larger sequence and replace a newer reply. For Codex, two distinct turn ids at one timestamp compare equal. A dropped queue receipt leaves expected set, which suppresses all subsequent offers even when unrelated owner turns complete.

The manual calls last_reply the most recent completion and offers current. Missing evidence can legitimately leave delivery unknown. Here the server received evidence and threw it away. Separate duplicate event identity, exact receipt matching and ordering of the current offer. Test a later matching receipt with a lower clock reading and a delayed earlier notification. Verify the agent's ordering guarantees before relying on any other part of its UUID.

## 6. Wait can start a fresh poll after its budget expires

Medium impact, high confidence. `docs/drive.md` specifies polling on the target for up to the requested seconds plus transport time.

In `src/cli/drive.rs::local`, remaining time is checked only after ping and read. When less than the 500 ms poll interval remains, the thread sleeps the entire remainder, then starts another ping and ordinary request unconditionally. A one-second wait can begin its final read after the second has elapsed. A stalled app can hold that read for the 15-second request timeout, turning an expired pending wait into a CLI error. This is additional target-side work even on a local socket. The client also gives each request its full independent connect and response allowances.

Keep the last matching pending status, check the deadline before each new operation and use the existing deadline-aware ping and request functions. Test expiry in the sleep and a stall on the last read. Preserve the difference between a matching pending observation and no observation.

## 7. Incomplete cowbell reports can produce quiet and exit 0

Medium impact, high confidence for malformed or incomplete input. I did not establish that a particular cowbell release emits it.

`docs/drive.md` assigns incomplete checks to unknown. In `src/cli/drive/project.rs::assess`, actions and standings use a boolean predicate comparing indexed JSON values. Missing host or path silently compares unequal. Take a completed schema 2 dry report with exit 0, named selection containing only oak, empty notices and needs_you, and one oak upstream group with empty about and standings. Give its sole update action the target host but omit path. With the directory present, this is quiet. The action cannot actually be ruled unrelated. Missing selection.added also passes and silently removes sync_also_includes. The needs_you branch already treats missing subject fields more carefully.

Validate the minimal fields needed to attribute every relevant row and identify additional scope before declaring quiet. Preserve the supported case of a well-formed unrelated fleet fault. Extend the fixture tests by deleting one required attribution field at a time.

## 8. Catalog construction can lose a conflict or publish partial declarations

Medium impact, high confidence. These are distinct from the intended behavior for absent optional sources.

- In `crates/shepr-config/src/projects.rs::Catalog::hrafnar`, two host keys with the same short name cause an early return after copying global profiles and machines but before adding any projects. For example, desk and desk.example both register oak elsewhere and Programs contains oak. The ambiguity is visible only as an unknown source. The Programs entry stays startable even though the parsed matching host rows disagree with it. `docs/drive.md` says path disagreements block the name. Preserve conflicts for affected names while keeping unrelated sources usable.
- `Catalog::cowbell` mutates machines and fleet as it validates the manifest. An invalid later host, or a host with both only and skip, leaves earlier checkouts and builds published. All local path additions happen after that loop, so even a valid local host's conflicting path can be lost. The report can advertise a checkout for the local host while resolving its project solely from Programs. Stage the source before publishing or explicitly track which declarations are complete.
- `Catalog::load` flattens directory iteration errors and filters out all failed metadata probes under Programs. A directory entry with a symlink loop, for instance, silently disappears with no unknown indication. A registered path with the same failure gets null presence in the final pass. The manual promises unknown presence for failed checks and unknown sources for unreadable inputs. Distinguish failed probes from known non-directories.

## 9. The first accepted stop can miss the final save error

Low likelihood, high confidence in the concurrency gap. `reference/session-save-shutdown.md` promises the attempted save error to every accepted stopper.

In `crates/shepr-api/src/server/api_service.rs::stop_server`, the worker calls `server_stop.request` and only afterwards enters `wait_for_final_save`. The latter increments unanswered in `crates/shepr-api/src/stop.rs`. Deschedule the worker immediately after it wakes the app. A fast failing save and teardown can run through `wait_for_stop_answers` with zero unanswered. In `server/headless/lifecycle.rs::release_socket_after_save_observed`, a published result skips the fallback wait. The process can exit under the first worker. `crates/shepr-launch/src/stop.rs::send_stop_request` counts empty responses as accepted with no error, so the operator can see a clean stop.

The comment on wait_for_stop_answers accepts a second stop arriving after the wait. This interleaving needs only the original stopper. Acquire a reply obligation before publishing the stop signal and release it on every exit, including timeout and abandoned write. A barrier between wake and wait would make the gap deterministic.

## 10. Socket writes do not enforce the claimed overall deadline

Medium confidence on practical impact, high on mechanism. `crates/shepr-api/src/client.rs::request_value_until` documents one deadline across connect, write and read. `request_value_on_stream_until` sets a socket send timeout once before serialization. `write_request` uses write_all and a separate newline write. A partial write can return progress and the next write gets the original timeout again. The deadline reader only takes over after the request is sent. The server similarly sets a single write timeout in `server/api_service.rs` and uses multiple writes for a response. A slowly draining peer can hold a worker past the stated bound even though a completely stalled peer times out. Large detection responses are a plausible case. I did not measure socket buffer sizes. Use an absolute deadline through partial writes, as the reader already does.

## Other observations

- `src/cli/stop.rs` deliberately defers a remote stdout error until after the local stop. A running deploy makes `deploy_notice(paths)?` a second fallible output path before that stop. With stderr directed to a failing sink, the local stop is skipped, including after remote stops succeeded. High confidence. Preserve the warning error and still perform the requested stop.
- `crates/shepr-config/src/projects.rs::expand` accepts overlapping prefix and suffix for a single star. Pattern `ab*bc` selects directory `abc`, which cannot match because the literals need four bytes. This can add a spurious package or invalidate a whole program prediction. Require enough bytes for both literals. High confidence.
- `src/cli/drive.rs::local` enriches every project before retaining one for project preview. It also finishes the entire local inventory before starting any remote list calls. An unrelated stalled mount or blocking read of a project manifest can hold up all rows. The CLI has no local inventory deadline. Prefer resolving the requested entry first and isolating enrichment from machine discovery. This is a performance and availability observation, not a claim that all filesystem reads have a documented deadline.
- The comment in `server/headless/api_dispatcher.rs` says no socket method changes topology. DriveStart creates a workspace, and profiled starts commit later through `server/headless/names.rs`. Both routes invalidate the view by different means. The comment is stale. I did not establish a missed render.
- Drive list and read use the construction directory from `Workspace::identity_cwd`, as does the shell projection. Git and blank workspace rename use `resolved_identity_cwd`, which follows the root pane. A manual agent started after changing directories can therefore be described by an older directory. The manual explicitly calls this workspace identity. I would distinguish it from the agent's working directory when interpreting an approval, without treating the difference alone as a proven drive contract violation.

## Checks without a separate finding

I found no additional concrete defect in the scoped status formatting, command selection, preflight prompts, manual topic dispatch, detection capture and explain, typed layout and pane commands, source validation, conditional boot comparison or socket restoration. I traced agent launches through the PTY command's require_cwd, which prevents the ordinary shell fallback. The drive handlers use argv, Stop feedback and the thread queue. I found no drive path that submits PTY input or counts queue exit, idle state or reply text alone as acceptance. I did not verify provider transcript formats against live versions, inspect real host registries or exercise SSH transport. Master planning and decision policy were outside this review.
