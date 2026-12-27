# Names handoff

## Window

Use `shepr_protocol::names` and the existing `WindowSession`. Pick the live
`EndpointView.target` for the intended machine, including a background SSH
connection. Call `session.names(&target, Query { id, context, operation })`.
False means it did not dispatch. Read `WindowUpdate.names` even without a
redraw. Use a new id per call, keep the target, editor revision and dictation
generation with it and discard late answers after a change or cancellation.
Timeout locally. A disconnect or a full queue can lose the answer. Keep
the original text on failure. No connection, pane or agent is started.

* `Context::Pane(public_id)` uses the deepest catalog path containing its
  reported working directory. Use the pinned pane for pane dictation.
* Use `Context::Host` for Master. Match only machines, projects, programs
  and host profiles. Leave paths to Master and the agent. No project
  selection or pane fallback is needed. Master checks project additions
  against the target listing at start time.
* `Operation::Index { offset: 0, vocabulary_bytes }` gives a page (256
  entries), next offset and a comma-separated prompt fragment capped at
  the smaller of the byte budget and 4096. Ask before capture. Priorities
  are current project, machines, then distinctive profiles, programs and
  projects. Pass the fragment to roest once. Pages can change on refresh.
* `Operation::Match { text, triggers: names::triggers() }` gives original,
  text and spans. Spans use half-open UTF-8 byte offsets in original,
  including the trigger. Undo by restoring original while the editor is
  still at that revision. No separate release mode. Never log a query,
  answer, transcript, prompt fragment or config diagnostic.
* `Answer.host` identifies the reporting server. `unknown` names unavailable
  sources. `ResultData::Unavailable` covers overload and timeout. The
  server refreshes on demand after 15 seconds, with eight cached contexts,
  eight active keys and a three second answer deadline. Requests with
  the same key queue within that deadline. Index readers reuse the cache.
  Starts recheck their own profile after waiting. The index
  uses Git tracked and unignored untracked paths. Outside Git the walk
  stops at 50000 entries, omitting .git, target, node_modules and symlinks.
  An incomplete walk yields unknown. Changed means Git status, including
  untracked files. Git does not record opens.

Suggested settings under Voice, labelled "Names". Offer "Correct names",
"Include names in speech vocabulary", a prompt byte budget (try 160), and
editable trigger words per kind with "Restore defaults". No shell mode.
Default triggers are fil/file, mappe/folder, prosjekt/project, program,
maskin/machine, profil/profile. A trigger allows a looser match. Without
one, a file needs two clues or a distinctive spelling. A single plain
alphabetic stem or folder always needs a trigger or another clue. Distinctiveness is
based on the first 20000 FrequencyWords entries in each language plus
technical vocabulary. The prefix-coded data adds 113976 bytes before code
and alignment. See `NOTICE-frequency-words.txt` beside matching.rs. A common heard word
cannot be fuzzily corrected without a trigger. Numbers and ordinals
through twelve, single letters, joined names, ae/oe/aa, slash/skraastrek and dot/punktum are supported.

Show original, replacement and undo. An absent replacement means leave it
alone. Offer up to ten candidates with kind, full relative path or name,
project, host and reason. Show ties as choices even if sorted alphabetically.
Profile details include global or project scope, comment and harness settings.
Present each host separately. Compare the same profile across hosts before
claiming equivalence. A local name colliding with a global one invalidates
the project layer under hrafnar's add-only resolver.

## Drive

See docs/drive.md for `drive start --profile NAME` and catalog fields.
Master uses the canonical profile spelling in Start. The latest order
must uniquely identify it by normalized spelling or spoken equivalents
across all harnesses. Fuzzy similarity alone cannot authorize a launch.
Expected settings travel through the hidden --expected-profile option on
the existing private stdin channel. The project stays a plain name.

## Limits and verification

Only model, effort, sandbox and the profile comment cross the profile
boundary. Claude uses --model and --effort. Codex uses -m, reasoning
effort, sandbox (default read-only), workspace network setting,
detailed reasoning summary and never approval policy. The installed
interactive CLI rejects --ignore-user-config and --ignore-rules. Local
rules and configuration still apply. Read-only uses --sandbox read-only,
without the exec-only invocation's network-enabled permissions profile. Interactive
drive supplies its own session, hooks and notify. No hrafnar process,
exec-only output controls, broker, credentials, env, arbitrary config,
extra writable roots, TTL or nested session handling. Profiles relying on
those settings may behave differently. The projection is not a complete
hrafnar validator. It drops parse diagnostics.

The brokkr prediction handles explicit packages, common directory globs,
exclusions, disabled installs and the sole binary package fallback. Includes,
complex globs, feature-dependent binaries, custom install roots and effects
of arbitrary post-install commands need separate evidence. File matches
recheck existence on the worker. A refresh can still race edits. A stuck
filesystem worker retains a slot until the kernel returns. Catalog reads
shared by contexts can affect more than one lookup.

A one-time read-only host survey checked classification of real catalog
names and shepr file stems. The host inventory belongs in the private
report only. Tests use mechanical fixtures. Help-only CLI parsing checked
interactive flag support. The supplied order uses a typed stand-in proposal
at the Master model boundary and an isolated target with a stand-in Codex.
No live SSH, agent, voice, GPUI or installed profile validation. Real voice
quality is unproven. No new crate, dependency or layering change.

## Owner interrupts

* Master uses `shepr_api::schema::master::Command::Interrupt { id, revision }`
  with the displayed conversation id and revision. Expect MasterPage with
  an Answer recording the stop. Idle, held, approval and stale requests
  return InvalidRequest with a reason. Never retry against a newer revision.
* For the focused pane call
  `WindowSession::interrupt(&mut self, target: &WindowTarget, agent: &shepr_protocol::ClientShellAgent, id: u64) -> bool`.
  Pass the displayed snapshot's agent row for the focused pane and a fresh
  caller id. False means no dispatch. Read `WindowUpdate.interrupts` even
  without redraw. Each `shepr_protocol::command::InterruptReply` has
  `id: u64`, `sent: bool` and `reason: Option<String>`. Sent means queued
  once, without proof that the agent stopped. A missing reply is unknown.
  Never retry or fall back to another target.

Offer "Stop Master" and "Interrupt focused agent" as separate choices
for the stop phrase. Pin the displayed target and revision or agent row
at recognition. Consume the phrase once. On refusal show the reason.
Master keeps its session and records the stop. An unconfirmed action
remains unknown. A detached deploy continues independently.

Pane requests require an active surface, unchanged focus, the same
working state sequence, live foreground identification and a current
Escape interrupt hint. A redraw during validation, dialog, missing hint
or different binding can prevent the send. The owning server admits at
most one press per pane and working sequence across windows. Only
[Claude Code](https://code.claude.com/docs/en/interactive-mode) and
[Codex](https://github.com/openai/codex/blob/main/codex-rs/tui/src/keymap.rs)
are supported. See also the
[Codex interrupt handler](https://github.com/openai/codex/blob/main/codex-rs/tui/src/bottom_pane/mod.rs).
The key goes through the owner input queue. The agent can change after
admission. There is no delivery receipt. Tests use fixtures and simulated
screens only. Live agent, voice and remote behavior remain unverified.
