# Agents and host design hunt

I would start with process recognition, hook ordering and registration. They can change which agent appears to own a pane, which conversation survives a restart and whether a broken integration is silently skipped. The largest structural payoff is to keep evidence intact from the Linux probe through arbitration, and to let one description of an integration drive installation, inspection and reporting.

This is a static review. Paths below start at crates/ unless stated otherwise. High confidence means I could follow the relevant branches in the source. Medium means the consequence depends on timing, an external program or an unresolved policy choice. I did not build, run tests, inspect live processes or user files, consult upstream, or check the drive project resolver. I sampled tests, defaults, manifests and generated assets. I did not validate individual screen patterns against captures or audit every Linux syscall. Suggested tests are prospective.

## Process evidence

### 1. A zombie can win foreground selection. High confidence

In shepr-platform/src/process.rs, ProcState::is_finished includes Zombie and Dead. In proc_tree.rs, process_facts and is_background_of exclude these states. In the foreground paths, live_process_group_member and foreground_group_leader_job check group membership alone. The latter and foreground_job_from_members use allows_remote_memory_read to skip argv, then still emit the process with its comm and no state. In shepr-detect/src/lib.rs, process_identity accepts a recognized comm without argv. select_agent_process_in_job prefers the leader over every other member.

Consider an unreaped leader called codex with a surviving member in the foreground group. Both the fast probe and the full scan can select that leader. This can prolong presence or mask a replacement. In contrast, shepr-server/src/app/usage.rs scan will fail to confirm the same incarnation as live. I did not measure how long a real shell leaves that group in front.

Give platform one constructor for a live process observation from ProcStat. Use it for the leader, group members, background candidates and refresh by pid. Keep the tree walk able to visit a dead leader's descendants. Keep uninterruptible tasks as live with argv unavailable, and stopped tasks as live. Test a finished leader with a live sibling, a group containing only finished tasks and a sleeping task for which argv must be skipped.

### 2. The proc reader changes the meaning of argv. High confidence

shepr-platform/src/proc_tree.rs parse_process_argv drops every empty component. An empty argument occupies an argv slot. For example, the bytes for the words ["sh", "-c", "", "claude"] become ["sh", "-c", "claude"]. shepr-detect/src/lib.rs shell_agent_from_runtime_argv now reads the shell's positional name as its command. Likewise script_arg_index skips the wrong word after an option taking an empty value. This affects recognition even with a completely accurate proc read.

Remove only the record terminator, preserve internal and final empty arguments, and decide separately what an empty argv0 means. Keep Linux argument bytes as OsString until a consumer needs text. The current lossy conversion also lets distinct path bytes become the same path before canonicalization. Test the raw NUL-separated bytes through selection, including an empty final argument, a missing final terminator and the existing size bound.

### 3. One probe should choose the process and retain its identity. High confidence on the split, medium on races

Three sites know the leader wins. shepr-detect/src/lib.rs select_agent_process_in_job ranks a complete job. shepr-mux/src/pane/process_probe.rs probe_foreground_process_from_jobs and shepr-server/src/app/usage.rs scan independently decide that recognizing the leader alone suffices to skip a complete job. They agree today. Changing the ranking to prefer stronger evidence from a sibling would leave both fast paths behind. The usage reader's subsequent checks of the shell, provider, environment and fresh process facts are separate and worth keeping.

The platform already has ProcessInstance in proc_environ.rs. ForegroundProcess and ProcGroupMember in proc_tree.rs split it back into pid and start_ticks. Stat, cmdline and then relative path resolution can see different occupants of a pid. In particular shepr-detect/src/lib.rs resolved_agent_from_path_token interprets a bare Pid by building a Linux /proc path itself. The start time on the returned selection describes the initial stat only. A process can also exec without changing incarnation.

Move the leader shortcut and fallback behind a blocking shepr-detect probe with a lazy job supplier. Return the selected process facts and job context even when selection fails, so mux can still distinguish shell, other job and unavailable. Keep the held background lookup conditional. Move cwd-relative resolution into platform and pass ProcessInstance. Use a stable proc directory handle or check incarnation around reads where the evidence matters. Preserve usage's fresh recognition after the read. This also gives the process recognizer a natural module separate from screen detection and the crate root.

### 4. The same stat record has three parsers. High confidence

shepr-platform/src/process.rs ProcStat::read and parse bound the read, check the pid and decode comm lossily. ipc.rs process_comm and meters/mod.rs read and stat require the whole record to be UTF-8. All three locate the end of comm, and two count fields to starttime. They agree on ordinary input. A non-UTF-8 comm can erase a CPU sample even when every numeric field is present. The meter's process function compares only start ticks between samples. Server already holds a pid too. Two different servers started in one tick can be compared if the selected socket changes.

Share a bounded byte record reader with named field access. Let IPC select comm, observation select job fields, and metering select CPU and RSS without requiring unrelated fields. Key previous CPU counters by ProcessInstance. Keep the additional PID namespace proof in process_identity.rs for persistent runtime markers. That is a stronger question than sampling a process in the current view.

## Hook and screen ownership

### 5. A held relaunch uses arrival order where other reports use source order. High confidence on behavior, medium on desired precedence

In shepr-detect/src/ownership/hooks.rs admit_session_start clears replacement_start for the same source before transition_start checks even the presence of a session. In source/start.rs refuse_replaced_session_start compares a candidate to the accepted sequence, without recording that candidate as accepted. In source/detection.rs advance_replacement_start can subsequently admit whichever candidate survived. Compare source.rs park_report, which orders against the pending report too, using HookSequence::supersedes with clock evidence.

With a live Claude session and accepted seq 5, deliver conflicting startup B at 11, then delayed startup A at 10, without a clock step. Both clear the lower accepted floor. A replaces B and can be selected by exit then presence within the windows. Even a start below the accepted floor can erase B before being rejected. ownership/tests.rs a_later_start_from_the_source_supersedes_a_held_one covers 10 then 11. Reverse the order and add a rejected second start. The code explicitly treats later arrival as supersession. The risk is that a delayed older report can now select a different conversation. The assets cannot prove which process sent either start.

Give the held candidate an explicit supersession operation comparing source stamps, including the existing clock reversal rule. Keep admission and supersession distinct. When the evidence cannot order two candidates, choose explicitly whether to drop the hold. Do not advance accepted authority just to reserve a candidate. Carry a reporter sequence type from shepr-api/src/schema/panes.rs via shepr-server/src/app/events.rs to ownership and back to schema/detection.rs. It is an opaque per-source order, with different units across templates/seq_units.txt reporters. Bind it to a source and HookClockSample before comparing. Keep OpenCode's unsequenced selection distinct from a missing required sequence.

### 6. Use one pending selection for promotion and explanation. High confidence

In ownership/source.rs HookSourceState.pending_start_at is separate from HookGeneration's suppressed payload and its pending_start. The start's sequence comes from the source-wide sequence. park_start, process_exited, activate and observe_process must maintain these together. parked_awaiting reconstructs a live start by zipping the two options. It independently evaluates expiry, session mismatch and report survival alongside observe_process. The shared start_carries and parked_start_expired already remove some duplication. The two branches in park_start and park_report also independently backdate the initial detector floor by PARKED_START_LIFETIME.

In particular, with a pending start A and a pending report B for another session, parked_awaiting can say B awaits a start. An observation promoting A consumes B and filters it out. That is a conditional opportunity for B before promotion, and worth testing explicitly. I found no evidence that B gets applied to A.

Store a PendingStart with session, receive time and ordering evidence in the released generation. Let that generation compute one resolution for a given observation time, including what expires, what can be promoted and what still awaits a start. Diagnostics can inspect it and process observation can consume it. Give initial suppression one constructor. Keep the distinct relaunch waiting for exit then presence at pane level. Split source.rs by the data each transition owns, with source order and generation tests beside them and cross-source traces at the pane boundary. The present module mixes the source reducer, pane policy, test entry points and transition tests.

### 7. Detection already has the right type and loses it at arbitration. High confidence

shepr-detect/src/lib.rs distinguishes Skip from State(Detection), and only Idle and Blocked have visibility. shepr-server/src/app/state/actions/events.rs handle_state_event breaks a StateChanged verdict into state and visible_blocker. ownership/detection.rs, HookEvent::Detection in source.rs and source/detection.rs then take Option<Agent>, AgentState and two consecutive bools. transition_detection repairs the inconsistent blocker case by checking Blocked again. Swapping those flags would turn a blocker into release evidence. shepr-mux/src/terminal/state/resume.rs abandon_agent_resume sends the same positional arguments for clearing failed launch evidence.

Define detector events for presence, a screen update carrying Detection, a process exit with its subject and final evidence, and clearing detection. Preserve any genuinely unidentified observations. Keep Skip out of update calls. Store a dated fallback verdict instead of three independently writable fields, retaining the separate detector watermark because hooks can invalidate screens without invalidating exits. The visible idle hold in mux and a visible blocker overriding a partial hook answer different questions.

Keep ownership/lifecycle.rs effective_row as the owner of effective identity, state and reason. effective.rs caches state while identity and reason are derived. Prefer computing the row before and after each admitted transition and deriving the mutation once. source/start.rs, source/report.rs and source/detection.rs currently each capture old state and session, recompute and compare, including a second pass for a promoted relaunch. Preserve the case of a changed agent in the same state and a changed reason with no state change. I found no proven stale cache.

### 8. Share the winning rule, keep two evaluation costs. High confidence

shepr-detect/src/manifest.rs compile_manifest_with_catalog owns stable priority order. detect_with_manifest scans it until the first match. explain_loaded_manifest scans declaration order, stores booleans, then searches priority order for the first true bit. The same predicate and order make the answers agree today, covered by manifest/tests.rs priority_ordered_detection_agrees_with_full_explain. The remaining duplicated question is which matching rule supplies the verdict, including a skip. DetectionExplain also exposes independent optional fields for a match, skip and fallback.

Have a single priority walk return a winning rule index or typed fallback. With an evidence sink, continue to collect all matches into declaration-order slots. With no sink, return immediately and allocate no evidence. Derive explanation fields from the winner including the fallback reason. Keep the manifest compiler, region extraction and runtime evaluation as separate modules. Keep the bundled TOML as the rule vocabulary. There is no reason to introduce another manifest source.

## Integration and agent definitions

### 9. Status can accept a document the installer refuses. High confidence

shepr-integration/src/actions.rs install_if_present skips a Current installation. registry.rs read_json decodes into serde_json::Value. json_hook_commands_registered and the Antigravity arm of hook_registration_is_current inspect that value. Duplicate object keys have collapsed. targets.rs prepare_json and the Antigravity install branch instead go through json_edit.rs install_json or install_block, both calling parse_root and reject_duplicate_keys before even a no-op. A Claude settings file with two hooks keys, last one canonical, and current asset bytes can therefore pass silently until a later asset update causes an installation error.

Give user-owned JSON one strict document reader. Compute a registration plan with unchanged, edit and typed refusal outcomes. Use that plan for inspection and editing. Today registry.rs recursively counts installed commands and checks canonical entries, while json_edit.rs remove_managed_hook_commands decides what actually stays. Both share some predicates, but only an installation exercises the complete decision. Preserve the no-write current path, the locked reread and conflict checks, and the distinction between a repairable managed block and ambiguous user data. Grok's wholly owned file already shares a semantic predicate. Kimi can repair malformed content inside its own markers. Neither needs blanket rejection.

### 10. Agent directories are computed independently, including at hook execution. High confidence

shepr-agent/src/lib.rs AgentDescriptor selects config_dir_override. shepr-integration/src/registry.rs spec_for selects a directory function in env.rs. command.rs directory_setup spells the variables, defaults and suffixes again in shell, even for four targets with no registered command. The active ordinary defaults agree. Relative overrides are deliberately admitted by the shell and refused by installation. The unused OpenCode arm ignores the override honored by opencode_dir. Keep resolving commands on the executing host.

There is a concrete path error in env.rs omp_config_root. For PI_CONFIG_DIR set to "~//work", stripping exactly "~/" leaves "/work". Path::join discards home. shepr-core/src/pathutil.rs tilde_expansion already strips repeated separators. Use it for the tilde case, retaining OMP's special rule for other absolute-looking values. Test against an isolated home with a repeated slash.

The same directory question reaches shepr-server/src/claude.rs directory, meter and exec, shepr-server/src/app/usage.rs server_sources and scan, and shepr-usage/src/source.rs Provider and resolve_config_directory. For Claude, a literal "~/alt" is expanded by installation and the registered command, retained as relative by directory(), and unresolved by process usage discovery. An empty override is unset through core's read_path but explicitly unresolved for a live Claude process. A refused override in directory() becomes fallback to HOME through ok().flatten(). I did not establish how an external Claude version interprets these values.

Put the override key and default root recipe in one lower-level description. Let integration interpret it and render POSIX commands from it. Give server launch and usage explicit policies for admissible evidence. Keep raw process bytes, unavailable evidence and the intentional discovery of both server defaults and overrides. Do not turn a refused value into proof of the default. Keep usage independent of the installer.

### 11. One asset inventory should serve generation, installation and contract tests. High confidence

shepr-integration/src/bundle.rs SPECS maps target to source asset, decoder and kind. lib.rs includes asset literals. registry.rs spec_for pairs bytes with target, destination, executable flag and role. shepr-server/src/agent_integration_contract_tests.rs lists the paths and targets again and maps some paths to runner names. actions.rs guesses interpreter requirements by looking for the substring "command -v python3" in the bytes. A harmless shell rewrite can silence a warning. python3_available_on_path tests mode bits, while shepr-platform/src/executable.rs classify_executable checks actual execute access. These can disagree on noexec mounts. This check is advisory and the pane PATH may differ.

Use one literal asset declaration generating include_str! calls, target inventories and test metadata. Give shell assets a declared interpreter and reuse platform access classification with a regular-file requirement. Keep per-agent contract inputs and expected observations independent. Existing bundled_assets_are_current and coverage tests still have value for generated bytes and actual transport. Keep the JS plugin, extension and TUI retry policies separate.

The same pattern applies one layer lower. shepr-agent/src/lib.rs declares Agent, ordered AGENTS, IntegrationTarget, its inverse agent(), source() and exhaustive last-variant checks. The inverse is guarded at compile time and I found no disagreement. Generate the enum and inverse from descriptor rows, retaining explicit source strings such as shepr:agy. Keep exact source parsing separate from executable normalization and config aliases. Move installer-only event names, matchers and action rows into integration where registration and generation consume them, after checking other consumers. Keep authority, replacement and resume policy in agent.

### 12. Drive reporters bypass parts of the generated contract. High confidence on divergence, medium on impact

shepr-integration/src/templates/decoders/claude.gate.sh and claude.py decide whether a Claude session belongs to the pane. drive.py main independently excludes background kinds, job directories, subagents and Cursor. The session decoder rejects the presence of CURSOR_VERSION even if empty and rejects cursor_version in the payload. Stop uses a truthy environment value alone. A payload carrying only cursor_version can therefore pass one gate. I did not confirm Cursor emits that Stop shape. Keep event-specific evidence distinct and generate the shared exclusion predicate for both.

drive_common.py submission repeats the envelope, UUID spelling, byte cap and text restrictions of shepr-server/src/app/drive.rs Submission::new and uuid plus src/limits.rs DRIVE_PROMPT_BYTES. The 4096 limits agree today. drive.py and codex_notify.py hardcode sources and environment keys, and lib.rs claude_drive_hook takes a free string supplied by registration.rs as "release" and app/drive.rs as BuildProfile::Dev.marker(). Type that argument as BuildProfile. Generate shared literals and boundary cases from a lower-level submission contract, including multibyte limits and disallowed controls. Keep the server's exact receipt comparison and the hook's refusal to forward unrelated text. They are independent checks of the same submission.

## Configuration and core

### 13. Window bindings need typed actions and a single resolved value. High confidence

shepr-config/src/keybinding_table.rs keybinding_rows! already supplies the TUI vocabulary. keybinds/window.rs DEFAULTS independently lists shared and window-only names. validate_window_keys branches on strings and navigate_ prefixes, then indexes the window map by generated field names and clones bindings into Keybinds. A missing shared row can panic during validation. LiveKeybindConfig in keybinds.rs exposes both copies publicly. ValidatedClientConfig in validated.rs holds two instances of that same type. TUI and window values are interchangeable even though the window encodes no prefix and modifier-only speech with KeyCode::Null. modifier_speech returns an Option<bool> based on position in a string array.

Follow the consumers in shepr-client/src/client_loop/window.rs, shell/window.rs WindowCommand, shepr-gui/src/input.rs window_binding, input/commands.rs LOCAL and TRANSCRIPT, menus/mod.rs Command::list and voice/hold.rs. String names link validation, labels and dispatch. Prefix display substitution also lives in LiveKeybindConfig::window_label, indexed_labels and client shortcut. I found no wrong default binding. The comparison in shepr-config/src/lib.rs checks default-client.toml against the effective bindings, but omission of a documented window key can inherit the very default the test compares against.

Generate shared action identities and window defaults from the existing rows, plus a closed window-only action enum. Resolve once into separate TUI and window types, with an optional prefix, explicit speech gesture and destination, and typed indexed action. Generate command lookup and labels from those values. GUI availability and spoken permission stay in GUI. Check the set of documented keys independently of values. Preserve the user's two tables, user-first conflict handling and navigation context.

### 14. Serde alone validates Master overrides. High confidence

shepr-config/src/model.rs master_model and master_effort check the input but return String. A programmatic ServerConfig can supply an invalid string and ValidatedServerConfig::validate in validated.rs copies it through. ValidatedSessionConfig and shepr-server/src/app/master/mod.rs Location keep two swappable Option<String> fields until process.rs builds argv. The six effort names in default-server.toml agree with the parser. The TTL is minutes in a u32 renamed ttl, with zero interpreted in history.rs expired and multiplication into seconds there.

Use a checked model argument, an effort enum with one spelling table and a disabled or positive duration expiry setting. Convert at the config boundary. Keep actual model and effort observed in responses open-ended. They are observations, distinct from requested overrides. The ordinary TOML launch already checks these strings. This finding concerns what subsequent code can construct.

### 15. The environment registry can type its keys without multiplying tables. High confidence

shepr-core/src/env.rs env_vocabulary declares names and pane policy. EnvVar::kind classifies them separately. resolve_flag, resolve_present, resolve_text, resolve_path and resolve_os accept any EnvVar and assert the category at runtime. For example AgentDescriptor.config_dir_override accepts a presence key and integration/env.rs IntegrationEnvironment::capture will ask read_path about it. Absolute and selector paths also lose their proof through EnvValue::Text and PathBuf. No current wrong-kind call established.

Generate typed key constants and the erased iterable registry from the same declaration. Constrain config_dir_override to path keys. Return AbsolutePath for absolute inputs, keep the empty selector refusal and retain raw OsString for byte-preserving inputs. Keep one pure resolver for production and fixtures. Derive Hash on EnvRefusal and EnvError so shepr-git/src/lib.rs GitConfigEnvironmentError does not have to enumerate core's refusal variants and reproduce equality by hand.

### 16. The pane shell proof is supplied by the caller. High confidence

shepr-core/src/shell.rs ResolvedShell::validate enforces absolute spelling but delegates the entire remaining proof to an arbitrary callback. shepr-config/src/validated.rs resolve_recognized_shell performs access via shell.rs resolve_executable first and supplies the basename check separately. Test fixtures deliberately pass a permissive callback. Both shepr-pty and shepr-config already depend on platform in their Cargo.toml files.

Put the production shell constructor with platform/executable.rs, taking AbsolutePath and checking the admitted shell family and executable status. Leave PATH search, source-specific diagnostics and launch cwd in config. Retain a clearly named fixture seam for stand-ins. POSIX_SHELL_NAMES and SHELL_NAMES answer different questions, but the latter manually repeats every POSIX name and a test enforces inclusion. Define recognition as pane shells plus extra wrappers. Derive the diagnostic list in validated.rs from the same names. Keep access checks off the live pane launch loop.

## Git and Linux services

### 17. Project filenames need a common base and change evidence. High confidence on representation, medium on reachability

shepr-git/src/names.rs listing joins ls-files output to porcelain v1 status by literal string. runner.rs git_command uses -C with the supplied directory. From a checkout subdirectory, ls-files normally gives paths relative to that directory and porcelain v1 gives repository-relative paths even with the "." pathspec. A changed src/a.rs can therefore be looked up as a.rs. The existing names_git_and_walk test uses the checkout root. I did not verify whether every configured project is necessarily a checkout root.

Listing.paths is a BTreeMap<String, bool> with a trailing slash encoding directory and a parallel changes_unknown flag. Failed status gives every file false. walk emits explicit folders, Git emits entries whose kind is inferred from spelling. shepr-server/src/server/headless/names.rs reconstructs folders and forwards changed into Details::Path. names/matching.rs uses true to break ties. One non-UTF-8 path also discards the entire Git listing through String::from_utf8.

Choose one base using the checkout discovered by listing. Compare repo-relative bytes, then strip the selected prefix for display. Decode NUL-separated paths individually. Return typed file and folder entries with change evidence or a separate known set of changed paths. Preserve the global unknown diagnostic and positive-only ranking. Test a nested project, similarly named files at both levels, a failed status and one unrepresentable name beside a valid one.

### 18. The cache and the fresh computation both define a Git answer. High confidence

shepr-git/src/status.rs GitStatusCacheEntry::snapshot maps a miss to OutsideRepository or ReadFailed from repo_root and read_errors, and maps a hit to a branch and optional counts. git_status_snapshot constructs those same answers inline for failed discovery, failed fingerprint, reused hit and fresh hit. All paths I traced agree today. Each returns a snapshot plus an optional cache entry even though these branches all produce an entry. refresh.rs compute_refresh distributes the snapshot while separately committing the entry.

Make the result one entry and derive the snapshot once. Give misses an explicit cause and preserve identity.rs BranchName through GitBranch::Named rather than converting to unrestricted String. Distinguish the grouping key from the current repository verdict. git_status_discovery can assign Outside to an unreadable cwd, and refresh may reread a previously outside path after a repository appeared. Avoid treating the key as proof of absence. Keep periodic rediscovery and checkout grouping. The generic worker has a sensible boundary with the server.

Related diagnostic loss in runner.rs run_git_with_program_and_clock turns ChildEnd::Exhausted into Spawn(WouldBlock) and Overflowed into Process(InvalidData). GitIoError in lib.rs retains only kind and errno, so even the explanatory text can disappear on conversion. Keep capacity and output-limit variants through GitCommandError and GitReadError. Test distinct deduplication for a full budget, failed exec and oversized output. parse_git_ahead_behind_output also accepts stray trailing fields, a small mismatch with InvalidOutput.

### 19. Supervised output loses stream identity. High confidence

shepr-platform/src/supervised.rs SupervisedRun has extra_pipes and a Vec<StreamSpec> with Extra(usize). validate_streams proves the indexes, uniqueness and count dynamically. ChildReport returns an unlabelled vector. shepr-git/src/runner.rs consumes stdout then stderr by position, shepr-server/src/claude.rs helper takes first(), and shepr-usage/src/agy.rs and agy/desktop.rs index reports. Reordering a valid request can silently swap data and diagnostics. No current swap found.

Use named optional stdout and stderr specs and an ordered collection of extra specs whose length defines the pipes. Return the same named shape including partial reports on deadline. Encapsulate complete capture versus usable prefix in StreamReport methods. Keep the deadline, child budget, process-group teardown and reaper here. Consumers still decide which partial evidence is useful.

### 20. Publication can report failure with a visible target. High confidence on the error path

shepr-platform/src/publish_file.rs PublishOptions permits ReplaceExisting with DirectoryOrWithdraw, rejected at prepare_at. prepare_private already knows which durability belongs to each publication mode. More importantly commit_with_directory_sync calls cleanup(target) after a failed directory sync for an exclusive create. cleanup only logs an unlink error. The caller gets the same original Err whether withdrawal succeeded or the newly linked target remains visible. Published::NotDurable already represents a kept replacement. Staging cleanup from Drop and deliberate withdrawal have different information requirements.

Encode valid combinations as replace or exclusive create with their allowed sync policies. Separate best-effort staging cleanup from withdrawal. Return a typed possibly published result with both errors if withdrawal fails. Test with injected sync and unlink failures. Keep shepr-integration/src/atomic_replace.rs on its file-only policy with separate metadata handling. I did not reproduce filesystem failure or determine which operators have encountered it.

## Boundaries worth keeping

The highest-value existing types are AgentSource and ReportOrigin for exact bundled identity, PersistedAgentSession for pairing an accepted reference with its owner, ReportedSessionStart for separating unknown from omitted, and HookOutcome for separating admission from visible change. Keep the success reply for fire-and-forget hooks distinct from the diagnostic admission result. A second wire validation at the reducer boundary is legitimate.

In core, SplitRatio, SplitPath, BoundedGridSize, ScrollbackBudget and HistoryLines already put geometry and budget policy behind operations. I found no competing allocator or split extent policy. Sidebar rule conversion in shepr-config/src/sidebar/rules.rs is a useful model for turning loose input into one Condition. Fleet filtering belongs in validate_client before connectors are built. In platform, preserve the distinction between unreachable and stale in ipc.rs, the owned socket identity and the stronger namespace evidence for runtime cleanup. These boundaries do more to constrain callers than a blanket split by file size would.
