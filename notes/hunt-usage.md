# Account limits defect hunt

Static review only. I traced the provider adapters, scheduler, server projection, wire types, client merge, Master input and warnings, and all three displays. I read the relevant contracts in docs/config.md, docs/layout.md, docs/drive.md and docs/web.md and checked the reference material for usage requirements. I inspected tests as examples. I did not run tests, build, launch a client, inspect real logins or query any service. The examples below are code traces. Confidence refers to the code path, not how often the input occurs in production.

## 1. A returning saved Claude login can lose almost an hour of readings

High confidence. In crates/shepr-usage/src/worker.rs, Worker::succeeded schedules the successful Job::Identity gate for PROFILE_REFRESH_INTERVAL (one hour) and stores the resolved identity in generations. The gate and its answer have different lifetimes.

1. Let a single saved Claude login resolve successfully and finish its usage request.
2. Let one credential read find the file missing, then restore the same file. Switching away and back works too. Assume no request is in flight at removal.
3. read_done drops the holder. collect_garbage deletes the generation, leaving the identity gate. Even a retained measurement has no source and project omits it.
4. reconcile_generation recreates the same generation as Pending. candidate_jobs can only bootstrap it through the surviving gate. No account can use it until then.

This defeats the five minute usage cadence for a usable login. The one hour interval in limits.rs is for refreshing known profile metadata. There is no known profile here. Keep the successful binding as long as its gate, or discard the successful bootstrap delay when discarding the answer. Preserve actual backoff and refusal records.

## 2. Expired percentages survive a reset and can trigger a false Master warning

High confidence. docs/web.md says the percentage is unknown after reset. The protocol Window says the elapsed window says nothing about its successor. In crates/shepr-server/src/app/usage/readings.rs, account and agy compare reset seconds to the start of the current minute. In crates/shepr-client/src/usage.rs, remaining_minutes rounds the absolute reset up and uses that same floored minute.

At 12:00:40 with a 12:00:05 reset, a current reading with 3% left still says 3% and one minute remaining. This happens even on a fresh projection after reset. A successful replacement poll can shorten the error. agy has no reset follow-up. The ten second server projection interval can add further delay. The TUI, native window, web and master_accounts all consume the result. Readings::warning can warn on that expired 3%.

Use actual server time for expiry and round only the difference for display. Schedule the next projection at the boundary for all windows. service_usage currently does that only for reply windows, whose cache correctly tests seconds. The separate codex_reset announcement already calculates the difference before rounding.

## 3. Master can miss a low limit on the very machine being started

High confidence. docs/drive.md promises a warning for a candidate at 10% or less. In crates/shepr-client/src/usage.rs, merge ranks observed_at ahead of health. A failed login can retain the newest measurement. The sidebar test figures_need_a_current_reading_and_an_unexpired_window deliberately covers the resulting display policy.

Take a verified account on A and B. A measured 5% a minute ago and then expired. B measured 6% two minutes ago and remains Current. Both resets are in the future. A wins. usage/master.rs master_accounts sets every left to None because A is expired. crates/shepr-server/src/app/master/readings.rs warning finds B Current for a start on B but has no percentage to check. Neither a warning nor B's usable figure reaches Master.

Keep the newest whole sample rule for display, including genuine withdrawals. Retain the evidence needed for the target host's warning separately. Once merge reduces the other hosts to health alone there is no way for the server to recover it.

## 4. A session choice can replace the submitting client's readings

High confidence in the substitution. docs/drive.md says an order carries its issuing client's snapshot. In crates/shepr-server/src/app/master/mod.rs, Command::Say sets readings.current and records Held when a session choice is needed. Held retains the text. Command::Session unconditionally replaces readings.current before turning that held text into Owner. The native client supplies its current display in shepr-gui/src/master/mod.rs and the web service supplies its own watch value in shepr-web/src/main.rs.

Submit on a desktop that sees a low account, then choose Continue on a phone whose fleet has not attached yet. The order now reaches the model with the phone's empty list and loses the warning. A held order is also recoverable from history without its original readings. Bind the submission snapshot to the held order, including through recovery, or explicitly change the contract if the choosing client's view is intended to win.

## 5. A single hung reader can remain 'checking usage' forever

High confidence. crates/shepr-usage/src/limits.rs gives unreadable sources 60 active seconds of grace. In worker.rs only ReadResult::Failed starts failing_since. A first read that hangs crosses the five second deadline without a completion. A late completion sets unconfirmed and returns before starting the streak. Exhausted reader slots also only set a flag.

Worker::availability reports Stalled or ReadersExhausted with persistent false indefinitely in these cases. expire_failed_reads never releases a previously held binding. Requests do stop. Server source_health maps the transient state to Pending, so the user never sees the persistent failure. The test the_failed_read_grace_ends_even_while_the_next_read_hangs first injects invalid JSON, which starts the missing timer.

Start the active-time streak when the deadline or capacity failure is observed. Keep accounting for the actual thread separately until it exits. Exercise a hang without a preceding parse error and a succession of late completions.

## 6. Measured accounts and their schedules accumulate for the life of the server

High confidence. Worker::collect_garbage retains any account with a measurement regardless of remaining sources or age. prune_gates treats all those keys as live. build_snapshot clones their measurements and searches generations and sources for every one on each pass. Only the server's project later filters out empty source lists.

In particular a Codex login without a matching ID token gets an unresolved key per access-token generation. Each rotation that gets a successful measurement adds another permanent entry, even though the number of directories stays constant. Once MAX_GATES is exceeded the worker can also log exhaustion every pass. This defeats the intended pruning of idle schedules in limits.rs. Retain orphan measurements for a bounded useful time and keep outstanding backoff independent. I did not measure memory or the rotation rate.

## 7. A change in Codex identity evidence can bypass throttling

High confidence for this sequence. credentials.rs deliberately excludes the ID token from Generation. worker.rs reconsiders the binding when the ID token changes. A missing ID token followed by a matching one changes AccountKey from Unresolved to Codex with the same access token and route.

If the unresolved request returned 429 with Retry-After, the delay remains on Usage(Unresolved). The now verified key can poll at the next host slot. If the binding changes during the request, fetch_done drops the 429 altogether via the bound check. This contradicts schedule.rs's promise that deduplication preserves backoff. Carry a lower bound for the same request credential across identity changes without transferring unverified measurements. The existing binding change test does not combine it with throttling.

## 8. Two directories for one account can hide a broken login

High confidence. In server app/usage/readings.rs, account looks at source failures only when no credential is usable. project skips every source with an account. For example, point the default and override Codex directories at distinct generations for the same verified principal and account. Let one expire while the other remains usable. The worker has both source statuses. The wire gets one Current reading and loses the expiry entirely.

The host login advice in docs/config.md and docs/layout.md cannot identify this failure, even when the expired directory is the one used for launches. The client can show failures on another host, but no client can recover this one. Preserve distinct login problems alongside the one host measurement without exporting paths or duplicating the account.

## 9. Native details close on ordinary clock updates

High confidence. crates/shepr-gui/src/main.rs calls usage::relocate when the account list is replaced. For an account without identity, relocate requires equality of the entire old and new lists. Reading equality includes minute. Even a missing login has that clock, and a change to an unrelated host also breaks equality.

Open the details promised by docs/layout.md for a reply-only Claude account or a missing login just before a minute changes. The next clock update clears usage_detail without a close action. The same check can drop a click between rendering and dispatch. Preserve selection for an unambiguous host and provider when only time or unrelated rows changed. Keep refusing ambiguous replacements.

## 10. Different limits can have identical or incorrect tags

High confidence in rendering, unknown frequency in provider data. docs/layout.md and docs/config.md say tags distinguish multiple limits. shepr-client/src/usage/summary.rs tag drops periods shorter than an hour and truncates other periods to whole hours. Codex accepts arbitrary limit_window_seconds. Main windows of 1800 and 2700 seconds both have empty tags, and 5400 seconds says 1h. The detailed limit formatter already handles minutes.

Separately, server app/usage/readings.rs windows reduces every additional Codex group to Other. Two additional five-hour limits become indistinguishable even in web details and Master warnings. Preserve the allowlist in the protocol. A local ordinal for duplicate labels and accurate compact durations would distinguish the rows without forwarding provider strings.

## 11. agy can turn an invalid fraction into a confident percentage

High confidence in the conversion. In crates/shepr-usage/src/agy.rs decode clamps remaining_fraction to 0 through 1. The quota_families_and_managed_accounts fixture even includes 1.2. That becomes 100% remaining. A negative value becomes a red or amber 0%. A bucket with a missing fraction disappears entirely, taking its known reset with it. With no other usable bucket the whole result becomes a probe error.

This conflicts with the unknown percentage presentation in docs/web.md and the row per limit in docs/layout.md. Preserve valid bucket dimensions with an optional percentage and reject out-of-range values as unknown, as server remaining does for Claude and Codex. I did not verify which malformed values a live CLI can emit.

## 12. The remembered source writer can publish a file its reader refuses

High confidence, unusual input. In crates/shepr-usage/src/registry.rs encode caps the count at 64 but never checks the pretty JSON byte length. load rejects more than 65536 bytes. For instance, 64 absolute UTF-8 paths of 1024 bytes already reach the byte limit before keys, punctuation and whitespace. The writer can report success and the next launch lose every remembered source. A later discovery can replace the unreadable registry with a partial set. Enforce the same byte budget during encoding and report omissions.

There is a second count race. Worker::registry_loaded extends any sources discovered during loading with the full disk set without applying the cap to the union, then saves the sorted prefix if discoveries were pending. A newly seen path sorting last can be dropped from disk immediately. Decide admission once for memory and disk.

## 13. The strict time parser guesses malformed dates

High confidence, low impact with well-formed providers. crates/shepr-usage/src/time.rs promises strict parsing. digits accepts any nonempty width, parse_rfc3339 accepts e.g. 2027-1-2T3:4:5Z, and parse_http_date discards everything before the first comma and space without checking a weekday. civil_to_epoch maps second 60 to 59 in any minute. A malformed scheduled_for can therefore produce a real Codex announcement countdown instead of failing the check. Validate the supported formats before conversion and make the leap-second policy explicit.

## Additional observations and limits of the review

- The agy file path in Probe::run copies the selected file wholesale. It relies on the file grant being reusable. There is no format or grant check that could distinguish a rotating grant. AGENTS.md forbids copying a rotating grant. I found no repository evidence that either supported agy file actually contains one, so this is a conditional assumption, not a confirmed live violation. I found no copy-back of renewals or direct Google request.
- The Codex Resets tracker derives its next interval from Cache-Control starting when Tracker::accept runs. It ignores response Age and time spent waiting for collection. A cached response near the end of its lifetime can thus get another full interval. I did not verify the live feed's headers. I found no independent issue with the scheduled-only filter, anonymous request construction, separation from account timers, or clearing on a received failure.
- The server recomputes pane hints and rebuilds and sorts the discovery list on every service_usage pass, including when inactive. In server/headless.rs this is part of regular loop processing. The final equality check only saves sending the list. Worth measuring with many panes before changing it.
- I found no separate defect in the private Claude reply digest matching, per-window reply ages, positional protocol encoding, TUI overflow accounting, or the web tab's low colour threshold and disconnect clearing. I did not inspect live provider schemas, desktop bus behavior, screenshots or runtime scheduling. The shared projection issues above reach those displays even when the display code behaves as written.
