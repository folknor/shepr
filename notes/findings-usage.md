# Findings: account limits from reading to display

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

## USE-001 - A returning Claude login can wait an hour for its identity

**Defect hunt, usage.**

*A returning saved Claude login can lose almost an hour of readings*

High confidence. In crates/shepr-usage/src/worker.rs, Worker::succeeded schedules the successful Job::Identity gate for PROFILE_REFRESH_INTERVAL (one hour) and stores the resolved identity in generations. The gate and its answer have different lifetimes.

1. Let a single saved Claude login resolve successfully and finish its usage request.
2. Let one credential read find the file missing, then restore the same file. Switching away and back works too. Assume no request is in flight at removal.
3. read_done drops the holder. collect_garbage deletes the generation, leaving the identity gate. Even a retained measurement has no source and project omits it.
4. reconcile_generation recreates the same generation as Pending. candidate_jobs can only bootstrap it through the surviving gate. No account can use it until then.

This defeats the five minute usage cadence for a usable login. The one hour interval in limits.rs is for refreshing known profile metadata. There is no known profile here. Keep the successful binding as long as its gate, or discard the successful bootstrap delay when discarding the answer. Preserve actual backoff and refusal records.

**Hygiene hunt, usage.**

- A successful Claude identity lookup sets its generation gate an hour ahead in succeeded. If
  the last holder disappears, collect_garbage can drop GenerationState while keeping the gate.
  Returning the identical token creates Pending with no identity, and candidate_jobs waits for
  that old success deadline. Similarly a failed gate can survive without its health and show
  only checking. Preserve identity evidence for the lifetime of a successful gate or make the
  success delay conditional on having evidence. Keep refusal and retry bounds. Test remove and
  re-add before profile refresh, including a prior 429.

**Design hunt, usage.**

*A returning Claude login can wait an hour for identity*

High confidence. In shepr-usage/src/worker.rs, Worker::succeeded on Job::Identity binds the generation to a Claude account and advances the identity gate by profile_refresh (one hour in limits.rs). It also extends the account profile gate. Worker::read_done on Missing or logout, apply_sources on removal, and expire_failed_reads after grace can all remove the last holder. With no request pending, collect_garbage drops GenerationState. The future identity gate survives, by design.

Read the same login again before the hour is up. reconcile_generation creates Identity::Pending. It has no account key to look up the retained measurement. candidate_jobs can offer only identity for that generation, and next_job defers it until the old success gate expires. build_snapshot publishes a usable source with pending identity. shepr-server/src/app/usage/readings.rs source_health turns that into checking. This needs no provider failure. A briefly missing file suffices. A second holder or a still pending request can change the trace.

A successful identity gate promises that there is an answer worth reusing. Store the binding and its expiry together, or discard the successful bootstrap delay on eviction and bootstrap again under host spacing. Keep failure and throttle bounds, account polling gates and refusal tombstones independent. Reproduce with a successful profile, remove the sole source after completion, then restore the same generation within the refresh period. Check a throttled disappearance separately. The existing returning-generation test in worker/tests.rs covers rejection.

## USE-002 - Expired percentages survive a reset

**Defect hunt, usage.**

*Expired percentages survive a reset and can trigger a false Master warning*

High confidence. docs/web.md says the percentage is unknown after reset. The protocol Window says the elapsed window says nothing about its successor. In crates/shepr-server/src/app/usage/readings.rs, account and agy compare reset seconds to the start of the current minute. In crates/shepr-client/src/usage.rs, remaining_minutes rounds the absolute reset up and uses that same floored minute.

At 12:00:40 with a 12:00:05 reset, a current reading with 3% left still says 3% and one minute remaining. This happens even on a fresh projection after reset. A successful replacement poll can shorten the error. agy has no reset follow-up. The ten second server projection interval can add further delay. The TUI, native window, web and master_accounts all consume the result. Readings::warning can warn on that expired 3%.

Use actual server time for expiry and round only the difference for display. Schedule the next projection at the boundary for all windows. service_usage currently does that only for reply windows, whose cache correctly tests seconds. The separate codex_reset announcement already calculates the difference before rounding.

**Hygiene hunt, usage.**

- server app/usage/readings.rs account and agy independently calculate stale age and compare
  reset seconds to minute * 60. protocol usage.rs missing_percent_reason and client usage.rs
  remaining_minutes repeat the rule by rounding reset up and flooring now. At 12:00:50 a window
  reset at 12:00:10 can still show the old percentage and 1m left. Sampling can add up to
  another snapshot interval. The public notice instead rounds the actual difference and
  schedules its next boundary. ReplyLimits uses exact seconds. Compute elapsed status and
  remaining duration once at the origin, schedule the earliest visible change and pass typed
  values through. Test sub-minute resets, equality, stale boundaries and wall-clock jumps for
  every source. The same flooring can age a sample almost a minute early.

**Design hunt, usage.**

*One clock evaluation for each reading*

High confidence. Four different quantities travel as u64 in protocol usage.rs Reading and Window. These are epoch seconds, epoch minutes, window length and elapsed or remaining intervals. shepr-api/src/schema/master.rs Limit has two swappable optional minute counts that advance in opposite directions. The caller can pass any minute to client limit, reply_age or remaining_minutes.

- Server usage/readings.rs account and agy each implement the same 12-minute freshness test and erase elapsed percentages at the start of the reporting minute. ReplyLimits::windows expires at the actual second, and app/usage.rs service_usage inspects wire windows to schedule an extra wake for those replies.
- Client usage.rs remaining_minutes and usage/master.rs limit recognize elapsed windows again. Protocol Reading::missing_percent_reason checks raw percentages before testing elapsed times. For the exact input in shepr-web/src/usage.rs only_current_unexpired_limits_reach_the_browser after moving minute to 25, limit hides the zero and returns due, while missing_percent_reason returns None. GUI notice/details and web account use that helper. This is a disagreement inside both detail views. Normal server erasure masks it. The test checks the row and never checks the reason.
- Client usage.rs reply_age and usage/master.rs master_accounts both floor the observation to minutes and subtract with saturation. summary.rs standing and master.rs limit each decode missing, zero and positive reset minutes and choose different display precision. The browser in assets/app.js showUsage branches on the English strings '?' and 'due'.
- For a polled reset at second 601 and a projection at second 650, the minute is 10. Both server and client still permit the old percentage and show one minute remaining. A new sample can supersede it sooner. The minute approximation plus the normal ten-second snapshot interval is different from reply expiry. Treat the precision as an explicit choice.

Have the reporting host compute a typed state once from the actual observation and wall clock. Carry a sample timestamp for fleet ranking, separate age and reset intervals, and a reset state of unknown, due or remaining positive minutes. Define whether exact withdrawal applies to all sources before changing the displayed rounding. Return the next transition with the projection so the event loop does not reverse engineer timers from wire fields. Derive missing reasons from effective figures. Never infer a refill. Do not compute ages from the viewer's clock.

In shepr-client make Account yield a typed evaluated view. Standing, GUI details, web account and master_accounts currently each gate figures on Health::Current. They agree on hiding non-current percentages but Master deliberately retains names and timings, while details omit those rows. Preserve those output choices. Replace limit's (String, Option<u8>, String) with named fields. standing currently allocates a long name and countdown just to take tuple field 1, then constructs its own strings. listed runs standing again, including during GUI visibility checks. Move scoped_budget_expires_without_claiming_a_refill and master_receives_the_sidebar_name_and_each_window_clock_without_identities from shepr-gui/src/usage.rs to shepr-client beside the policy they exercise. Test browser serialization against the typed state.

## USE-003 - Merging can hide a low limit on the machine being started

**Defect hunt, usage.**

*Master can miss a low limit on the very machine being started*

High confidence. docs/drive.md promises a warning for a candidate at 10% or less. In crates/shepr-client/src/usage.rs, merge ranks observed_at ahead of health. A failed login can retain the newest measurement. The sidebar test figures_need_a_current_reading_and_an_unexpired_window deliberately covers the resulting display policy.

Take a verified account on A and B. A measured 5% a minute ago and then expired. B measured 6% two minutes ago and remains Current. Both resets are in the future. A wins. usage/master.rs master_accounts sets every left to None because A is expired. crates/shepr-server/src/app/master/readings.rs warning finds B Current for a start on B but has no percentage to check. Neither a warning nor B's usable figure reaches Master.

Keep the newest whole sample rule for display, including genuine withdrawals. Retain the evidence needed for the target host's warning separately. Once merge reduces the other hosts to health alone there is no way for the server to recover it.

**Hygiene hunt, usage.**

- client usage.rs merge ranks (observed_at, current, minute) across hosts. A host ahead on wall
  time can dominate newer real measurements. Even with synchronized clocks, a host with a later
  cached sample and a subsequent failure beats another host with a current sample.
  Account::standing, web account, GUI details and master_accounts then hide all percentages.
  Master warning can see a Current host but no left value. The whole-newest rule protects
  withdrawals, so merely preferring any nonempty reading would be wrong. Separate successful
  sample chronology, elapsed age and per-host health. Specify what is usable after a failed
  refresh and when clock order is uncertain. Test skew both ways, same-second withdrawal, a
  recent failed host and an older working host. Exact cross-host chronology requires a clock
  assumption that a lint cannot enforce.

**Design hunt, usage.**

*Preserve the provenance of a merged sample*

High confidence about selection, medium about frequency. shepr-client/src/usage.rs merge ranks by originating observed_at seconds, then Current, then originating minute. This preserves whole-sample withdrawals. Equal ranks keep the first endpoint. Clients with different local endpoints can therefore choose different samples even with identical inputs in different orders. A small clock skew also matters. A newer observed sample from a now failing host can suppress another machine's current figures. Do not silently fall back to an older sample, which could revive withdrawn limits.

Account stores a winning Reading and a separate Vec<(String, Health)> with no indication which host won. The selected clock and health cannot be audited from the host list, especially after master_accounts drops reading.health. The server prompt in app/master/process.rs asks for sample age and login status per host. Only one set of ages survives. Keep a typed host observation, identify the selected host, and distinguish the account's selected sample from per-host health. Add a stable host tie break for equal ranks and test reversed input with different percentages and an empty withdrawal. Keep names from name_accounts strictly for presentation. Use a validated host label at the merge boundary (see shepr-config/src/machine.rs MachineLabel) and a separate account display name. Avoid pulling config into protocol to do this.

## USE-004 - A hung credential reader stays at checking forever

**Defect hunt, usage.**

*A single hung reader can remain 'checking usage' forever*

High confidence. crates/shepr-usage/src/limits.rs gives unreadable sources 60 active seconds of grace. In worker.rs only ReadResult::Failed starts failing_since. A first read that hangs crosses the five second deadline without a completion. A late completion sets unconfirmed and returns before starting the streak. Exhausted reader slots also only set a flag.

Worker::availability reports Stalled or ReadersExhausted with persistent false indefinitely in these cases. expire_failed_reads never releases a previously held binding. Requests do stop. Server source_health maps the transient state to Pending, so the user never sees the persistent failure. The test the_failed_read_grace_ends_even_while_the_next_read_hangs first injects invalid JSON, which starts the missing timer.

Start the active-time streak when the deadline or capacity failure is observed. Keep accounting for the actual thread separately until it exits. Exercise a hang without a preceding parse error and a succession of late completions.

**Hygiene hunt, usage.**

- worker.rs read_done starts failing_since only on an on-time ReadResult::Failed. A first read
  that hangs, repeated late completions, exhausted slots or reader spawn failures need never set
  it. availability reports Stalled or ReadersExhausted with persistent false, source_health
  converts that to Pending and expire_failed_reads never releases an existing binding. The test
  the_failed_read_grace_ends_even_while_the_next_read_hangs starts with a failure already
  recorded. Start the active-time grace on each transition to loss of evidence, separately from
  retaining the live reader slot. Test a hang directly after success, all four readers occupied,
  spawn failure, pause and eventual recovery. Align the >= deadline in stalled with the >
  rejection in read_done.

**Design hunt, usage.**

*Model the state of a source once*

High confidence. In shepr-usage/src/worker.rs the question is whether a source currently supplies usable evidence, and if it does not, why.

- SourceState splits this across credential, SourceReadState, reading, last_read, failing_since, readers_exhausted, reconciled_epoch and unconfirmed. read_done, start_reads, apply_control and expire_failed_reads each change a subset.
- credential_for_generation tests epoch, confirmation, failure, capacity, stall, refusal and expiry. generation_for_account uses this for both scheduling and AccountView.has_usable_credential.
- availability reconstructs the answer for SourceView. It omits the epoch check. Just after reactivation a previously usable source can say Usable while the account cannot use it. A discarded pre-pause completion gets reported as Stalled even if fast. SourceState::stalled uses >= at the deadline while read_done discards only at >.
- Only ReadResult::Failed starts failing_since. A first hung read, repeated late completions or prolonged reader exhaustion can stay unreadable with persistent false indefinitely. After a successful read followed by only hangs, the old binding can survive indefinitely too. Requests are suppressed. The old account can still participate in membership. In server usage/readings.rs source_health maps the condition to Pending. The test the_failed_read_grace_ends_even_while_the_next_read_hangs starts with a JSON failure, which is exactly the condition missing in this trace. a_read_that_finishes_late_does_not_revive_the_old_credential checks request suppression only.

Give SourceState an accepted binding, separate physical read occupancy, and a single evaluation returning a usable credential reference, awaiting reconciliation, or an explicit problem with grace state. Drive admission and publication from that result. Start the active-time grace on an actual stall even without a completion. Define separately when capacity pressure warrants a persistent problem. A pause invalidates evidence without implying a disk failure. Keep the physical slot until completion even after logical expiry. Test first stall, stall after success, complete reader exhaustion, and pause during a read with a deterministic clock.

## USE-005 - Measured accounts pile up for the life of the server

**Defect hunt, usage.**

*Measured accounts and their schedules accumulate for the life of the server*

High confidence. Worker::collect_garbage retains any account with a measurement regardless of remaining sources or age. prune_gates treats all those keys as live. build_snapshot clones their measurements and searches generations and sources for every one on each pass. Only the server's project later filters out empty source lists.

In particular a Codex login without a matching ID token gets an unresolved key per access-token generation. Each rotation that gets a successful measurement adds another permanent entry, even though the number of directories stays constant. Once MAX_GATES is exceeded the worker can also log exhaustion every pass. This defeats the intended pruning of idle schedules in limits.rs. Retain orphan measurements for a bounded useful time and keep outstanding backoff independent. I did not measure memory or the rotation rate.

**Hygiene hunt, usage.**

- Usage worker.rs collect_garbage keeps every account that ever received a measurement. This
  includes unresolved keys per credential generation. build_snapshot keeps cloning them,
  prune_gates considers them live forever, and server app/usage/readings.rs project immediately
  drops accounts without sources. Repeated successful token changes with missing identity can
  grow both maps indefinitely. MAX_GATES is a warning threshold, and the warning runs every tick
  while over it. Bound orphan measurements by time and count, retain independent backoff
  deadlines, and publish only attached accounts. Stress rotation beyond the limit and assert
  bounded state, preserved throttles and one warning per transition. Tombstones::insert also
  removes only one excess entry on insertion, so a peak of simultaneously held refusals can
  leave the table above MAX_TOMBSTONES even after release. Trim unheld entries on release too.

**Design hunt, usage.**

The converse retention problem is real too. collect_garbage keeps every measured account forever. An unresolved key includes the generation, so rotating unbound tokens can create one retained measurement per rotation. prune_gates considers all those accounts live. build_snapshot clones them and scans sources for each on every pass, even though server project drops all sourceless accounts. log_snapshot even counts them as measured. Bound the history by the period in which it is useful for rediscovery, publish only currently supplied accounts and keep future scheduling constraints independently. MAX_GATES today is a logging threshold, not a bound on this history.

## USE-006 - New Codex identity evidence can bypass a throttle

**Defect hunt, usage.**

*A change in Codex identity evidence can bypass throttling*

High confidence for this sequence. credentials.rs deliberately excludes the ID token from Generation. worker.rs reconsiders the binding when the ID token changes. A missing ID token followed by a matching one changes AccountKey from Unresolved to Codex with the same access token and route.

If the unresolved request returned 429 with Retry-After, the delay remains on Usage(Unresolved). The now verified key can poll at the next host slot. If the binding changes during the request, fetch_done drops the 429 altogether via the bound check. This contradicts schedule.rs's promise that deduplication preserves backoff. Carry a lower bound for the same request credential across identity changes without transferring unverified measurements. The existing binding change test does not combine it with throttling.

## USE-007 - A working login can hide a broken one for the same account

**Defect hunt, usage.**

*Two directories for one account can hide a broken login*

High confidence. In server app/usage/readings.rs, account looks at source failures only when no credential is usable. project skips every source with an account. For example, point the default and override Codex directories at distinct generations for the same verified principal and account. Let one expire while the other remains usable. The worker has both source statuses. The wire gets one Current reading and loses the expiry entirely.

The host login advice in docs/config.md and docs/layout.md cannot identify this failure, even when the expired directory is the one used for launches. The client can show failures on another host, but no client can recover this one. Preserve distinct login problems alongside the one host measurement without exporting paths or duplicating the account.

**Hygiene hunt, usage.**

- server readings::account chooses one health, taking the first non-Pending source problem only
  when no credential is usable. A working default can hide a rejected override for the same
  identity on one machine. project then skips every source already tied to an account. client
  merge can preserve only problems that reached the wire. Preserve a separate deduplicated host
  problem set alongside the winning sample, without exporting paths. Test one good and one
  refused source on the same host in both orders and compare with the two-host case.

**Design hunt, usage.**

The same split continues in server usage/readings.rs account and project. If any credential works, a rejected sibling for the same account disappears. If none work, the first non-pending source wins in locator order. project skips every bound source. An expired and a denied directory for one account can therefore change the operator's advice when renamed. Decide explicitly in the worker how to aggregate a host's sources into serviceability and separate actionable problems. Preserve the intended one account per host and suppress unused defaults. Do not expose paths to make this work. Whether a redundant bad login should be shown is a product choice. The current ordering dependency is definite.

## USE-008 - Open account details close on clock updates

**Defect hunt, usage.**

*Native details close on ordinary clock updates*

High confidence. crates/shepr-gui/src/main.rs calls usage::relocate when the account list is replaced. For an account without identity, relocate requires equality of the entire old and new lists. Reading equality includes minute. Even a missing login has that clock, and a change to an unrelated host also breaks equality.

Open the details promised by docs/layout.md for a reply-only Claude account or a missing login just before a minute changes. The next clock update clears usage_detail without a close action. The same check can drop a click between rendering and dispatch. Preserve selection for an unambiguous host and provider when only time or unrelated rows changed. Keep refusing ambiguous replacements.

**Hygiene hunt, usage.**

- Account labels deliberately depend on connected membership. name_accounts counts even hidden
  Missing and Pending rows, so a single visible account can acquire a host suffix or change
  words when invisible peers appear. Verified and unidentified accounts can share that name
  space. The 16-word table and repeated " ash" fallback can grow long for many same-host
  unknowns. TUI fit truncates a provider by byte index 2, safe only for today's ASCII names, and
  narrow rows may cut off the distinguishing suffix. GUI relocate keeps an unidentified details
  card only while the entire account vector is equal, including unrelated minute ticks. A
  reply-only login card can close on the next minute without any actual login change. Preserve
  conservative identity checks, but separate presentation time from membership and consider a
  host-local ephemeral selection id. Test hidden peers, more than 16 collisions, narrow widths
  and an unrelated clock tick. A purely visual label must never become a merge key.

## USE-009 - Different limits can carry the same or a wrong tag

**Defect hunt, usage.**

*Different limits can have identical or incorrect tags*

High confidence in rendering, unknown frequency in provider data. docs/layout.md and docs/config.md say tags distinguish multiple limits. shepr-client/src/usage/summary.rs tag drops periods shorter than an hour and truncates other periods to whole hours. Codex accepts arbitrary limit_window_seconds. Main windows of 1800 and 2700 seconds both have empty tags, and 5400 seconds says 1h. The detailed limit formatter already handles minutes.

Separately, server app/usage/readings.rs windows reduces every additional Codex group to Other. Two additional five-hour limits become indistinguishable even in web details and Master warnings. Preserve the allowlist in the protocol. A local ordinal for duplicate labels and accurate compact durations would distinguish the rows without forwarding provider strings.

**Hygiene hunt, usage.**

- client usage/master.rs limit returns a formatted reset string used as a control protocol by
  web assets/app.js ("?" and "due"). usage/summary.rs redoes countdown, duration and scope
  formatting. A 90-minute period becomes 1h in the summary and 90m in details. Sub-hour periods
  lose the compact period, so multiple main windows can be indistinguishable. Multiple
  additional Codex groups all become Other, as do unmatched agy groups, and equal durations can
  yield identical labels in Master warnings. Share typed reset states and exact period
  conversion with explicit compact/full formatting. Give repeated safe scopes a non-identifying
  ordinal where needed. Test equal durations, sub-hour and fractional-hour periods and a changed
  reset label without JS logic changes.

## USE-010 - Invalid percentages are handled differently per provider

**Defect hunt, usage.**

*agy can turn an invalid fraction into a confident percentage*

High confidence in the conversion. In crates/shepr-usage/src/agy.rs decode clamps remaining_fraction to 0 through 1. The quota_families_and_managed_accounts fixture even includes 1.2. That becomes 100% remaining. A negative value becomes a red or amber 0%. A bucket with a missing fraction disappears entirely, taking its known reset with it. With no other usable bucket the whole result becomes a probe error.

This conflicts with the unknown percentage presentation in docs/web.md and the row per limit in docs/layout.md. Preserve valid bucket dimensions with an optional percentage and reject out-of-range values as unknown, as server remaining does for Claude and Codex. I did not verify which malformed values a live CLI can emit.

**Hygiene hunt, usage.**

- claude_api::percent and codex_api::window accept any finite percentage and server
  readings::remaining rejects out-of-range values. ReplyLimits::record refuses fractions outside
  0..1, while agy::decode clamps them into plausible full or empty readings, drops buckets with
  no fraction, then server readings::agy converts left to used and back. The agy test includes
  1.2. Choose explicit per-provider exception rules and convert once to a checked remaining
  percentage. Test negative, over-full, missing, rounding at the low threshold and a bucket with
  only reset data. An unsupported Claude limits array full of malformed entries currently counts
  as a successful empty withdrawal, while a bad Codex group list without plan fails and a plan
  alone succeeds. Distinguish explicit withdrawal from schema failure with fixtures for each.

**Design hunt, usage.**

*Percentages have direction, units and bounds*

Claude direct percent and legacy utilization and Codex used_percent are finite f64 values. Server remaining rejects values outside 0 through 100, subtracts from 100 and rounds. Claude stream utilization is a used fraction checked against 0 through 1. agy remaining_fraction is clamped, multiplied by 100, then server agy subtracts from 100 just to call remaining which subtracts again. An agy value of 1.2 yields a confident 100 and a negative value yields zero. The agy quota_families_and_managed_accounts fixture includes 1.2 but checks family and time. Other adapters reject out-of-range evidence. Whether agy saturation is intended is uncertain.

Use named constructors from used percent, used fraction and remaining fraction, with a bounded RemainingPercent and one rounding rule. Document and test saturation explicitly if agy requires it. Otherwise return unknown for invalid evidence. Preserve real zero. Carry the bounded value through shepr-protocol/src/usage.rs Window, shepr-client/src/usage/summary.rs Figure and shepr-api/src/schema/master.rs Limit with checked deserialization. GUI details currently clamps the bar to 100 while printing the raw number. Test half points, zero, absent and invalid inputs.

## USE-011 - The remembered source list can write a file it later refuses

**Defect hunt, usage.**

*The remembered source writer can publish a file its reader refuses*

High confidence, unusual input. In crates/shepr-usage/src/registry.rs encode caps the count at 64 but never checks the pretty JSON byte length. load rejects more than 65536 bytes. For instance, 64 absolute UTF-8 paths of 1024 bytes already reach the byte limit before keys, punctuation and whitespace. The writer can report success and the next launch lose every remembered source. A later discovery can replace the unreadable registry with a partial set. Enforce the same byte budget during encoding and report omissions.

There is a second count race. Worker::registry_loaded extends any sources discovered during loading with the full disk set without applying the cap to the union, then saves the sorted prefix if discoveries were pending. A newly seen path sorting last can be dropped from disk immediately. Decide admission once for memory and disk.

**Hygiene hunt, usage.**

- registry.rs encode enforces 64 entries but no byte limit. Sixty-four paths of 1100 ASCII bytes
  already exceed load's 64 KiB before JSON overhead. A successful write can be refused on
  restart. Non-UTF-8 entries consume in-memory slots but disappear on disk. A version-1 document
  with missing or non-array sources silently loads empty, malformed rows are discarded, and
  serialization failure falls back to a newline. Use a bounded typed codec whose successful
  output always reloads, propagate serialization errors and count omitted entries. Test escaped
  paths, byte limits, non-UTF-8 and wrong shape. The existing foreign-version test does not
  cover missing sources.
- worker.rs apply_sources admits the first 64 remembered entries, with no replacement for old
  but still existing ones. registry_loaded extends that set with up to another 64 after
  asynchronous startup, then encode takes the first sorted 64. Which entries survive depends on
  load timing. A missing remembered file removes it immediately, even during a transient
  replacement. The server module says every agent directory is remembered. Define one bounded
  merge and eviction rule with an explicit missing-file policy, and test both load orders with a
  full registry.

**Design hunt, usage.**

Worker::apply_sources checks MAX_REMEMBERED_SOURCES on insert. registry_loaded extends with another independently capped set after discovery may already have inserted entries. registry::encode takes the first 64 in sorted order after filtering non-UTF-8, so the persisted winners can differ from memory. Worse, load rejects more than 64 KiB but encode has no byte bound. Enough long absolute paths produce a successful write that the same build will reject entirely next launch. Use one bounded collection with deterministic merge precedence and a serialized byte budget. Test a delayed load with overlapping and disjoint live discoveries and a round trip with long paths. Keep live discovery independent of persistence admission.

## USE-012 - The strict time parser accepts malformed dates

**Defect hunt, usage.**

*The strict time parser guesses malformed dates*

High confidence, low impact with well-formed providers. crates/shepr-usage/src/time.rs promises strict parsing. digits accepts any nonempty width, parse_rfc3339 accepts e.g. 2027-1-2T3:4:5Z, and parse_http_date discards everything before the first comma and space without checking a weekday. civil_to_epoch maps second 60 to 59 in any minute. A malformed scheduled_for can therefore produce a real Codex announcement countdown instead of failing the check. Validate the supported formats before conversion and make the leap-second policy explicit.

**Hygiene hunt, usage.**

- Usage time.rs says parsing is strict. parse_http_date accepts any weekday text before
  comma-space, digits allows variable widths in both parsers, and civil_to_epoch maps second 60
  to 59 on any date. A negative epoch is unknown, including a negative Codex exp, so an already
  expired claim can become no known expiry. transport::retry_after discards numeric overflow
  while clamping representable large values. Define and test the accepted grammar and separate
  invalid or elapsed expiry from missing. Tests should cover bogus weekdays, field widths, leap
  seconds, pre-epoch expiry and decimal overflow.

**Design hunt, usage.**

- shepr-usage/src/time.rs describes strict timestamp formats but digits accepts variable widths, civil_to_epoch clamps second 60 to 59, and parse_http_date ignores the weekday prefix. For example a one-digit month and hour are accepted for scheduled_for. This is a smaller parser contract mismatch. Decide the accepted grammar once in time.rs and test it there. I did not check what malformed inputs providers actually emit.

## USE-013 - The agy login copy assumes its grant does not rotate

**Defect hunt, usage.**

- The agy file path in Probe::run copies the selected file wholesale. It relies on the file grant being reusable. There is no format or grant check that could distinguish a rotating grant. AGENTS.md forbids copying a rotating grant. I found no repository evidence that either supported agy file actually contains one, so this is a conditional assumption, not a confirmed live violation. I found no copy-back of renewals or direct Google request.

**Hygiene hunt, usage.**

- FileLogin is arbitrary bounded bytes. Probe::run copies the whole file to a private home,
  including whatever grant it contains. No code establishes that the selected format cannot
  contain a rotating renewal grant. AGENTS.md requires that distinction. This is a dependency on
  agy's storage contract, not evidence that a live grant rotates. Establish which formats are
  safe to copy, require a validated copyable-login type, refuse unknown cases and test synthetic
  rotating and unsupported forms. Keep renewal inside agy. The desktop path uses the real home
  by design. A file appearing between login and execution can become visible to that child. The
  post-run key check only withdraws results, it cannot undo writes. Verify the CLI's
  storage-selection guarantee or skip ambiguous runs. A host contract needs an integration check
  beyond a Rust lint.

## USE-014 - The public reset feed trusts any lifetime and hides failures

**Defect hunt, usage.**

- The Codex Resets tracker derives its next interval from Cache-Control starting when Tracker::accept runs. It ignores response Age and time spent waiting for collection. A cached response near the end of its lifetime can thus get another full interval. I did not verify the live feed's headers. I found no independent issue with the scheduled-only filter, anonymous request construction, separation from account timers, or clearing on a received failure.

**Hygiene hunt, usage.**

- codex_resets::lifetime accepts up to u32::MAX seconds (over 136 years), prefers s-maxage and
  ignores Age, no-cache and no-store. Tracker::accept enforces only a minimum. A bad success
  header can park an announcement indefinitely in practice, while transport::retry_after caps
  failure hints at six hours. A 304 retains the old ETag even if a replacement arrives. Apply a
  bounded explicit freshness policy, test extreme and conflicting directives and tag rotation,
  and document the minimum request interval separately from notice expiry. docs/web.md only
  describes removal when the feed clears, while docs/layout.md and Tracker also clear on
  failure.
- Tracker::poll timestamps a response at consumption, so a delayed completion starts a fresh
  lifetime when polled. An empty pending receiver beyond REQUEST_BUDGET hides the schedule but
  keeps the slot, no backoff or diagnostic, and a late reply can still be accepted. A
  permanently stuck HTTP thread would keep the server checking every second via service_usage.
  The normal straumr timeout mitigates this. Timestamp completions, separate expired results
  from outstanding capacity, and test a never-completing and a late fake receiver. fetch maps
  build, transfer, body and decode errors to Failure::default, loses all non-429 status codes
  and never logs. Give the anonymous feed its own safe error classes and one transition log with
  retry delay. Keep explicit scheduled-only decoding. I found no path from the public countdown
  to a credit in an account.

## USE-015 - Pane discovery does work on every pass

**Defect hunt, usage.**

- The server recomputes pane hints and rebuilds and sorts the discovery list on every service_usage pass, including when inactive. In server/headless.rs this is part of regular loop processing. The final equality check only saves sending the list. Worth measuring with many panes before changing it.

**Hygiene hunt, usage.**

- Discovery admission is capped, but start_scans reads ProcessInstance::current on the event
  loop and continues on failure without spending a slot. A pass can synchronously sample every
  due failing shell. service_usage also builds all hints before checking for a worker and
  rebuilds and sorts sources even when detached. The module's assignment of blocking work to
  capped threads does not bound these proc reads. Give discovery an explicit per-pass admission
  budget including failures, schedule it on changes or deadlines, and use a fake failing sampler
  to check event-loop work. A permanently blocked scan keeps one of two slots forever. Log the
  transition to exhausted capacity with pane and duration, and test that a late result releases
  only its own slot.

## USE-016 - The usage worker publishes more than its consumers need

**Hygiene hunt, usage.**

*Who should own the facts*

I would replace the public worker snapshot with a small host-side projection. Keep secrets,
identity evidence, request gates and diagnostic detail private to the worker. Give the server
bounded samples, explicit source problems and expiry deadlines. Use one typed window and one
freshness calculation for provider data and Master reply data. Give each client a shared
presentation model with compact and full formats, and derive the Master payload from the same
numeric facts. Keep the public announcement separate from account limits. None of that requires
linking a client to credentials. Preserve brokkr.toml's usage-only-in-server and
shepr-usage-layer rules. Shared non-secret vocabulary could be a small leaf module below both
usage and protocol, or the server could explicitly adapt private provider types into protocol
types. The build already checks dependencies, named numeric constants, environment access and
structured logging. It misses inline literals, independent interpretations of the same value,
and the absence of an event.

## USE-017 - A login directory is not proof of the login a pane uses

**Hygiene hunt, usage.**

- scan reads only HOME and the directory override. SystemIo::read invokes claude::meter using
  the server's environment for a matching directory, regardless of pane origin. A shell-only
  token or key cannot be distinguished from a saved login in the same directory. This is
  evidence about directories, not proof of the login a particular pane or future launch uses.
  Preserve the narrow proc allowlist. Describe this distinction in the display and Master
  warning, and test two panes sharing a directory with different login modes using synthetic
  evidence.

## USE-018 - Any unreadable saved login looks the same as none, and helper errors blur

**Hygiene hunt, usage.**

- reader.rs active_login turns missing, unreadable, malformed, unsupported and expired into the
  same false value. Both active_claude_login and SystemIo::read feed this to server claude.rs
  login. With a helper configured, a transient read error or owner refusal can select a
  different login and with_login replaces the file error. Inherited credentials take priority in
  login, yet SystemIo reads the file first, so even an explicit token can wait behind a hung
  mount. docs/config.md describes a missing or expired login. Pass a typed saved-login result
  and evaluate it lazily after explicit credentials. Test each failure with a counting fake
  helper and an inherited token.
- server claude.rs login calls config claude.rs token_command at time of use, including each
  applicable meter reread. read_to_string has no size or regular-file bound. Every read error
  and invalid TOML becomes no command, while wrong field types, duplicate matching hosts and
  blank commands can become HelperFailed. Missing file, permission failure and typo deserve
  distinct outcomes. Validate the optional global selector once per configuration generation,
  keep token output dynamic, share selection with the private launcher and keep syntax text out
  of diagnostics. Test invalid and unreadable global files and deliberately disabled host
  overrides. The server helper budget of four seconds assumes usage's five-second read deadline,
  with file and config reads outside that budget. Derive the subdeadline from the actual read
  deadline and test a slow selection.

**Hygiene hunt, master-server.**

* claude.rs login resolves explicit OAuth, API key, active file and then the hrafnar helper on each invocation. shepr-config/src/claude.rs token_command rereads XDG config and hostname and deliberately treats unreadable or syntactically broken config as absent. A malformed setting in a readable file is noticed only if fallback is needed. projects.rs hrafnar repeats the path and short-host matching with ASCII case folding versus Unicode lowercasing in helper selection. Use one global registry locator and host selector. Validate the helper setting separately from live credential freshness, and make late refresh and failure policy visible. Test a bad helper hidden by a currently active file. Preserve the documented optional-file behavior.

**Hygiene hunt, agents-host.**

- **Selection depends on ambient inputs at use.** config/claude.rs token_command re-resolves XDG, HOME and host_names and select splits host keys at a dot again alongside platform/host.rs HostNames. _hosts uses Unicode lowercasing while config/machine.rs MachineLabel::same_name uses ASCII. Two FQDN entries sharing a short name cause the same generic error as a wrong value type. Even a file with just defaults requires a hostname. Pass the resolved path and host identity into the loader, keep credential refresh live, and return safe typed reasons for ambiguity, unavailable host and malformed helper. Test the same hostname table through selection and host parsing. docs/config.md intentionally allows late reads of this external file. I would keep that separate from the one-time shepr TOML load.

## USE-019 - Only some credential readers check file ownership

**Hygiene hunt, usage.**

- Usage reader.rs read_source requires a regular file owned by the effective uid even when
  another owner has made it readable. agy.rs read uses a similar cap and regular-file check
  without the owner check. A centrally provisioned readable file can therefore give Unreadable
  for one provider and work for another. ReadFailure::NotAcceptable merges file type and
  ownership. Make the policy explicit in one bounded reader with separate refusal reasons. Test
  metadata using a fake owner and a nonregular scratch object.

## USE-020 - Malformed credential fields fall back to permissive defaults

**Hygiene hunt, usage.**

- Usage credentials.rs parse_claude treats missing, malformed, empty and all-non-string scopes
  alike. An explicit empty list still permits profile requests, while a nonempty list without
  user:profile stops them. Invalid expiry becomes no known expiry. parse_codex uses
  case-sensitive apikey without a token and case-insensitive with one, accepts unknown modes
  with a token, and maps missing or malformed FedRAMP to false despite lib.rs saying missing
  flags never become false. jwt_claims accepts a fourth component and compares unverified
  strings selected independently from several claim namespaces. Whitespace-only IDs survive text
  and can form a known account locally while model.rs fingerprint refuses to export it. Define
  missing, invalid and supported cases per field, share the three copies of text in
  credentials.rs, claude_api.rs and codex_api.rs, and test empty scopes, mixed-case mode,
  invalid routing, malformed claims and blank identifiers. The correct provider defaults need
  contract evidence.

## USE-021 - A bad development port silently disables all meters

**Hygiene hunt, usage.**

- In server app/usage.rs start_usage_tracking a malformed or refused SHEPR_DEV_USAGE_PORT
  returns early without a log, disabling all meters. WORKER_FAILED advises checking the log. A
  well-formed fixture port affects both HTTP paths but leaves agy and the login helper live.
  transport::fetch refuses a non-fixture bearer locally as InvalidHeaderValue, which
  worker::fetch_done records as denied like a remote 403. The window harness separately isolates
  HOME and PATH in scripts/window/mocks.py. Represent fixture mode explicitly, reject bad
  initialization with a sanitized cause and distinguish local refusal from provider denial. Test
  the entire dev adapter with fake IO. Keep the release branch that ignores the override.

## USE-022 - Discovery backoff starts at the second step

**Hygiene hunt, usage.**

- server app/usage.rs PaneDiscovery::uncertain increments before retry_delay shifts. The
  documented first five seconds in server limits.rs is ten, then twenty, forty and sixty. Usage
  schedule.rs Gate::failed starts at step zero. Both invent exponent caps (8 and 16). Use one
  saturating delay calculation indexed by prior failures and table-test the first step and cap.
  A failed rescan leaves pane.found intact, even for an unresolvable override, so an old
  directory still looks actively discovered. Separate last-known from currently confirmed
  evidence and test a changed environment under the same shell.

## USE-023 - Reattaching can briefly show the previous login

**Hygiene hunt, usage.**

- The same predicates are split among credential_for_generation, availability, read_done,
  expire_failed_reads and build_snapshot. An old activation epoch blocks requests while
  availability can still say Usable. server service_usage sets active asynchronously and
  immediately samples the previous snapshot, so a fast reattach can briefly show the old login
  as current until a later projection. Publish a reconciled activation number and derive
  availability and request eligibility together. Test reattach after a login switch with the
  reader blocked.

## USE-024 - Backoff streaks and job priority can starve work

**Hygiene hunt, usage.**

- Gate::throttled and failed increment independent streaks and reset neither until success. A
  network failure, 429 and network failure count as two network failures despite the consecutive
  wording in limits.rs. next_job gives all due identities priority over usage and all usage
  priority over maintenance. Enough changing logins or slow jobs can starve lower classes.
  Specify mixed streaks and fairness, then test alternating failures and a sustained backlog
  with a fake clock. schedule::jitter uses only the account key and DefaultHasher, so concurrent
  hosts with the same account get the same offset on a common build. It spreads different
  accounts locally, with no fleet staggering guarantee. If fleet spreading matters include an
  injected host salt and test it.

## USE-025 - Usage timing policy is partial and reads real clocks

**Hygiene hunt, usage.**

- Usage limits.rs, schedule.rs Timing, server limits.rs and client limits.rs form only a partial
  inventory. USAGE_STALE_MINUTES is independently 12 for "two missed polling cycles" against
  five minutes plus up to 20 percent jitter, excluding transfer time. Worker::run handles first
  plus take(MAX_EVENTS_PER_PASS), up to 65 for a stated maximum of 64. Timing omits the minimum
  sleep, HTTP, agy and reset budgets. Worker::run, next_wake, reader::active_login, transport,
  agy and master/process.rs sample clocks separately. Worker tests use sleeps and real deadlines
  even with FakeIo. Put timing relationships in a tested policy, inject clock samples into state
  transitions and keep real waits in adapters. Add a brokkr clock rule for usage like the client
  rule. Test the exact batch bound, expiry, grace and jitter without sleeping.

## USE-026 - Worker startup, wake and death are not reported

**Hygiene hunt, usage.**

- UsageWorker::start takes a wake callback but the production caller passes an empty closure.
  Server snapshots poll every ten seconds, accelerated to one second by an unrelated pending
  reset and sometimes by reply or announcement boundaries. This also changes agy tick frequency.
  A dead scheduler leaves the last Arc readable, signal ignores send failure and the server has
  no liveness check. start_request consumes host spacing even on spawn failure with no health
  update. Registry loader spawn failure sets only internal health. Use a coalesced change and
  termination notification with a fallback deadline, propagate admission failures and remove the
  unused callback if polling remains. Test dropped workers, failed thread creation and
  independent cadence. Worker and server discovery also duplicate OnUnwind and live-attempt
  accounting. A shared completion guard with panic and cancellation tests would make this
  invariant structural.

**Design hunt, usage.**

- In app/usage.rs start_usage_tracking a main worker start failure disables agy and the public tracker too. agy start drops its error with ok(), yet WorkerFailed tells the operator to check the log. service_usage passes an empty wake callback to the worker at construction and polls snapshots, drives a separate agy thread through readings::agy and polls the public tracker. readings::agy both starts work via tick and maps data. Separate pane discovery, independent provider handles, and pure projection. Let each provider publish its own failed or pending state. Either use the worker notification or remove the unused production callback. Keep the anonymous tracker only on the Master host.

## USE-027 - The source list writer can outlive the server's lease

**Hygiene hunt, usage.**

- RegistryWriter serializes writes inside one worker only. Drop sets closed and wakes the
  detached thread, which takes newest before checking closed. UsageWorker::drop also only sends
  Shutdown. Neither ties the last publish to server data lease release. Exit can lose a pending
  save, and an old writer that survives lease release could replace a newer registry. This is a
  lifecycle risk, not an observed race. Keep the file at shepr-paths' usage_sources_path in
  server-owned data. Tie commit permission to lease lifetime or explicitly discard pending work
  at shutdown. Test two writer lifetimes with a blocked publication and no unbounded shutdown
  wait.

## USE-028 - agy login selection is spread over markers and flags

**Hygiene hunt, usage.**

- Usage agy.rs Probe::login assumes HOME/.gemini/antigravity-cli, three exact filenames and
  existence of a marker. server start_usage_tracking interprets missing, empty, 1, true and on
  as unified and any typo as false. The file child gets a normalized AGY_UNIFIED_LOGIN, the
  desktop child gets none after env_clear (also asserted by
  desktop_uses_real_home_and_fresh_log_only). A selected missing file falls through to desktop
  even if another file exists. The hook override in integration env.rs is expressly for a
  different directory. Centralize selection, validate the flag and document the CLI version
  assumptions. Test both files, marker changes, missing selected file and both child
  environments against sanitized CLI fixtures.

**Design hunt, usage.**

*Keep agy and public resets distinct from account polling*

High confidence in the code paths. I would keep agy's process and desktop setup separate from bearer transport. agy/desktop.rs checks the lock and restricts the bus connection for the duration of the query. These address different moments. The file selection recheck in agy.rs Probe::poll before accepting results is likewise useful. No inference request is needed.

- Probe::run takes Option<&FileLogin> and a shared unified bool. FileLogin.name is a string that also selects marker creation. Make the selected login a variant for legacy file, unified file or desktop, with a typed file revision. Let that selection prepare its command environment. app/usage.rs interprets AGY_UNIFIED_LOGIN, agy.rs login checks the marker, the file branch forwards the switch, and desktop uses env_clear without forwarding it. With an explicit off setting and no legacy file, the desktop child thus lacks the original selection setting. I did not check how agy itself resolves that case. Verify it with a fake child inspecting its environment. Keep the disposable home and desktop proxy lifetimes tied to the prepared run.
- agy::Worker::tick takes only one queued result before waking the thread. A slow query can leave a tick waiting, followed by an immediate second poll that observes a file switch. An earlier success can be shown for an extra projection even when Changed is already queued. Drain to the newest result. Probe::poll also updates cache.file on a change but retains due, correctly preventing an extra query. Keep that constraint.

## USE-029 - The agy desktop route assumes one bus layout

**Hygiene hunt, usage.**

- agy/desktop.rs bus and desktop both construct /run/user/<effective uid>, also spelled in web
  deploy.rs and voice pulse/discover.rs. This expects a systemd-style bus, busctl,
  xdg-dbus-proxy, default Secret Service alias, exact truth output, /bin/false and a short,
  UTF-8, D-Bus-address-safe runtime socket path. The proxy address interpolates socket.display()
  without escaping. A different bus layout, long socket name, comma or lossy path, missing
  utility or changed output can all look like keyring unreachable. Keep fresh discovery and
  prompt filtering. Give platform one explicit local bus locator and address encoder, classify
  unavailable prerequisites, and test alternate roots, special bytes, long paths and locked
  collections. The existing fake proxy prints readiness without verifying socket connectivity or
  the method filter.

## USE-030 - agy helpers are found by one PATH and run by another

**Hygiene hunt, usage.**

- Probe::run only prechecks agy on the desktop path, accepts any absolute executable candidate
  but launches by bare name using PATH from the server and a different cwd. File mode skips the
  precheck. Missing PATH becomes empty. env_clear also removes proxy, custom trust and locale
  settings. Hosts requiring those may fail with generic ProbeFailed. Select an absolute
  executable once per invocation for each helper, preserve the intentionally narrow environment
  and document prerequisites. Test relative-only PATH, absent helpers and launch failure. Keep
  host utility plumbing in platform.

## USE-031 - The agy timeout does not cover the whole query

**Hygiene hunt, usage.**

- AGY_PROBE_TIMEOUT is described as the entire query. login happens before the deadline, proxy
  readiness takes its own full AGY_BUS_TIMEOUT, raw spawn and Proxy::drop kill/wait are
  synchronous, and log reads, rechecks and remove_dir_all can block outside the supervised
  deadline. One stuck operation can stop all future agy updates. Pass remaining time through
  setup, supervise proxy cleanup and surface a stalled probe without admitting unlimited
  replacements. Use fake blocked setup, child and cleanup tests. ChildBudget and stdout/stderr
  caps (1, 262144, 16384, bus 32) are inline despite the limits convention. Name them, and
  separate the log read bound from the HTTP body bound.

## USE-032 - The private agy home can be left behind

**Hygiene hunt, usage.**

- agy.rs Home uses pid and wall-clock nanoseconds for a directory under the server runtime. A
  collision fails the probe. The CLI writes usage.log containing at least an email in the
  expected format, plus possible files in the private home. read caps later ingestion only. Drop
  removes the tree on normal paths, but abrupt exit or failed cleanup can leave credentials and
  personal logs with no recovery path here. Use a shepr-owned private runtime subtree with
  unique reservations, bounded log capture and stale cleanup under ownership of the runtime.
  Test interrupted cleanup, collision and oversized log. I found no direct shepr write back to
  the selected source file, foreign build output or another tool's cache. I did not inspect
  external CLI side effects.

## USE-033 - agy identity and errors are parsed from English logs

**Hygiene hunt, usage.**

- identity parses an English Go source filename, line number and exact log punctuation. A log
  change, excess length, conflicting emails or read error silently prevents merging. decode
  relies on English group descriptions and names, falling back to id prefixes only for an empty
  name. Nonzero exit classification searches English stderr fragments and protocol
  Health::UpdateAgy prescribes 1.5.22+ without version evidence in the probe. Separate
  unsupported output, missing identity and command failures, test renamed and localized
  fixtures, and keep raw logs and emails out of diagnostics. Verify supported versions with
  captured fixtures. No local test can guarantee a future CLI contract.

## USE-034 - A cached agy result can hide a readable login

**Hygiene hunt, usage.**

- Probe::poll uses a one-slot wake and queued results. Worker::tick returns the last result
  before the requested login check completes, including on reattach. A transient login IO error
  publishes Failed without changing cache.due. When the same file becomes readable, poll can
  return None until the old cadence expires, leaving Failed displayed. A queued wake can also
  run after detach. Separate validation of a cached sample from query cadence and pass an
  activation generation. Test a switch while detached, a transient read error and a pending wake
  at detach. The unsized result channel alone is not evidence of unbounded growth here, since
  each tick consumes before offering one wake.

## USE-035 - Request target, version and encoding rules are built twice

**Hygiene hunt, usage.**

- Server start_usage_tracking formats shepr/<version> from the server package. Usage
  codex_resets::fetch builds it independently from the usage package. Both Cargo.toml versions
  are currently 0.1.0. transport::fetch and codex_resets::fetch independently construct loopback
  URLs with a full URL as path, scheme policy and identity encoding. Only the provider path
  explicitly refuses non-identity response encodings. Centralize target selection, version and
  transfer policy with separate anonymous and authenticated request constructors. Keep the
  fixture bearer guard and extend the existing anonymous loopback test to compare versions,
  encoding handling and fixture routing. The two auth surfaces should remain distinct by type.

## USE-036 - The Codex Resets address is spelled in several clients

**Hygiene hunt, usage.**

- codex_resets.rs STATUS, client usage.rs CODEX_RESETS_URL, TUI shell/sidebar/usage.rs SOURCE,
  GUI usage.rs reset_banner, web assets/index.html, docs/layout.md and docs/web.md independently
  name codex-resets.com. scripts/window/mocks.py and the Rust loopback test also pin the API
  path, scripts/web/test.py pins link text. The test fixtures should stay independent checks.
  Export one public origin and derive the display host and API URL, or check the static HTML and
  docs against the runtime constant at build time. Provider URLs, beta version, request headers
  and response keys are external contracts. I found no evidence justifying removal of Claude's
  legacy response forms. Check them against sanitized multi-version fixtures.

**Hygiene hunt, web-chat.**

- index.html duplicates shepr-client usage.rs CODEX_RESETS_URL and the
  codex-resets.com label in GUI usage.rs, TUI shell/sidebar/usage.rs and
  docs/web.md. usage.rs snapshot already supplies the notice. Include its
  destination and label there or validate all static copies in the build.
  scripts/web/test.py checks link text, not the target.

## USE-037 - Provider window vocabulary is interpreted at every layer

**Hygiene hunt, usage.**

- The window vocabulary is repeated in claude_api.rs (session, weekly_all, weekly_scoped, legacy
  keys and durations), agy::decode (5h and weekly), server readings::windows and
  ReplyLimits::record (kind strings and 18000/604800), client usage/summary.rs (604_800) and the
  window mock program. ClaudeLimit carries raw kind into the server for another classification.
  A modern weekly model is deduplicated against legacy Opus or Sonnet only by exact
  case-insensitive name, so a versioned display name can become Other alongside a legacy model.
  Convert each external dialect to a typed period and safe scope once. Test modern plus legacy,
  model aliases, scoped surfaces and unknown kinds through to display. Keep copied wire
  spellings in independent external fixtures with a parity check.

**Design hunt, usage.**

*Normalize provider windows before publication*

High confidence. The private response model extends too far up the stack. shepr-usage/src/claude_api.rs parse_usage decides which kinds imply a period, which are unscoped and which models suppress legacy blocks. shepr-server/src/app/usage/readings.rs windows interprets the raw kind, surface and model again to decide scope. ReplyLimits::record in that server file parses a third Claude response shape, assigns periods and validates fractions. For example a limits[] kind of five_hour with no scope is Main to the server but has no duration in the modern parser and does not suppress the legacy five_hour block. This is a possible input, not a claim that Claude sends it.

In shepr-usage/src/codex_api.rs and model.rs a group has two optional windows. worker.rs resets and server windows independently flatten the groups. Both include additional groups today and correctly delegate reset precedence to CodexWindow::resets_at. agy.rs decode already reduces provider labels to Family. The server should not have to know any provider's JSON vocabulary.

Move the stream decoder beside the Claude endpoint decoder, retaining a distinct partial reply update keyed by generation and period. Keep replacement of whole endpoint samples distinct from independent reply expiry. Give each adapter one conversion to a normalized window with allowlisted scope, optional duration, optional remaining percent, absolute reset and observation source. Iterate that collection for follow-up scheduling and projection. An unknown period stays unknown. Keep raw model names, metered features and provider text inside the adapters. If two additional groups have identical periods, both currently render as the same Other label and can generate indistinguishable warnings. A per-sample ordinal could distinguish them without forwarding provider text or inventing a durable identity.

## USE-038 - The worker keeps facts no consumer reads

**Hygiene hunt, usage.**

- model.rs and the worker maintain Plan, credential plan hints, profile metadata and health,
  Claude is_active, Codex reached_type, allowed, limit_reached and strings for additional
  groups. Production projection reads none of those values except the main/additional
  distinction. Tests assert several parsed values, and equality can cause new revisions, but no
  display or Master decision consumes them. FailureClass::Dns has a server match and no
  constructor in transport::failure. Remove unused facts or give them an explicit consumer. Keep
  profile identity refresh, the Codex plan-only shape check and any needed group presence
  checks. Do not convert an unused verdict to a percent. A private worker model and a
  production-consumer check would expose new unused fields. Review public exports manually since
  ordinary dead-code lints miss them. Usage lib.rs and the brokkr layer description also omit
  agy and the separate public feed.

**Design hunt, usage.**

Shrink the worker's public output with this change. model.rs Plan, ClaudeLimit.is_active, CodexGroup.allowed/limit_reached, CodexMeasurement.reached_type, the raw additional group strings, AccountView.profile and much of the source graph are carried through publication with no corresponding display consumer. The only production importer is the server. Preserve shape recognition (including a plan-only Codex withdrawal), profile identity refresh, scheduling and useful diagnostics. Drop unused metadata from the published model and avoid collecting facts used only by tests. Move response-shape tests to the adapters and test the small projection separately. The server's usage_projection_uses_real_duration_relative_reset_and_whitelisted_data currently builds most of a provider response by hand.

## USE-039 - Window and account counts have no limit

**Hygiene hunt, usage.**

- HTTP response byte bounds do not bound the aggregate number of displayed windows or accounts.
  Tiny entries such as many Claude objects with kind only can expand into thousands of Window
  objects per account. server/headless/render.rs clones readings, client usage/master.rs expands
  them to named JSON records, web assets/app.js builds rows for all, and Master warning joins
  every low limit into one persisted advisory. Multiple bounded samples can exceed the
  protocol's 1 MiB initial JSON request budget and disrupt an unrelated order. The Master
  history context budget is not a limit on accounts attached in app/master/mod.rs model_input.
  Set explicit per-sample and aggregate budgets with visible omission or unknown status, and
  test serialized maximum orders, repeated low windows and large DOM input. I did not measure
  actual endpoint sizes.

## USE-040 - Reply limits from one event can be read half updated

**Hygiene hunt, usage.**

- ReplyLimits::record and windows lock the vector separately for each period and each read. A
  projection between inserts can see one new and one old window from the same unified event. The
  per-window updates are intentional for partial replies. Apply each event atomically under one
  short lock and test a two-window update with a concurrent reader. Poison recovery currently
  accepts partial state. The capacity uses server limits.rs MASTER_ACTIVE * 2, the only
  production use of MASTER_ACTIVE. It limits entries, not complete generations, so partial
  updates can evict one window of another token. Name the actual budget and test eviction. The
  cloned cache is supplied by master/mod.rs master_request, which silently creates an unobserved
  default cache if usage is absent. Make a disabled sink explicit.

## USE-041 - What counts as low is decided in four places

**Hygiene hunt, usage.**

- The low rule has four owners. client limits.rs USAGE_LOW_PERCENT is used by Figure::low, GUI
  usage.rs details tests <= 10 directly, web assets/app.js showUsage tests <= 10, and server
  app/master/readings.rs warning tests <= 10. docs/web.md and docs/drive.md also specify ten.
  They agree today. Put the inclusive predicate on a checked percentage below the server and
  clients, send a low flag to JS and check 9, 10, 11 and unknown in every adapter and the docs.
  The current GUI detail uses the idle color for unknown while summary and TUI mute it and the
  phone omits the bar.

**Hygiene hunt, window.**

- **Account thresholds and names have two sources.** usage.rs details uses p <= 10, summary calls Figure::low in shepr-client/usage/summary.rs backed by USAGE_LOW_PERCENT. shepr-web/src/assets/app.js and docs/web.md repeat 10. reset_banner prints codex-resets.com beside the shared CODEX_RESETS_URL, shepr-client/shell/sidebar/usage.rs has SOURCE and the web HTML has both. notice and explanation translate Health again alongside login_problem and Health::message. Keep common threshold, reset attribution and health semantics in the usage projection, allow short and long variants, and fixture-check web and docs at 9, 10, 11 and unknown. Existing code agrees on the threshold.

**Hygiene hunt, web-chat.**

- usage.rs correctly reuses shepr-client usage::limit, reply_age and
  reset_notice and excludes raw identity. But app.js showUsage interprets
  '?' and 'due' display text as protocol states. It repeats <= 10 from
  shepr-gui usage.rs details and shepr-client limits.rs USAGE_LOW_PERCENT
  used by usage/summary.rs Figure::low. shepr-server app/master/readings.rs
  also uses 10 for low readings. docs/web.md promises that threshold.
  Return typed reset state and low from the shared usage owner. Decide
  explicitly if Master advice tracks the same threshold. Test null, 0,
  10, 11 and elapsed readings across clients.

**Design hunt, usage.**

*Who calls a budget low?*

All four answers are <= 10 today. shepr-client/src/usage/summary.rs Figure::low uses client limits.rs USAGE_LOW_PERCENT for the TUI line and GPUI summary. shepr-gui/src/usage.rs details, shepr-web/src/assets/app.js showUsage and shepr-server/src/app/master/readings.rs warning hardcode 10. Put is_low on the bounded remaining percentage in a production layer shared by protocol, client and server. Send the result with browser rows. The Master decision to warn only for a current host on a matching Start remains server policy. Test 0, 10, 11 and unknown once.

**Design hunt, web-chat.**

*Account details still repeat two policy choices*

High confidence. shepr-web/src/usage.rs account and shepr-gui/src/usage.rs details independently hide windows unless Health::Current, add missing_percent_reason, and call limit and reply_age. shepr-client/src/usage/summary.rs Account::standing also gates figures on Current, and usage/master.rs master_accounts suppresses left for noncurrent accounts while preserving other timing data. Keep those different output needs. Provide a shared current-figures accessor and a detailed row with full label, age and reset state. The account merger, expiry calculation and reset_notice already have shared owners.

What counts as low is answered by app.js showUsage, GUI details and Figure::low via shepr-client/src/limits.rs USAGE_LOW_PERCENT. All use <= 10. Carry the shared result to the phone. limit returns a tuple with reset prose, summary.rs independently maps remaining_minutes to '?' and 'due' and compact durations, and showUsage interprets those English sentinels. Use Unknown, Due or Remaining(minutes), retaining compact and full formatters. index.html also hardcodes the same announcement URL as shepr-client/src/usage.rs CODEX_RESETS_URL. Supply it with the reset notice. Keep the existing privacy boundary that omits raw account identity.

## USE-042 - Login problems are worded differently by each client

**Hygiene hunt, usage.**

- protocol Health::message owns English UI text, client usage/summary.rs adds login_problem and
  standing, GUI usage.rs adds urgent, notice and explanation, and web account sends the protocol
  message directly. ClaudeHelperFailed becomes "sign in" in the TUI versus checking the hrafnar
  command in GUI details. GUI summary ignores Standing::Reason text and can reduce a network
  failure to "No limits". A verified account with failed refresh can have a reason in TUI but
  only a generic badge in GUI. Some divergence is intentional for space and docs/layout.md
  explicitly hides empty rows. Put severity, remedy, compact and detailed labels in one client
  table, exhaustively match Health and test all views, including failures without verified
  identity and a healthy peer. Leave the wire carrying facts.

**Design hunt, usage.**

*What should a login warning say?*

Protocol Health::message owns operator prose, including agy version advice. Client summary.rs login_problem sets the urgent subset and short remedy. TUI warnings uses it. GUI urgent delegates but notice rematches the variants for badges and explanation adds remedies. GUI summary consumes Standing::Figures and discards Standing::Reason, so a verified network failure says 'No limits' there and 'check network - retrying' in the TUI. ClaudeHelperFailed gets 'sign in' in the TUI and advice to check the command in GUI details. The web sends only Health::message. Give shepr-client one health presentation mapping with urgency, short remedy, badge and detail. Leave truncation, whether to show a full card, colors and space pressure with each renderer. Keep Health a typed protocol outcome.

## USE-043 - Reset notices are formatted twice and warnings miscounted

**Hygiene hunt, usage.**

- client usage.rs reset_notice and TUI reset_label independently distinguish untimed, elapsed
  and future announcements. TUI collapses "Still pending" to "pending" and sometimes drops
  "reset" for banked notices. docs/layout.md names the longer strings. GUI and web share the
  full formatter. Keep width as an input to a shared formatter and snapshot all states in both
  widths. TUI warnings deduplicate already formatted provider/host/remedy strings, then say "fix
  N logins". Two failed logins with one remedy can count as one. Count distinct problems before
  formatting or call them host warnings. Test duplicate logins and a one-row budget.

**Design hunt, usage.**

- In codex_resets.rs decode accepts only an explicit scheduled reset. Tracker, server readings::codex_reset and protocol CodexReset correctly keep the announcement independent of measured limits. Keep this invariant. Replace banked bool and Option<u64> sentinel minutes with a kind and explicit time pending, past projection still pending, or time remaining. Client reset_notice and TUI reset_label independently decode those three states today and agree. Keep narrow text formatting separate. Tracker::poll currently returns None for no announcement, failed fetch and no result yet. Its internal Failure drops nearly every cause. A typed internal fetch status would let diagnostics distinguish withdrawal, unavailable data and a failed refresh without displaying a stale banner or adding a new user warning.

## USE-044 - Readings sent with an order may differ from the last frame

**Hygiene hunt, usage.**

- web fleet.rs run updates the accounts watch before sending the browser snapshot. web main.rs
  connection samples it when the queued Say or Session is consumed, and GUI master/mod.rs fills
  the accounts when processing the command. Thus model readings are current to the submitting
  client process, not guaranteed identical to the last painted frame. The web
  has_changed().is_ok() tests whether the sender is alive, not whether a change occurred. Reuse
  of unchanged readings is correct here. Name this as a live-snapshot operation and test queued
  orders and disconnect. I found no browser-supplied identity or arbitrary readings flowing
  through web master.rs, and app.js clears old accounts and the announcement on socket close.

## USE-045 - Usage logs miss failures and repeat others

**Hygiene hunt, usage.**

- worker log_failure emits endpoint, status and class, with the cause under class rather than
  the error key described by scripts/check_structured_logs.py. It conflates initial and refresh
  profile jobs and has no safe source correlation or retry time. server log_snapshot emits INFO
  Ok on any changed revision, even with all reads failing, counting retained measurements that
  project discards. Discovery uncertainty uses permitted debug calls but spawn and deadline
  failures can go silent. agy startup uses .ok(), absent HOME and spawn failure both become
  WorkerFailed, login read errors return before logging, and poll logs only three problem
  classes. A repeated keyring failure can warn every cadence while a timeout never warns there.
  Emit transition events with operation, ephemeral source number, safe cause, count and retry
  delay. Test through a captured structured sink with repeated failures and recovery. The
  existing checker verifies log syntax, not semantic completeness.

## USE-046 - Usage errors and Debug output can carry private values

**Hygiene hunt, usage.**

- server_sources logs %error from core env.rs EnvError, whose whitespace and not-absolute
  variants include the raw value. RegistryWriter logs the full registry path. These can disclose
  home names, account paths or arbitrary malformed environment text. Usage secret.rs masks
  Secret Debug, but Generation, Routing, AccountKey, credentials' identity hints, UsageSnapshot
  and transport Outcome derive Debug over digests, raw identifiers or provider JSON. I saw no
  current production dump of those values or bearer tokens. Remove broad Debug on private
  payloads or redact it, log the variable name and refusal kind, and test sentinel paths,
  identifiers and tokens never appear. Secret and SecretBuffer also duplicate the volatile wipe
  loop. Share a private byte owner and keep its guarantee limited to its own allocation.

## USE-047 - Launch evidence, pollable logins and accounts share types

**Design hunt, usage.**

*Separate launch evidence, credentials that can poll, and account identity*

High confidence in the type confusion risk. I found no actual export of a private generation to a client.

- shepr-usage/src/credentials.rs Credential is a product of provider, optional Secret, Routing and IdentityHints. External Claude is encoded as a usable credential with no bearer. Worker::reconcile_generation interprets absence as ExternalToken, candidate_jobs excludes that problem, start_request checks the bearer again and server project recognizes a usable unresolved key plus that problem as a request to consult Master replies. The declared meaning of has_usable_credential (can serve a request) is false for precisely this case.
- Use variants for saved Claude, routed Codex and reply-only Claude. Only a pollable variant can build a Request. Carry a reply generation directly to the reply source. Keep the rule that an incomplete Claude profile and a Codex credential without matching claims can still have separate unmerged measurements. Use distinct principal and billing context fields with nonblank constructors. claude_api::text and credentials::text/scalar_text admit whitespace-only strings, worker succeeded and codex_identity can call those known, then model.rs AccountKey::fingerprint refuses them. Codex id_token_bound is Option<bool> plus optional principal. Return matched binding, missing claims or conflicting evidence from the parser, then reconcile across holders. Keep the re-evaluation when the id token alone changes.
- Generation::local_digest, shepr-server/src/claude.rs exec and NO_EXTERNAL_LOGIN, app/master/process.rs exchange, and app/usage/readings.rs ReplyWindow and ReplyLimits all turn the launch binding into a bare 32-byte array. AccountKey::fingerprint, agy.rs identity, FileLogin::key and protocol Reading.identity use the same primitive for three different purposes. Use a private launch prefix codec with explicit absent/present, a local generation type all the way to the cache, a separate agy file revision and a publishable account fingerprint type. Confine byte conversion to the pipe and serialization boundaries. Only an established account can mint a fleet identity. Keep the provider in the fleet key. shepr-client/src/usage.rs merge and shepr-gui/src/usage.rs relocate independently implement the same provider plus present fingerprint comparison today. Give Reading a fleet_key() returning an optional key and use it in both. Two absent keys still never match. Preserve the GUI's separate unchanged-snapshot rule for an open unidentified card.

## USE-048 - Three sites choose which machines feed the usage view

**Design hunt, usage.**

There are also three ways to select fleet inputs. Client WindowSession::usage and codex_reset require EndpointView.target. shell/master/input.rs master_key repeats the filter while collecting targets. shell/sidebar/usage.rs reserve filters state.usable and snapshot separately for accounts and reset. They agree because shell/window.rs window_endpoints and shell/endpoints.rs currently give every Online endpoint a generation and snapshot. Give the shell one iterator over live labeled snapshots with targets and a combined usage projection. Keep the TUI row budget and omission policy local.

## USE-049 - Scheduling and IO are mixed in the usage worker

**Design hunt, usage.**

*Put scheduling and effect ownership on explicit boundaries*

High confidence. shepr-usage/src/worker.rs owns a useful single serialized event loop. Keep that ordering. Split the state transitions from thread creation, channels, wall clock reads and I/O. The existing UsageIo isolates reads and requests but worker/tests.rs still shortens real delays, sleeps and polls for intermediate states. A pure scheduler taking time and events and returning work would let tests step through the missing interleavings above. Keep a small number of thread and wake integration tests.

- Job and GateKey mirror each other. candidate_jobs separately supplies numeric priority, lookup key, job and generation, and Job::gate rebuilds the key on completion. Worker::host_of, build_request, log_failure and succeeded each dispatch the endpoint. Use one job key with methods for priority, endpoint and scope, and a selected attempt that binds it to its generation. Identity and routine profile share an endpoint but have different scheduling subjects. Preserve that distinction. Use separate attempt, incarnation and activation types for Event::ReadDone, ReadAttempt, live_reads and pending. Physical occupancy is the map of outstanding attempts. readers and server UsageTracking.scans_alive separately count maps that already enforce one live attempt per key.
- Worker::fetch_done classifies HTTP outcomes for logging, again for whether a changed binding matters, and again for the action. The answers agree today for 401, 403 and 429. A local transport::Outcome::Refused also becomes a denied generation and ultimately 'denied - check access'. transport.rs fetch even calls a development fixture refusal InvalidHeaderValue. Classify once into credential rejection, provider denial, local refusal, throttle, retryable failure or successful response. Derive both logging and scheduling scope from that outcome. Keep refusal attached to the exact generation even after rebinding.

# How each report spells its paths

**Hygiene hunt, agents-host.**

Static inspection only. I followed consumers outside the seven crates, excluding drive project resolution. Paths like integration/env.rs mean crates/shepr-integration/src/env.rs. Confidence is high in the code paths and comparisons below. Conditional consequences are predictions from those paths. I did not run builds, tests, agents, Git probes or host experiments, inspect installed configs, verify external tool versions or consult other reports. There is no evidence here that a particular host has experienced a failure.

**Hygiene hunt, master-server.**

Static review only. I read the production scope, checked relevant tests, documentation and build rules, and followed contracts across the CLI, config, paths, usage, transport and client boundaries. No builds, test runs, live requests, real credentials, host inspections or external tool checks. Below, bare filenames refer to crates/shepr-server/src/app/master/. Server paths are relative to crates/shepr-server/src/. Schema means crates/shepr-api/src/schema/master.rs. Each item gives the evidence and a way to keep the fix in place. Confidence is high for code paths and literal comparisons. Where consequences depend on timing, installed tools or data, I call that out. The order follows the flow of work.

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

# What the hunters would keep, and what they did not check

**Defect hunt, usage.**

- I found no separate defect in the private Claude reply digest matching, per-window reply ages, positional protocol encoding, TUI overflow accounting, or the web tab's low colour threshold and disconnect clearing. I did not inspect live provider schemas, desktop bus behavior, screenshots or runtime scheduling. The shared projection issues above reach those displays even when the display code behaves as written.

**Hygiene hunt, usage.**

The production projection uses allowlisted scopes, health and numeric fields.
AccountKey::fingerprint withholds unresolved credentials, client merge does not join missing
identities, and web JSON and Master accounts omit the merge digest. The private Master pipe
reports the actual launch generation and only rate_limit_event data feeds ReplyLimits. I found
no measurement-only Claude prompt, direct Google request, direct CLI print on this path, or lock
held across network IO or async suspension in the inspected usage code. The registry writer
releases its pending lock before publishing. The TUI account-name expect follows construction
with one reporting host and no intervening host removal. I found no reachable empty-host abort
there. These observations are limited to this static review.

**Design hunt, usage.**

The dependency ban on clients linking shepr-usage is sound. Put wire-safe quantities and outcome types in a low shared layer, keep credential-bearing types private, and leave renderer prose in shepr-client. Whole-response withdrawal, Codex absolute-reset precedence, one shared Gate implementation for backoff, generation-specific refusals, per-host fleet health, and the existing separate treatment of public notices and partial Master replies are useful seams. Keep name_accounts as the single naming owner. The TUI budget planner, GUI card relocation behavior and browser DOM construction have different jobs. Sharing the evaluated data gives them consistent facts without requiring a common widget system.
