# Hygiene hunt - account limits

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

## Who should own the facts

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

## Discovery and choosing a login

- Usage source.rs Provider and resolve_config_directory, server app/usage.rs server_sources and
  scan, core env.rs EnvVar and resolve, server claude.rs directory and integration command.rs
  own variants of the same lookup. Agent metadata in agent lib.rs also names the overrides. The
  raw pane scan refuses empty CLAUDE_CONFIG_DIR, treats empty CODEX_HOME as unset, accepts
  absolute non-UTF-8 paths and rejects relative paths. The server registry treats both empty
  values as unset, rejects non-UTF-8 and padded text, and accepts relative override text as
  Path. Discovery then silently drops the relative candidate and always includes the default.
  The Claude launcher accepts that relative path and can read relative to the pane cwd. The
  meter compares it to absolute discovered paths and can skip the active token or helper. Hook
  shell expansion defaults both empty overrides and expands tilde. Those are real differences
  even without knowing which external CLI convention is correct. Keep inventory of defaults
  separate from selection of the active login. Pass one resolved selection to launch and meter,
  use registered names for proc reads, and test missing, empty, relative, tilde, padded and
  raw-byte paths across all adapters. A shell snippet needs its own spelling, so check it
  against the same fixtures.
- scan reads only HOME and the directory override. SystemIo::read invokes claude::meter using
  the server's environment for a matching directory, regardless of pane origin. A shell-only
  token or key cannot be distinguished from a saved login in the same directory. This is
  evidence about directories, not proof of the login a particular pane or future launch uses.
  Preserve the narrow proc allowlist. Describe this distinction in the display and Master
  warning, and test two panes sharing a directory with different login modes using synthetic
  evidence.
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
- Usage reader.rs read_source requires a regular file owned by the effective uid even when
  another owner has made it readable. agy.rs read uses a similar cap and regular-file check
  without the owner check. A centrally provisioned readable file can therefore give Unreadable
  for one provider and work for another. ReadFailure::NotAcceptable merges file type and
  ownership. Make the policy explicit in one bounded reader with separate refusal reasons. Test
  metadata using a fake owner and a nonregular scratch object.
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
- In server app/usage.rs start_usage_tracking a malformed or refused SHEPR_DEV_USAGE_PORT
  returns early without a log, disabling all meters. WORKER_FAILED advises checking the log. A
  well-formed fixture port affects both HTTP paths but leaves agy and the login helper live.
  transport::fetch refuses a non-fixture bearer locally as InvalidHeaderValue, which
  worker::fetch_done records as denied like a remote 403. The window harness separately isolates
  HOME and PATH in scripts/window/mocks.py. Represent fixture mode explicitly, reject bad
  initialization with a sanitized cause and distinguish local refusal from provider denial. Test
  the entire dev adapter with fake IO. Keep the release branch that ignores the override.
- server app/usage.rs PaneDiscovery::uncertain increments before retry_delay shifts. The
  documented first five seconds in server limits.rs is ten, then twenty, forty and sixty. Usage
  schedule.rs Gate::failed starts at step zero. Both invent exponent caps (8 and 16). Use one
  saturating delay calculation indexed by prior failures and table-test the first step and cap.
  A failed rescan leaves pane.found intact, even for an unresolvable override, so an old
  directory still looks actively discovered. Separate last-known from currently confirmed
  evidence and test a changed environment under the same shell.
- Discovery admission is capped, but start_scans reads ProcessInstance::current on the event
  loop and continues on failure without spending a slot. A pass can synchronously sample every
  due failing shell. service_usage also builds all hints before checking for a worker and
  rebuilds and sorts sources even when detached. The module's assignment of blocking work to
  capped threads does not bound these proc reads. Give discovery an explicit per-pass admission
  budget including failures, schedule it on changes or deadlines, and use a fake failing sampler
  to check event-loop work. A permanently blocked scan keeps one of two slots forever. Log the
  transition to exhausted capacity with pane and duration, and test that a late result releases
  only its own slot.

## Worker lifetime, scheduling and persistence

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
- worker.rs read_done starts failing_since only on an on-time ReadResult::Failed. A first read
  that hangs, repeated late completions, exhausted slots or reader spawn failures need never set
  it. availability reports Stalled or ReadersExhausted with persistent false, source_health
  converts that to Pending and expire_failed_reads never releases an existing binding. The test
  the_failed_read_grace_ends_even_while_the_next_read_hangs starts with a failure already
  recorded. Start the active-time grace on each transition to loss of evidence, separately from
  retaining the live reader slot. Test a hang directly after success, all four readers occupied,
  spawn failure, pause and eventual recovery. Align the >= deadline in stalled with the >
  rejection in read_done.
- The same predicates are split among credential_for_generation, availability, read_done,
  expire_failed_reads and build_snapshot. An old activation epoch blocks requests while
  availability can still say Usable. server service_usage sets active asynchronously and
  immediately samples the previous snapshot, so a fast reattach can briefly show the old login
  as current until a later projection. Publish a reconciled activation number and derive
  availability and request eligibility together. Test reattach after a login switch with the
  reader blocked.
- A successful Claude identity lookup sets its generation gate an hour ahead in succeeded. If
  the last holder disappears, collect_garbage can drop GenerationState while keeping the gate.
  Returning the identical token creates Pending with no identity, and candidate_jobs waits for
  that old success deadline. Similarly a failed gate can survive without its health and show
  only checking. Preserve identity evidence for the lifetime of a successful gate or make the
  success delay conditional on having evidence. Keep refusal and retry bounds. Test remove and
  re-add before profile refresh, including a prior 429.
- Gate::throttled and failed increment independent streaks and reset neither until success. A
  network failure, 429 and network failure count as two network failures despite the consecutive
  wording in limits.rs. next_job gives all due identities priority over usage and all usage
  priority over maintenance. Enough changing logins or slow jobs can starve lower classes.
  Specify mixed streaks and fairness, then test alternating failures and a sustained backlog
  with a fake clock. schedule::jitter uses only the account key and DefaultHasher, so concurrent
  hosts with the same account get the same offset on a common build. It spreads different
  accounts locally, with no fleet staggering guarantee. If fleet spreading matters include an
  injected host salt and test it.
- Usage limits.rs, schedule.rs Timing, server limits.rs and client limits.rs form only a partial
  inventory. USAGE_STALE_MINUTES is independently 12 for "two missed polling cycles" against
  five minutes plus up to 20 percent jitter, excluding transfer time. Worker::run handles first
  plus take(MAX_EVENTS_PER_PASS), up to 65 for a stated maximum of 64. Timing omits the minimum
  sleep, HTTP, agy and reset budgets. Worker::run, next_wake, reader::active_login, transport,
  agy and master/process.rs sample clocks separately. Worker tests use sleeps and real deadlines
  even with FakeIo. Put timing relationships in a tested policy, inject clock samples into state
  transitions and keep real waits in adapters. Add a brokkr clock rule for usage like the client
  rule. Test the exact batch bound, expiry, grace and jitter without sleeping.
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
- RegistryWriter serializes writes inside one worker only. Drop sets closed and wakes the
  detached thread, which takes newest before checking closed. UsageWorker::drop also only sends
  Shutdown. Neither ties the last publish to server data lease release. Exit can lose a pending
  save, and an old writer that survives lease release could replace a newer registry. This is a
  lifecycle risk, not an observed race. Keep the file at shepr-paths' usage_sources_path in
  server-owned data. Tie commit permission to lease lifetime or explicitly discard pending work
  at shutdown. Test two writer lifetimes with a blocked publication and no unbounded shutdown
  wait.

## agy and the host

- Usage agy.rs Probe::login assumes HOME/.gemini/antigravity-cli, three exact filenames and
  existence of a marker. server start_usage_tracking interprets missing, empty, 1, true and on
  as unified and any typo as false. The file child gets a normalized AGY_UNIFIED_LOGIN, the
  desktop child gets none after env_clear (also asserted by
  desktop_uses_real_home_and_fresh_log_only). A selected missing file falls through to desktop
  even if another file exists. The hook override in integration env.rs is expressly for a
  different directory. Centralize selection, validate the flag and document the CLI version
  assumptions. Test both files, marker changes, missing selected file and both child
  environments against sanitized CLI fixtures.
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
- Probe::run only prechecks agy on the desktop path, accepts any absolute executable candidate
  but launches by bare name using PATH from the server and a different cwd. File mode skips the
  precheck. Missing PATH becomes empty. env_clear also removes proxy, custom trust and locale
  settings. Hosts requiring those may fail with generic ProbeFailed. Select an absolute
  executable once per invocation for each helper, preserve the intentionally narrow environment
  and document prerequisites. Test relative-only PATH, absent helpers and launch failure. Keep
  host utility plumbing in platform.
- AGY_PROBE_TIMEOUT is described as the entire query. login happens before the deadline, proxy
  readiness takes its own full AGY_BUS_TIMEOUT, raw spawn and Proxy::drop kill/wait are
  synchronous, and log reads, rechecks and remove_dir_all can block outside the supervised
  deadline. One stuck operation can stop all future agy updates. Pass remaining time through
  setup, supervise proxy cleanup and surface a stalled probe without admitting unlimited
  replacements. Use fake blocked setup, child and cleanup tests. ChildBudget and stdout/stderr
  caps (1, 262144, 16384, bus 32) are inline despite the limits convention. Name them, and
  separate the log read bound from the HTTP body bound.
- agy.rs Home uses pid and wall-clock nanoseconds for a directory under the server runtime. A
  collision fails the probe. The CLI writes usage.log containing at least an email in the
  expected format, plus possible files in the private home. read caps later ingestion only. Drop
  removes the tree on normal paths, but abrupt exit or failed cleanup can leave credentials and
  personal logs with no recovery path here. Use a shepr-owned private runtime subtree with
  unique reservations, bounded log capture and stale cleanup under ownership of the runtime.
  Test interrupted cleanup, collision and oversized log. I found no direct shepr write back to
  the selected source file, foreign build output or another tool's cache. I did not inspect
  external CLI side effects.
- identity parses an English Go source filename, line number and exact log punctuation. A log
  change, excess length, conflicting emails or read error silently prevents merging. decode
  relies on English group descriptions and names, falling back to id prefixes only for an empty
  name. Nonzero exit classification searches English stderr fragments and protocol
  Health::UpdateAgy prescribes 1.5.22+ without version evidence in the probe. Separate
  unsupported output, missing identity and command failures, test renamed and localized
  fixtures, and keep raw logs and emails out of diagnostics. Verify supported versions with
  captured fixtures. No local test can guarantee a future CLI contract.
- Probe::poll uses a one-slot wake and queued results. Worker::tick returns the last result
  before the requested login check completes, including on reattach. A transient login IO error
  publishes Failed without changing cache.due. When the same file becomes readable, poll can
  return None until the old cadence expires, leaving Failed displayed. A queued wake can also
  run after detach. Separate validation of a cached sample from query cadence and pass an
  activation generation. Test a switch while detached, a transient read error and a pending wake
  at detach. The unsized result channel alone is not evidence of unbounded growth here, since
  each tick consumes before offering one wake.

## HTTP, public resets and interpreting upstream data

- Server start_usage_tracking formats shepr/<version> from the server package. Usage
  codex_resets::fetch builds it independently from the usage package. Both Cargo.toml versions
  are currently 0.1.0. transport::fetch and codex_resets::fetch independently construct loopback
  URLs with a full URL as path, scheme policy and identity encoding. Only the provider path
  explicitly refuses non-identity response encodings. Centralize target selection, version and
  transfer policy with separate anonymous and authenticated request constructors. Keep the
  fixture bearer guard and extend the existing anonymous loopback test to compare versions,
  encoding handling and fixture routing. The two auth surfaces should remain distinct by type.
- codex_resets.rs STATUS, client usage.rs CODEX_RESETS_URL, TUI shell/sidebar/usage.rs SOURCE,
  GUI usage.rs reset_banner, web assets/index.html, docs/layout.md and docs/web.md independently
  name codex-resets.com. scripts/window/mocks.py and the Rust loopback test also pin the API
  path, scripts/web/test.py pins link text. The test fixtures should stay independent checks.
  Export one public origin and derive the display host and API URL, or check the static HTML and
  docs against the runtime constant at build time. Provider URLs, beta version, request headers
  and response keys are external contracts. I found no evidence justifying removal of Claude's
  legacy response forms. Check them against sanitized multi-version fixtures.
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
- Usage time.rs says parsing is strict. parse_http_date accepts any weekday text before
  comma-space, digits allows variable widths in both parsers, and civil_to_epoch maps second 60
  to 59 on any date. A negative epoch is unknown, including a negative Codex exp, so an already
  expired claim can become no known expiry. transport::retry_after discards numeric overflow
  while clamping representable large values. Define and test the accepted grammar and separate
  invalid or elapsed expiry from missing. Tests should cover bogus weekdays, field widths, leap
  seconds, pre-epoch expiry and decimal overflow.
- claude_api::percent and codex_api::window accept any finite percentage and server
  readings::remaining rejects out-of-range values. ReplyLimits::record refuses fractions outside
  0..1, while agy::decode clamps them into plausible full or empty readings, drops buckets with
  no fraction, then server readings::agy converts left to used and back. The agy test includes
  1.2. Choose explicit per-provider exception rules and convert once to a checked remaining
  percentage. Test negative, over-full, missing, rounding at the low threshold and a bucket with
  only reset data. An unsupported Claude limits array full of malformed entries currently counts
  as a successful empty withdrawal, while a bad Codex group list without plan fails and a plan
  alone succeeds. Distinguish explicit withdrawal from schema failure with fixtures for each.
- The window vocabulary is repeated in claude_api.rs (session, weekly_all, weekly_scoped, legacy
  keys and durations), agy::decode (5h and weekly), server readings::windows and
  ReplyLimits::record (kind strings and 18000/604800), client usage/summary.rs (604_800) and the
  window mock program. ClaudeLimit carries raw kind into the server for another classification.
  A modern weekly model is deduplicated against legacy Opus or Sonnet only by exact
  case-insensitive name, so a versioned display name can become Other alongside a legacy model.
  Convert each external dialect to a typed period and safe scope once. Test modern plus legacy,
  model aliases, scoped surfaces and unknown kinds through to display. Keep copied wire
  spellings in independent external fixtures with a parity check.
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

## Projection, time and account identity

- server app/usage/readings.rs account and agy independently calculate stale age and compare
  reset seconds to minute * 60. protocol usage.rs missing_percent_reason and client usage.rs
  remaining_minutes repeat the rule by rounding reset up and flooring now. At 12:00:50 a window
  reset at 12:00:10 can still show the old percentage and 1m left. Sampling can add up to
  another snapshot interval. The public notice instead rounds the actual difference and
  schedules its next boundary. ReplyLimits uses exact seconds. Compute elapsed status and
  remaining duration once at the origin, schedule the earliest visible change and pass typed
  values through. Test sub-minute resets, equality, stale boundaries and wall-clock jumps for
  every source. The same flooring can age a sample almost a minute early.
- ReplyLimits::record and windows lock the vector separately for each period and each read. A
  projection between inserts can see one new and one old window from the same unified event. The
  per-window updates are intentional for partial replies. Apply each event atomically under one
  short lock and test a two-window update with a concurrent reader. Poison recovery currently
  accepts partial state. The capacity uses server limits.rs MASTER_ACTIVE * 2, the only
  production use of MASTER_ACTIVE. It limits entries, not complete generations, so partial
  updates can evict one window of another token. Name the actual budget and test eviction. The
  cloned cache is supplied by master/mod.rs master_request, which silently creates an unobserved
  default cache if usage is absent. Make a disabled sink explicit.
- server readings::account chooses one health, taking the first non-Pending source problem only
  when no credential is usable. A working default can hide a rejected override for the same
  identity on one machine. project then skips every source already tied to an account. client
  merge can preserve only problems that reached the wire. Preserve a separate deduplicated host
  problem set alongside the winning sample, without exporting paths. Test one good and one
  refused source on the same host in both orders and compare with the two-host case.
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

## Operator channels and client agreement

- The low rule has four owners. client limits.rs USAGE_LOW_PERCENT is used by Figure::low, GUI
  usage.rs details tests <= 10 directly, web assets/app.js showUsage tests <= 10, and server
  app/master/readings.rs warning tests <= 10. docs/web.md and docs/drive.md also specify ten.
  They agree today. Put the inclusive predicate on a checked percentage below the server and
  clients, send a low flag to JS and check 9, 10, 11 and unknown in every adapter and the docs.
  The current GUI detail uses the idle color for unknown while summary and TUI mute it and the
  phone omits the bar.
- protocol Health::message owns English UI text, client usage/summary.rs adds login_problem and
  standing, GUI usage.rs adds urgent, notice and explanation, and web account sends the protocol
  message directly. ClaudeHelperFailed becomes "sign in" in the TUI versus checking the hrafnar
  command in GUI details. GUI summary ignores Standing::Reason text and can reduce a network
  failure to "No limits". A verified account with failed refresh can have a reason in TUI but
  only a generic badge in GUI. Some divergence is intentional for space and docs/layout.md
  explicitly hides empty rows. Put severity, remedy, compact and detailed labels in one client
  table, exhaustively match Health and test all views, including failures without verified
  identity and a healthy peer. Leave the wire carrying facts.
- client usage/master.rs limit returns a formatted reset string used as a control protocol by
  web assets/app.js ("?" and "due"). usage/summary.rs redoes countdown, duration and scope
  formatting. A 90-minute period becomes 1h in the summary and 90m in details. Sub-hour periods
  lose the compact period, so multiple main windows can be indistinguishable. Multiple
  additional Codex groups all become Other, as do unmatched agy groups, and equal durations can
  yield identical labels in Master warnings. Share typed reset states and exact period
  conversion with explicit compact/full formatting. Give repeated safe scopes a non-identifying
  ordinal where needed. Test equal durations, sub-hour and fractional-hour periods and a changed
  reset label without JS logic changes.
- client usage.rs reset_notice and TUI reset_label independently distinguish untimed, elapsed
  and future announcements. TUI collapses "Still pending" to "pending" and sometimes drops
  "reset" for banked notices. docs/layout.md names the longer strings. GUI and web share the
  full formatter. Keep width as an input to a shared formatter and snapshot all states in both
  widths. TUI warnings deduplicate already formatted provider/host/remedy strings, then say "fix
  N logins". Two failed logins with one remedy can count as one. Count distinct problems before
  formatting or call them host warnings. Test duplicate logins and a one-row budget.
- Master app/master/readings.rs elapsed compares only the displayed account fields. New login
  with the same label, host, health and figures is indistinguishable. attach also skips
  recomputing unknown_machines on the shortcut because delivered stores only accounts, though
  app/master/mod.rs obtains routes.labels afresh and separately sends machines. A changed
  configured list can leave the prior unknown list obsolete. The comment promising detection of
  every new sample or membership change is stronger than the data permits. Compare a complete
  redacted snapshot including unknown membership, or send it each time. Test equal-looking
  replacements and changed routes. Keep the existing relative-to-last-full semantics in
  master/process.rs.
- Master readings.current is set by Say and Session. warning later prints "seen N min ago" from
  that frozen payload when an Approval or Running event is recorded. A long model turn or
  earlier steps can pass a reset or stale boundary without advancing age. docs/drive.md
  describes an order snapshot, which is appropriate, but the advisory reads as live. Record
  receipt time and advance or qualify the warning as of submission. Test a delayed batch and
  expired window without extra provider calls. The API schema accepts raw names, u8 percentages
  and host health combinations. A trusted caller can still send 101, contradictory fields or
  huge names. Validate the semantic shape once at ingress and bound advisory output. Do not
  derive authority from any of these figures.
- web fleet.rs run updates the accounts watch before sending the browser snapshot. web main.rs
  connection samples it when the queued Say or Session is consumed, and GUI master/mod.rs fills
  the accounts when processing the command. Thus model readings are current to the submitting
  client process, not guaranteed identical to the last painted frame. The web
  has_changed().is_ok() tests whether the sender is alive, not whether a change occurred. Reuse
  of unchanged readings is correct here. Name this as a live-snapshot operation and test queued
  orders and disconnect. I found no browser-supplied identity or arbitrary readings flowing
  through web master.rs, and app.js clears old accounts and the announcement on socket close.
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
- server_sources logs %error from core env.rs EnvError, whose whitespace and not-absolute
  variants include the raw value. RegistryWriter logs the full registry path. These can disclose
  home names, account paths or arbitrary malformed environment text. Usage secret.rs masks
  Secret Debug, but Generation, Routing, AccountKey, credentials' identity hints, UsageSnapshot
  and transport Outcome derive Debug over digests, raw identifiers or provider JSON. I saw no
  current production dump of those values or bearer tokens. Remove broad Debug on private
  payloads or redact it, log the variable name and refusal kind, and test sentinel paths,
  identifiers and tokens never appear. Secret and SecretBuffer also duplicate the volatile wipe
  loop. Share a private byte owner and keep its guarantee limited to its own allocation.

## Boundaries checked without an additional finding

The production projection uses allowlisted scopes, health and numeric fields.
AccountKey::fingerprint withholds unresolved credentials, client merge does not join missing
identities, and web JSON and Master accounts omit the merge digest. The private Master pipe
reports the actual launch generation and only rate_limit_event data feeds ReplyLimits. I found
no measurement-only Claude prompt, direct Google request, direct CLI print on this path, or lock
held across network IO or async suspension in the inspected usage code. The registry writer
releases its pending lock before publishing. The TUI account-name expect follows construction
with one reporting host and no intervening host removal. I found no reachable empty-host abort
there. These observations are limited to this static review.
