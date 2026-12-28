# Findings: agent detection, hooks, config, Git and Linux plumbing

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

## AGT-001 - An older startup can replace the relaunch waiting for evidence

**Defect hunt, agents-host.**

*An older startup can replace the relaunch waiting for process evidence*

High confidence. This can save the wrong conversation for Resume.

The Claude policy in shepr-agent/lib.rs says a nested startup cannot replace the live session, and that an early relaunch startup survives until the detector confirms exit and presence. In shepr-detect/ownership/hooks.rs, admit_session_start drops replacement_start for the same source before transition_start even validates the incoming report. In ownership/source/start.rs, refuse_replaced_session_start checks the last committed source sequence. Parking the relaunch never advances that sequence.

Take a live Claude A with sequence 5. A nested startup B gets sequence 10 and is delayed. The real relaunch C with sequence 11 arrives first, while the detector still sees A. It is parked. Now deliver B before the process probe. This erases C, and 10 still passes against 5. The timely exit and presence in ownership/source/detection.rs now promote B. Even a report too old to pass against 5 can erase C before being rejected. No backwards clock step is involved.

Reverse delivery in a_later_start_from_the_source_supersedes_a_held_one in ownership/tests.rs while keeping receipt times increasing. Also try a rejected older start between parking and exit. Keep pending ordering evidence with the source and validate supersession before mutating it. Binding starts to a process incarnation would also resolve the separate ambiguity when unrelated startups occur within the same window.

**Hygiene hunt, agents-host.**

- **Two readings of effective state.** detect/ownership/effective.rs state returns a stored copy updated by recompute_effective_state while state_owner and lifecycle.rs effective_agent derive live from effective_row. Correctness relies on every mutating transition recomputing. hooks.rs admit_session_start also clears a held replacement from that source before transition_start checks the incoming start, regardless of its sequence. A stale duplicate can therefore remove the hold even if rejected. This order is explicit, but arrival need not mean newer evidence. Derive the state live, snapshot the old row only for change events, and test every transition against the row. Add a held replacement followed by a lower-sequence rejected start then exit and presence. Confirm intended cancellation semantics before changing them.

**Design hunt, agents-host.**

*A held relaunch uses arrival order where other reports use source order. High confidence on behavior, medium on desired precedence*

In shepr-detect/src/ownership/hooks.rs admit_session_start clears replacement_start for the same source before transition_start checks even the presence of a session. In source/start.rs refuse_replaced_session_start compares a candidate to the accepted sequence, without recording that candidate as accepted. In source/detection.rs advance_replacement_start can subsequently admit whichever candidate survived. Compare source.rs park_report, which orders against the pending report too, using HookSequence::supersedes with clock evidence.

With a live Claude session and accepted seq 5, deliver conflicting startup B at 11, then delayed startup A at 10, without a clock step. Both clear the lower accepted floor. A replaces B and can be selected by exit then presence within the windows. Even a start below the accepted floor can erase B before being rejected. ownership/tests.rs a_later_start_from_the_source_supersedes_a_held_one covers 10 then 11. Reverse the order and add a rejected second start. The code explicitly treats later arrival as supersession. The risk is that a delayed older report can now select a different conversation. The assets cannot prove which process sent either start.

Give the held candidate an explicit supersession operation comparing source stamps, including the existing clock reversal rule. Keep admission and supersession distinct. When the evidence cannot order two candidates, choose explicitly whether to drop the hold. Do not advance accepted authority just to reserve a candidate. Carry a reporter sequence type from shepr-api/src/schema/panes.rs via shepr-server/src/app/events.rs to ownership and back to schema/detection.rs. It is an opaque per-source order, with different units across templates/seq_units.txt reporters. Bind it to a source and HookClockSample before comparing. Keep OpenCode's unsequenced selection distinct from a missing required sequence.

## AGT-002 - An exited process still counts as the foreground agent

**Defect hunt, agents-host.**

*An exited process still qualifies as the foreground agent*

High confidence in the classification, conditional downstream impact.

shepr-platform/process.rs defines zombies and dead processes as finished. proc_tree.rs checks this in process_facts and is_background_of. Both foreground_group_leader_job and live_process_group_member instead accept a matching process group and only suppress the argv read. The result still has the old comm. shepr-detect/lib.rs process_identity recognizes a comm such as codex by itself. shepr-mux/pane/process_probe.rs takes a recognized leader without consulting the other members.

An unreaped group leader can remain visible while another pipeline member runs in the foreground group. The dead leader can keep winning identification. This also reaches shepr-server/server/pane_input.rs foreground_agent, which supplies the live check for interrupt and dictation. With a surviving prompt or interrupt hint, the server can authorize a key when the identified agent has already exited. The final revision check in shepr-mux/pane/runtime/input.rs only proves the screen did not change. I did not measure how long shells leave this window open.

Exclude finished processes from both foreground paths before building a ForegroundProcess. Test a finished recognized leader with a live unrelated member and a finished recognized nonleader.

**Design hunt, agents-host.**

*A zombie can win foreground selection. High confidence*

In shepr-platform/src/process.rs, ProcState::is_finished includes Zombie and Dead. In proc_tree.rs, process_facts and is_background_of exclude these states. In the foreground paths, live_process_group_member and foreground_group_leader_job check group membership alone. The latter and foreground_job_from_members use allows_remote_memory_read to skip argv, then still emit the process with its comm and no state. In shepr-detect/src/lib.rs, process_identity accepts a recognized comm without argv. select_agent_process_in_job prefers the leader over every other member.

Consider an unreaped leader called codex with a surviving member in the foreground group. Both the fast probe and the full scan can select that leader. This can prolong presence or mask a replacement. In contrast, shepr-server/src/app/usage.rs scan will fail to confirm the same incarnation as live. I did not measure how long a real shell leaves that group in front.

Give platform one constructor for a live process observation from ProcStat. Use it for the leader, group members, background candidates and refresh by pid. Keep the tree walk able to visit a dead leader's descendants. Keep uninterruptible tasks as live with argv unavailable, and stopped tasks as live. Test a finished leader with a live sibling, a group containing only finished tasks and a sleeping task for which argv must be skipped.

## AGT-003 - A shell wrapper can keep an agent's identity after it exits

**Defect hunt, agents-host.**

*A shell wrapper can retain agent identity after the agent exits*

High confidence. This needs no zombie or PID reuse.

In shepr-detect/lib.rs shell_command_agent takes the first whitespace-delimited word of a shell command. For a foreground shell running `sh -c 'codex --version && sleep 60'`, the word is codex for the entire minute. The shell must stay to evaluate the conditional. Its argv does not change when the version command exits. The same applies to an interactive agent followed by another command. The leader shortcut in shepr-mux/pane/process_probe.rs then never inspects the live child. A second, different agent can run under the first one's identity.

The claim at issue is recognizing the agent currently running in the foreground and releasing it on exit. The wrapper's command text is useful for discovery but does not establish current presence. Prefer the living agent child and use its incarnation for ownership. Keep shell command guesses out of the live input authorization path. I did not verify shell-specific process group behavior in a PTY.

**Hygiene hunt, agents-host.**

- **Packaging and shell grammar are part of recognition.** detect/lib.rs agent_from_known_package_path hardcodes npm suffixes, script_arg_index knows selected value flags and shell_command_agent splits whitespace even inside quotes. A quoted path with spaces can be missed, and a command beginning with codex followed by a separate command can keep an agent-looking shell leader ahead of a real child in select_agent_process_in_job. Keep direct recognition conservative, label inference in evidence and test captured argv fixtures for supported wrappers. Constructed path tests cannot detect an upstream move. No live packaging verified.

## AGT-004 - Empty arguments shift what the detector thinks was run

**Defect hunt, agents-host.**

*Empty argv fields change what the detector thinks was executed*

High confidence. shepr-platform/proc_tree.rs parse_process_argv filters out every empty slice of the NUL-delimited command line. Empty arguments occupy positions. For example, an ordinary process with empty argv[0] and argv[1] equal to claude is presented with claude as its executable. A shell with arguments `sh -c '' codex` is presented as `sh -c codex`. The latter case is short lived, but demonstrates the same shift inside a wrapper. shepr-detect/lib.rs argv0_agent and shell_agent_from_runtime_argv both rely on these positions.

Remove only the terminal delimiter. The existing all-empty refusal can remain. Add cases with an empty first argument and an empty option value.

**Hygiene hunt, agents-host.**

- **Empty argv entries change classification.** platform/proc_tree.rs parse_process_argv filters every empty component. With argv `["sh", "-c", "", "codex"]`, detect/lib.rs shell_agent_from_runtime_argv now sees codex as the command instead of the shell's positional name. Preserve interior empties and remove only the record terminator. Test raw NUL-separated argv through selection, including empty interpreter option values. The 16 KiB PROCESS_CMDLINE_BYTE_LIMIT also discards the entire argv, so a long prompt can hide an otherwise recognizable wrapper. Expose truncation separately from unreadability in probe evidence.

**Design hunt, agents-host.**

*The proc reader changes the meaning of argv. High confidence*

shepr-platform/src/proc_tree.rs parse_process_argv drops every empty component. An empty argument occupies an argv slot. For example, the bytes for the words ["sh", "-c", "", "claude"] become ["sh", "-c", "claude"]. shepr-detect/src/lib.rs shell_agent_from_runtime_argv now reads the shell's positional name as its command. Likewise script_arg_index skips the wrong word after an option taking an empty value. This affects recognition even with a completely accurate proc read.

Remove only the record terminator, preserve internal and final empty arguments, and decide separately what an empty argv0 means. Keep Linux argument bytes as OsString until a consumer needs text. The current lossy conversion also lets distinct path bytes become the same path before canonicalization. Test the raw NUL-separated bytes through selection, including an empty final argument, a missing final terminator and the existing size bound.

## AGT-005 - Legacy hook recognition can delete a user's command

**Defect hunt, agents-host.**

*Legacy hook recognition can delete a user command*

High confidence. The JSON editor promises to touch only shepr entries. In shepr-integration/json_edit.rs is_managed_hook_command checks the start and end of a string without checking that the middle is a single quoted pathname. For Claude, a user command such as

    sh '/home/me/preflight.sh' && sh '/home/me/hooks/shepr-agent-state.sh' session

passes the initial `sh '` check, the filename and action suffix, and the slash check. The installer never generated this compound command. remove_managed_hook_commands removes the whole command including preflight. The verification baseline in install_json is decoded after removal, so verify_updated cannot detect that loss. A relative same-basename script also passes the purported absolute registration check.

Recognize the exact legacy serialization including its quoting and absolute path constraints. Preserve ambiguous entries. Test compound commands alongside paths containing literal apostrophes.

**Hygiene hunt, agents-host.**

- **Old absolute registrations still claim paths.** command.rs legacy_hook_command and json_edit.rs is_managed_hook_command reconstruct a previous installer's syntax, matching a managed filename and action even from another home. This is live repair code, with a wider ownership claim than today's generated command. I cannot establish whether any such config remains. Inventory the owner's supported formats before deletion. If needed, isolate migration behind exact historical fixtures including nearby user commands that must survive. Keep an explicit ownership marker for future edits.

## AGT-006 - A duplicate nested hook survives every repair

**Defect hunt, agents-host.**

*A duplicate nested hook survives every repair*

High confidence. In shepr-integration/json_edit.rs canonical_entry_matches treats an expected array as a subset. Put two identical managed commands inside one otherwise canonical Claude SessionStart group. remove_managed_hook_commands finds the expected group, consumes it from the expected list and continues without scanning the other command in that group. Both survive. In registry.rs json_hook_commands_registered collects every managed command and compares sorted lists with multiplicity. The file remains out of date after every install. A stale command beside a current one has the same problem, including older inline Claude Stop commands.

Reconcile managed commands individually within each group, preserving user siblings. Use the same comparison for status and edits. Check that one pass produces one current registration and the second is byte-identical.

## AGT-007 - Two agents can share a directory the installer refuses to share

**Defect hunt, agents-host.**

*Pi and OMP can share the directory the installer refuses to share*

High confidence. shepr-integration/tests.rs install_omp_refuses_a_config_directory_shared_with_pi covers equal path strings. targets.rs install compares PathBuf values. With the usual .pi/agent present and .omp/agent a symlink to it, env.rs returns two different spellings of the same extensions directory. Both installs succeed and deposit shepr-agent-state.ts and shepr-omp-agent-state.ts together. Both are directory-loaded integrations with different source identities. I did not exercise the loaders.

Check filesystem identity of existing extension directories and of the agent parents when extensions has yet to be created. Cover an alias at either level. Also, omp_config_root strips exactly one slash from `~//work` by removing the `~/` prefix. Joining the remaining /work discards HOME. The shared shepr-core/pathutil.rs tilde helper already handles repeated slashes correctly.

**Hygiene hunt, agents-host.**

- **Destination ownership is checked pairwise and lexically.** registry.rs spec_for sets different_directory_from on OMP against Pi. targets.rs install compares PathBufs, after actions.rs can already have returned Current. Symlink aliases evade the check. Claude and Copilot both write hooks/shepr-agent-state.sh with different bytes, so pointing their overrides at the same directory or alias lets one replace the other's reporter. Preflight a map of physical parent plus basename to asset owner before any writes, including current targets. Refuse collisions and name both agents. Test real aliases in ScratchDir. Give each reporter a distinct shepr-owned filename in its agent's hook directory where the agent permits it.

## AGT-008 - Kimi status never settles without a final newline

**Defect hunt, agents-host.**

*Kimi status never converges without a final newline*

High confidence. In shepr-integration/config_edit.rs build_kimi_config_with_timeout deliberately removes the generated trailing newline when replacing a marked block ending at EOF without one. kimi_config_block_with_timeout_is_current compares the captured block to kimi_integration_block, which always ends with a newline. It normalizes CRLF only. Remove the last LF from a current file. Status fails, install preserves those bytes, and status fails again. Compare with the same end-of-file convention used by the writer.

There is a separate data preservation issue in the same parser. Place the two exact KIMI_CONFIG_BLOCK markers from lib.rs on lines inside a TOML multiline literal string, with prose between them. remove_kimi_config_block and the replacement scan both use trimmed lines without TOML context. The installer replaces that prose with hook definitions inside the string. The resulting TOML still parses and the status scan can call it current even though there are no hook tables. Recognize markers only at comment positions and verify the decoded hooks. High confidence in the parser behavior, unusual input.

## AGT-009 - Installation can write a config too large to read back

**Defect hunt, agents-host.**

*Installation can create a config too large for the next launch to read*

High confidence. shepr-integration/file_ops.rs read_config_bytes accepts exactly 8 MiB. Use a valid empty Claude settings object padded to this size with JSON whitespace. targets.rs ConfigEdit::prepare adds the registrations, including the inline Python Stop hook, while json_edit.rs preserves trailing whitespace. config_file.rs write_config_for_update checks the old snapshot and publishes the larger result without checking its size. Subsequent reads, including update snapshots, reject it. The next launch cannot repair or upgrade the hooks. Validate the generated size while preparing edits, before asset publication, and test the boundary with a growing edit.

**Hygiene hunt, agents-host.**

- **A legal input can become an unreadable output.** integration/file_ops.rs read_config_bytes refuses over MAX_INTEGRATION_FILE_BYTES (8 MiB). config_file.rs write_config_for_update and atomic_replace.rs prepare_with_policy publish the enlarged result with no equivalent size check. A near-limit config plus a registration can defeat every later status check and repair. Require bounded encoded contents before publishing any asset of the target. Test exactly-at-limit input plus a nonempty edit and verify original bytes remain.

## AGT-010 - Git discovery and status read repository files differently

**Defect hunt, agents-host.**

*Git discovery and status disagree about valid HEAD representations*

High confidence. shepr-git/discovery.rs validate_git_head explicitly accepts a symlink to refs/heads/main and a regular file with `ref:` followed by variable ASCII whitespace. status.rs read_head_identity_from_files follows a symlink, reads the branch OID and classifies it as detached. It also requires the literal prefix `ref: `, so a tab after the colon falls through to invalid OID. Both lose the branch and upstream information promised in docs/config.md. Use one symbolic HEAD parser for discovery and status, including the link target. Test the same checkout under each spelling.

The gitfile path has a related independent error. discovery.rs locate_git_dir trims both ends of the entire file and then of the path. A gitfile pointing at a directory named `metadata ` with a final literal space selects `metadata` instead. It can therefore select a different checkout or report an unreadable one. The nearby commondir reader and its whitespace test already distinguish line endings from pathname bytes.

**Hygiene hunt, agents-host.**

- **Gitfile grammar diverges inside discovery.** locate_git_dir trims the entire text and target and accepts gitdir: without a separating space. git_common_dir_for_git_dir explicitly preserves whitespace except line endings. A real directory ending in a space can be redirected to a different name. Parse marker syntax on bytes, remove exactly the format delimiter and line endings and compare fixtures with Git's answer including trailing spaces, non-UTF-8 and malformed prefixes.

## AGT-011 - Unusual whitespace changes which Git ref is read

**Defect hunt, agents-host.**

*Unicode whitespace changes Git ref identity*

High confidence. shepr-git/identity.rs FullRefName admits U+00A0 in branch names. status.rs trims HEAD with Unicode trim, so a branch ending in U+00A0 is looked up as its shorter sibling. discovery.rs read_ref_oid_for_full_ref splits packed-refs on Unicode whitespace. An internal U+00A0 in a name such as feature<U+00A0>one breaks the name into two fields and the exact ref disappears after packing. A trailing U+00A0 can instead make a different ref match. This affects the branch and ahead/behind tokens. Preserve the ref bytes after removing only format delimiters. Compare loose and packed results with both sibling names present.

## AGT-012 - A window shortcut can be accepted but impossible to press

**Defect hunt, agents-host.**

*Window validation accepts a shortcut the GUI cannot produce*

High confidence. docs/config.md applies the same modifier syntax including Hyper to both tables. shepr-config/keybinds.rs parses Hyper and keybinds/window.rs accepts it, so `[window_keys]` with `reset_layout = "hyper+l"` replaces the working default. shepr-gui/input.rs modifiers emits only Control, Shift, Alt and Super. shepr-term/key/mod.rs KeyChord matching preserves Hyper in the canonical identity. No keystroke through that converter can invoke this binding, including the recovery action needed when Lua fails. Reject unsupported modifiers in the window table or carry them through the input path. The TUI has a separate input path.

## AGT-013 - The pane resize comment contradicts its behaviour

**Defect hunt, agents-host.**

- High confidence. shepr-core/layout.rs TileLayout::resize_pane says positive delta grows the pane. In a two-column layout, resizing the left pane left uses the right divider and reduces its ratio. resize_outer_edges_shrink_focused_pane explicitly expects this. Describe directional divider movement and the opposite-edge fallback in the API comment. The test supports keeping the behavior.

## AGT-014 - The guide promises uppercase shortcuts beyond ASCII

**Defect hunt, agents-host.**

- High confidence. docs/config.md says uppercase letters denote Shift after allowing non-ASCII characters. shepr-config/keybinds.rs parse_key_chord and shepr-term/key/mod.rs CanonicalKey apply that rule only to ASCII. For example U+00C5 and Shift plus U+00E5 are distinct bindings. Document the ASCII restriction.

## AGT-015 - The config guide lists two window shortcuts twice

**Defect hunt, tui-shell.**

- High confidence. The configuration table in docs/config.md lists
  toggle_speech and toggle_speech_master twice with the same defaults.
  This was incidental to checking the clipboard guidance.

**Defect hunt, web-chat.**

- docs/config.md lists toggle_speech and toggle_speech_master twice in the
  window bindings table. High confidence, documentation only.

**Defect hunt, window.**

- docs/config.md lists toggle_speech and toggle_speech_master twice in the window shortcut table.

## AGT-016 - The OMP directory can resolve to the filesystem root

**Hygiene hunt, agents-host.**

- **OMP can install at the filesystem root.** In integration/env.rs, omp_config_root strips exactly two bytes from a value starting with `~/`, then calls home.join. With PI_CONFIG_DIR set to `~//lab`, the remainder is `/lab`, so the candidate becomes `/lab/agent/extensions`. A preexisting /lab/agent meets the parent presence check in integration/registry.rs. A writable one can get shepr-omp-agent-state.ts, an unwritable one fails installation, and an absent one silently loses the hook. The intended owner is the OMP extension directory under HOME/lab/agent. core/pathutil.rs already consumes all leading slashes after the tilde. Use its expansion for this branch and test repeated slashes with a pure path table. Separately, joining a value with parent components does not guarantee containment. Match OMP's actual semantics for those before promising containment.

**Design hunt, agents-host.**

There is a concrete path error in env.rs omp_config_root. For PI_CONFIG_DIR set to "~//work", stripping exactly "~/" leaves "/work". Path::join discards home. shepr-core/src/pathutil.rs tilde_expansion already strips repeated separators. Use it for the tilde case, retaining OMP's special rule for other absolute-looking values. Test against an isolated home with a repeated slash.

## AGT-017 - Agent config directories are resolved by several different rules

**Hygiene hunt, agents-host.**

- **Claude has several config roots for the same input.** core/env.rs marks ClaudeConfigDir and CodexHome as Path, allowing relative values and collapsing empty to unset. integration/env.rs agent_config_override expands tilde and rejects other relative paths. server/claude.rs directory accepts a relative path literally after chdir and converts a refused override to the HOME default. gui/master/effort.rs fallback joins raw bytes to the Master directory. usage/source.rs resolve_config_directory rejects relative paths including tilde, rejects an explicitly empty Claude override, and defaults an empty Codex override. Thus a literal `~/alt` can mean HOME/alt, cwd/~/alt or no source. A padded absolute path can mean refusal, default login or a literal path. The values may legitimately be observed in different processes. Put the provider rules in one low layer taking raw evidence and explicit cwd availability, return resolved, absent or refused, and test the same empty, relative, padded, tilde and non-UTF-8 corpus at every adapter. Keep the decision whether to proceed without evidence with the consumer.

**Hygiene hunt, master-server.**

* server claude.rs directory reads CLAUDE_CONFIG_DIR as an EnvKind::Path, so a relative value is accepted literally relative to the pane or Master cwd. Errors silently fall back to HOME/.claude. shepr-integration/src/env.rs agent_config_override expands tilde and rejects other relative paths. shepr-usage/src/source.rs resolve_config_directory rejects relative values, and app/usage.rs server_sources tracks the default plus valid overrides. meter compares paths lexically. These can select different logins or fail to attach a helper reading. Centralize resolution of the active Claude directory, separate discovery of other sources and test missing, empty, relative, tilde, malformed and symlink spellings across all consumers.

**Hygiene hunt, usage.**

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

**Design hunt, agents-host.**

*Agent directories are computed independently, including at hook execution. High confidence*

shepr-agent/src/lib.rs AgentDescriptor selects config_dir_override. shepr-integration/src/registry.rs spec_for selects a directory function in env.rs. command.rs directory_setup spells the variables, defaults and suffixes again in shell, even for four targets with no registered command. The active ordinary defaults agree. Relative overrides are deliberately admitted by the shell and refused by installation. The unused OpenCode arm ignores the override honored by opencode_dir. Keep resolving commands on the executing host.

The same directory question reaches shepr-server/src/claude.rs directory, meter and exec, shepr-server/src/app/usage.rs server_sources and scan, and shepr-usage/src/source.rs Provider and resolve_config_directory. For Claude, a literal "~/alt" is expanded by installation and the registered command, retained as relative by directory(), and unresolved by process usage discovery. An empty override is unset through core's read_path but explicitly unresolved for a live Claude process. A refused override in directory() becomes fallback to HOME through ok().flatten(). I did not establish how an external Claude version interprets these values.

Put the override key and default root recipe in one lower-level description. Let integration interpret it and render POSIX commands from it. Give server launch and usage explicit policies for admissible evidence. Keep raw process bytes, unavailable evidence and the intentional discovery of both server defaults and overrides. Do not turn a refused value into proof of the default. Keep usage independent of the installer.

**Design hunt, master-server.**

- **Claude directory selection.** ../../claude.rs directory joins .claude or takes read_path(ClaudeConfigDir) directly. ../usage.rs server_sources uses shepr_usage::resolve_config_directory in shepr-usage/src/source.rs. The environment registry accepts a relative ClaudeConfigDir as a Path, while the usage resolver rejects relative overrides. The launcher can therefore probe a relative login from its own cwd that cannot match an absolute meter source. Share the effective-directory rule while retaining usage discovery of additional default sources. I did not verify external Claude behavior for relative overrides. Keep login shared between meter and exec and the actual launch generation prefix on the private pipe. A typed launcher mode would express that only Master writes that prefix.

**Design hunt, usage.**

*Carry absolute paths and bound the remembered set at one point*

High confidence. shepr-usage/src/source.rs resolve_config_directory establishes absoluteness then returns PathBuf. SourceLocator has public PathBuf, registry.rs load validates it again for disk input, and reader.rs active_claude_login can construct a locator from any PathBuf. shepr-server/src/claude.rs directory uses read_path and its own HOME fallback. shepr-core/src/env.rs treats ClaudeConfigDir as Path, allowing relative values and turning empty into absent. server_sources always tracks defaults and passes overrides through the usage resolver. A relative override can be used by the private launcher after chdir but cannot be discovered as that path by usage. An empty Claude override from raw pane bytes is unresolved, while the launcher's environment path lookup defaults it. The server intentionally inventories more directories than the selected login.

Use the existing shepr-core/src/absolute_path.rs AbsolutePath through SourceLocator, credential reader and registry, allowing the core dependency in brokkr.toml and the usage manifest. Keep raw pane bytes and noncanonical symlinks. Have one provider definition for override variable, default and empty-value semantics, with separate actions for inventory and choosing the active directory. If a relative path is meaningful after chdir, resolve there explicitly and do not guess a pane cwd on the server. Keep validation at external entry points.

## AGT-018 - Hook paths are resolved again in shell

**Hygiene hunt, agents-host.**

- **Two implementations of registered paths.** integration/command.rs directory_setup hardcodes shell variables, fallback directories and expansion alongside integration/env.rs and agent/lib.rs descriptors. The command has to travel in shared config and resolve on the executing host. registered_commands_run_under_sh_and_reach_the_installed_hook already compares good paths. A relative override is accepted in the shell while refused by the installer. An interactive-only override also bypasses the server's captured environment as env.rs explains. This can leave a valid registration executing a missing file. Generate shell and Rust from the same directory policy, test refusal paths and document which environment must see overrides in docs/config.md. A build cannot guarantee identical login environments.

## AGT-019 - Four shell recipes can never run

**Hygiene hunt, agents-host.**

- **Four unreachable shell recipes.** command.rs explicitly supplies Pi, Omp, Opencode and Kilo arms solely for exhaustiveness. Its targets_without_a_registered_command_have_no_hook_events test and registry.rs registration kinds explain why. The unused Opencode recipe already ignores OPENCODE_CONFIG_DIR, which opencode_dir honors. No live Opencode failure inferred. Give only command registrations a directory recipe and make hook_command require one. This deletes all four copies and makes the gate structural.

## AGT-020 - A directory's existence is the whole agent check

**Hygiene hunt, agents-host.**

- **A directory is the entire presence probe.** integration/actions.rs install_if_present and registry.rs agent_present use directories, including parent directories for extension loaders. A newly installed agent with no directory is skipped until a later server launch. A leftover directory can still get updates. Status Current skips writes despite templates/shell_hook.sh and the JS/TS asset banners promising every launch rewrites them. Document presence and repair semantics, change the generated banner at its source and pin absent, leftover and unchanged cases in installer tests. Do not create an absent agent tree just to detect it.

## AGT-021 - Installer locks and assets do not cover shared files

**Hygiene hunt, agents-host.**

- **Installer serialization has a narrower scope than the files.** config_file.rs config_update_lock_path keys a canonical target below env.rs resolve_config_update_lock_dir's XDG state root. Two processes with different state roots can edit the same file under separate locks. atomic_replace.rs explicitly records the lack of a managed-asset lock and the orphan staging problem. targets.rs installs assets before configs, so interruption can leave a mixed generation. A host-shared per-target lock under a common shepr-owned runtime root would cover cooperating local publishers across state roots. Require that lock for both asset and config publication and recovery. Keep rename staging on the destination filesystem, reclaim only proven shepr staging files under the lock, never sweep an agent directory by age alone. Test overlapping installs with two state roots and failure after each publication. Shared files across hosts or external writers still need conflict handling.

## AGT-022 - A config edit may not use the bytes that were checked

**Hygiene hunt, agents-host.**

- **The bytes edited need not be the snapshot.** config_file.rs lock_config_for_update captures A. targets.rs ConfigEdit::prepare and opencode_config.rs prepare_plugin read the path again and edit B. If an external writer restores A before write_config_for_update compares bytes, a B-based edit passes and can reintroduce changes the writer discarded. Even without the reversal a second read can decide no change on a different version. Expose the captured bytes through ConfigUpdateLock, construct edits only from that snapshot, retain the final conflict check. Inject A/B/A between stages in a test. The final compare and rename still cannot exclude a noncooperating writer in the intervening window.

## AGT-023 - A disabled hook can be reported as current

**Hygiene hunt, agents-host.**

- **Current can include a disabled hook.** integration/json_edit.rs canonical_registration_entry_matches deliberately ignores extra fields even disabled=true. registry.rs json_hook_commands_registered uses the subset match and command counts. This measures registration text, not operation. Where the host supports disabling, distinguish disabled from active without overwriting the owner's choice. Add fixtures for a disabled entry and unrelated extra fields. I did not verify which host versions honor each disabling field.

## AGT-024 - Config parse errors can print the offending line

**Hygiene hunt, agents-host.**

- **Errors can carry the config itself.** integration/config_edit.rs embeds the Display of toml_edit and toml errors for Codex and Kimi. registry.rs read_toml does likewise. types.rs passes strings through and actions.rs logs %error on status and install failure. TOML diagnostics can include the offending source line, potentially credentials in an agent file. config/io.rs Document::parse similarly forwards parser text to launch diagnostics. config/claude.rs already avoids this for hrafnar. Use path, operation, line, column and a safe reason category. Test with a malformed line containing a sentinel through the final log and launch formatter. No real secret or actual leak was checked.

## AGT-025 - Installer IO errors do not say which file failed

**Hygiene hunt, agents-host.**

- **IO context is uneven.** integration/file_ops.rs read_config_bytes names the path on open but propagates read_to_end directly. config_file.rs Replacement::prepare propagates its write-access open directly. InstallError::Io plus an integration label in actions.rs does not identify which of Codex's two configs failed. Attach operation and path at the IO boundary. Inject open, mid-read and publish failures and assert the final structured fields without source text.

## AGT-026 - Hook transport rules differ per runtime

**Hygiene hunt, agents-host.**

- **The generated copies have an owner, the transport still has several.** integration/bundle.rs renders agent facts, API methods, state names, environment gates and limits into assets that must work independently inside other runtimes. bundled_assets_are_current, every_asset_with_a_decoder_is_generated and hook_assets_share_one_envelope check these copies. scripts/check_agent_asset_tests.py runs Bun fixtures. Keep this gate. templates/hook_kit.py sets a per-operation timeout, reads once and ignores errors. plugin_kit.js settles on data, error, close or timeout alike. extension_kit.ts retries once on transport failure, and tui_kit.js treats any data as successful delivery. A partial line or JSON refusal counts as an answer even where a decoder retries until delivery. Best effort and a clean hook exit are intentional. Share a bounded response parser and deadline policy per runtime and use cross-runtime traces for split replies, refusal, EOF and timeout. Separate transport completion from application acceptance. No retry of an ambiguous drive send.

## AGT-027 - A queued agent state can be sent with the next session's id

**Hygiene hunt, agents-host.**

- **"Latest state" lacks its session.** templates/extension_kit.ts queueState stores only state and seq while drainStateQueue awaits the previous send. sendState later reads mutable currentAgentSessionId/Path. decoders/pi.ts session_start updates those before awaiting reportSession. A queued A state can be constructed with B's identity if the session changes mid-send. Sequence arbitration may reject it, but it is already misattributed. Capture session and generation in the queued value and discard obsolete generations. Test a held socket write, second state and session change before the first settles, including reload without a start report.

## AGT-028 - Plugin session maps and queues can grow without limit

**Hygiene hunt, agents-host.**

- **Session state can grow with the event stream.** templates/opencode_family.js childSessions depends on deletion events. rootSessionOf terminates a cycle by returning a member, and missing ancestry reads as a root. decoders/opencode_tui.js second implementation keeps sessions until deletion or disposal and blockerChanges until cache agreement or selection change. Its enqueue appends a promise per publication behind a slow socket. plugin_kit.js requestChain has the same risk with concurrent callbacks. The hydration event limit does not bound these structures. Use authoritative rehydration or unknown ancestry on overflow, never promote an evicted child. Coalesce pending state per generation while preserving session boundaries. Test missing deletes, cyclic parents, permanently lagging cache and event bursts against a stalled socket. Actual callback concurrency depends on the host.

## AGT-029 - Reporter sequences assume clocks only move forward

**Hygiene hunt, agents-host.**

- **Clock order is an assumption across reporter restarts.** templates/seq_units.txt describes microsecond JS seeds and nanosecond Python stamps. extension_kit.ts, plugin_kit.js and tui_kit.js actually start from Date.now() times 1000 and increment locally. A same-millisecond restart can repeat a sequence. detect/ownership/source.rs HookSequence::supersedes rejects equal or lower values absent reset or corroborated clock reversal. A dropped final state can persist for a retained source. The server correctly avoids comparing units directly. Test equal seeds with retained versus reset authority, then make the reporting generation explicit where possible. Test freeze and reversal through injected JS clocks as well as the existing Rust clock samples.

## AGT-030 - Process evidence is joined across different moments

**Hygiene hunt, agents-host.**

- **Process evidence is assembled across time.** platform/proc_tree.rs foreground_job_from_members joins an earlier comm/start_ticks with a later cmdline by pid. detect/lib.rs resolved_agent_from_path_token then constructs /proc/<pid>/cwd itself, canonicalizing against the process's current directory or the observer's absolute filesystem. Exit, PID reuse, chdir or a different mount namespace can give a wrong alias or no result. Errors collapse to None. Centralize procfs resolution in platform, carry ProcessInstance and check continuity as proc_environ.rs does. Inject a token resolver into recognition. Test exit, replacement, changed cwd and unavailable path. No subsequent check can reconstruct an unobserved original cwd.

## AGT-031 - Agent names have two lookup tie-breakers

**Hygiene hunt, agents-host.**

- **Alias resolution has two tie breakers.** agent/lib.rs agent_name_lookup inserts labels and aliases into a map with last writer winning. config/agent.rs parse_config_agent scans the same descriptors first match winning, ASCII case insensitive. The narrower config grammar is useful. Enforce uniqueness under both normalizations for every alias and label, with a common alias lookup behind separate process and config adapters. No current collision established. IntegrationTarget::agent, source strings and AGENTS also encode the same relationships in both directions. official_sources_round_trip_with_nonempty_names and descriptors_are_the_domain_source_for_agent_views cover that redundancy. Generate inverse mappings from one declaration if retaining static strings.

## AGT-032 - Agent state and session vocabularies are repeated

**Hygiene hunt, agents-host.**

- **Type and string copies.** agent/state.rs AgentState and PresentedAgentState repeat the three shared display spellings. agent/resume.rs AgentSessionStartSource carries a variant list, ALL, spelling and parser, with round-trip and last-variant checks. Keep the reduced presentation type and ReportedSessionStart's omitted versus unrecognized distinction. Generate spellings from one declaration or test presentation spelling equality for every non-Unknown input. valid_session_id accepts whitespace-only strings while integration/drive.py rejects blank sessions and hook_kit.py first_text accepts them. Decide by agent and test storage, reports and resume with identical fixtures.

## AGT-033 - Some detection rules live in Rust beside the manifests

**Hygiene hunt, agents-host.**

- **Manifest policy extends into Rust.** detect/manifest.rs current_codex_prompt_start, codex_block_marker_line, agent_prompt_row, claude_prompt_box_bounds and is_horizontal_rule own glyphs, whitespace, the three-character decorated rule threshold and composer shape outside manifests/claude.toml and codex.toml. A manifest refresh alone cannot update these recognizers. A changed composer can preserve ordinary state matching while losing prompt evidence for server/pane_input.rs. Keep the stricter prompt check, name structural thresholds, gate changes with paired state and composer evidence from the same relevant captures. No new manifest behavior proposed. I found no operator-controlled panic in bundled_manifest's panic branches. They take embedded inputs and the bundled tests validate them.

## AGT-034 - Startup config files are read without limits

**Hygiene hunt, agents-host.**

- **Unbounded startup files.** config/io.rs read_optional_config uses read_to_string directly. A FIFO can hang launch, a large file is read, copied by normalize_utf8_bom, parsed and cloned for ignored-key collection, and a dangling symlink gets the missing-file default. config/claude.rs token_command has the same unlimited read for hrafnar during launch or usage sampling. Use the platform pinned regular-file reader used by integration/file_ops.rs with format-specific caps and explicit dangling-link semantics. Test FIFO, broken link and cap plus one under ScratchDir. Keep the documented no-override behavior for a missing, unreadable or syntactically broken optional hrafnar file.

## AGT-035 - Master overrides are checked only when read from TOML

**Hygiene hunt, agents-host.**

- **Validation depends on how the object arrived.** config/model.rs SessionConfig exposes model and effort as public Option<String> fields checked only by custom deserializers. config/validated.rs validate_server_with_fixture_default_shell simply clones them into ValidatedSessionConfig. An in-process caller can construct invalid values that the file path rejects. Make effort a closed enum and the model a validated type, or validate both at the common conversion. Test direct and TOML construction. Move the inline 55 minute default into config/limits.rs and derive allowed effort names for diagnostics and documentation from the enum.

**Design hunt, agents-host.**

*Serde alone validates Master overrides. High confidence*

shepr-config/src/model.rs master_model and master_effort check the input but return String. A programmatic ServerConfig can supply an invalid string and ValidatedServerConfig::validate in validated.rs copies it through. ValidatedSessionConfig and shepr-server/src/app/master/mod.rs Location keep two swappable Option<String> fields until process.rs builds argv. The six effort names in default-server.toml agree with the parser. The TTL is minutes in a u32 renamed ttl, with zero interpreted in history.rs expired and multiplication into seconds there.

Use a checked model argument, an effort enum with one spelling table and a disabled or positive duration expiry setting. Convert at the config boundary. Keep actual model and effort observed in responses open-ended. They are observations, distinct from requested overrides. The ordinary TOML launch already checks these strings. This finding concerns what subsequent code can construct.

## AGT-036 - Which shells are allowed is stated in four places

**Hygiene hunt, agents-host.**

- **The shell contract spans four places.** platform/executable.rs POSIX_SHELL_NAMES is repeated in SHELL_NAMES, config/validated.rs resolve_recognized_shell's error, default-server.toml and docs/config.md. bare_program_name strips all leading dashes and folds case for both process recognition and file validation, so a file named --BASH can pass the same check as bash. classify_executable accepts any non-directory with X_OK, even a FIFO with execute bits. Such a candidate can pass launch validation and fail at exec. Use a regular-file check and separate exact configured names from login-process normalization. Derive diagnostics and the recognition superset from the allowlist, test every name and a nonregular candidate. A basename still cannot establish shell semantics.

**Design hunt, agents-host.**

*The pane shell proof is supplied by the caller. High confidence*

shepr-core/src/shell.rs ResolvedShell::validate enforces absolute spelling but delegates the entire remaining proof to an arbitrary callback. shepr-config/src/validated.rs resolve_recognized_shell performs access via shell.rs resolve_executable first and supplies the basename check separately. Test fixtures deliberately pass a permissive callback. Both shepr-pty and shepr-config already depend on platform in their Cargo.toml files.

Put the production shell constructor with platform/executable.rs, taking AbsolutePath and checking the admitted shell family and executable status. Leave PATH search, source-specific diagnostics and launch cwd in config. Retain a clearly named fixture seam for stand-ins. POSIX_SHELL_NAMES and SHELL_NAMES answer different questions, but the latter manually repeats every POSIX name and a test enforces inclusion. Define recognition as pane shells plus extra wrappers. Derive the diagnostic list in validated.rs from the same names. Keep access checks off the live pane launch loop.

## AGT-037 - Shell validation reads the environment and prints PATH

**Hygiene hunt, agents-host.**

- **Validation reads ambient shell inputs and can print an entire PATH.** config/validated.rs resolve_default_shell gets PATH and SHELL in validation even though cwd and HOME are captured in AppPaths. config/shell.rs resolve_executable records each bad candidate then prints PATH again. A long PATH yields a long diagnostic disclosing private directory names. Take a launch snapshot and give the caller a count with the first useful cause and the input field. Test a long search list and a missing launch directory. core/shell.rs ResolvedShell::validate accepts an arbitrary success callback for fixtures. Restrict permissive constructors to fixtures with the existing fixture-seam text rule or put the validated constructor with the platform classifier.

## AGT-038 - Window bindings are strings with their own defaults

**Hygiene hunt, agents-host.**

- **Default copies have unequal checks.** config/lib.rs verifies commented templates, many key defaults and the server table in docs/config.md. keybinds/window.rs DEFAULTS is a separate string list from keybinding_table.rs, then validation indexes the string map by macro-generated action names. A future missing row is a build/test problem that can become an indexing panic. The window_defaults_and_overrides substring check searches the whole template, where some key names occur twice. Generate common actions and window defaults together and compare the client manual and template by section including empty bindings. Default-client.toml's opening colour explanation describes the terminal as the source for every colour, although the GUI has its own palette. Both template headers only give the HOME path, omitting the XDG override documented in docs/config.md. Check those headers against the configuration owner and distinguish TUI colours from window colours.

**Design hunt, agents-host.**

*Window bindings need typed actions and a single resolved value. High confidence*

shepr-config/src/keybinding_table.rs keybinding_rows! already supplies the TUI vocabulary. keybinds/window.rs DEFAULTS independently lists shared and window-only names. validate_window_keys branches on strings and navigate_ prefixes, then indexes the window map by generated field names and clones bindings into Keybinds. A missing shared row can panic during validation. LiveKeybindConfig in keybinds.rs exposes both copies publicly. ValidatedClientConfig in validated.rs holds two instances of that same type. TUI and window values are interchangeable even though the window encodes no prefix and modifier-only speech with KeyCode::Null. modifier_speech returns an Option<bool> based on position in a string array.

Follow the consumers in shepr-client/src/client_loop/window.rs, shell/window.rs WindowCommand, shepr-gui/src/input.rs window_binding, input/commands.rs LOCAL and TRANSCRIPT, menus/mod.rs Command::list and voice/hold.rs. String names link validation, labels and dispatch. Prefix display substitution also lives in LiveKeybindConfig::window_label, indexed_labels and client shortcut. I found no wrong default binding. The comparison in shepr-config/src/lib.rs checks default-client.toml against the effective bindings, but omission of a documented window key can inherit the very default the test compares against.

Generate shared action identities and window defaults from the existing rows, plus a closed window-only action enum. Resolve once into separate TUI and window types, with an optional prefix, explicit speech gesture and destination, and typed indexed action. Generate command lookup and labels from those values. GUI availability and spoken permission stay in GUI. Check the set of documented keys independently of values. Preserve the user's two tables, user-first conflict handling and navigation context.

## AGT-039 - Environment names lack types and full coverage

**Hygiene hunt, agents-host.**

- **The environment registry cannot enforce all of its stated coverage.** core/env.rs says names only set or removed on children are in ChildEnv. git/runner.rs handwrites LC_ALL, GIT_TERMINAL_PROMPT, GIT_OPTIONAL_LOCKS, GIT_DIR, GIT_CONFIG and several removals. clippy.toml seals process reads and writes, leaving Command::env and env_remove literals outside that check. Register child-only names with their actual inheritance policy, scan literal child keys and assert the isolation guard covers them. Raw values are still collapsed when empty, so a subprocess inheriting an explicit empty PATH sees different bytes from a resolver treating it as absent.

**Design hunt, agents-host.**

*The environment registry can type its keys without multiplying tables. High confidence*

shepr-core/src/env.rs env_vocabulary declares names and pane policy. EnvVar::kind classifies them separately. resolve_flag, resolve_present, resolve_text, resolve_path and resolve_os accept any EnvVar and assert the category at runtime. For example AgentDescriptor.config_dir_override accepts a presence key and integration/env.rs IntegrationEnvironment::capture will ask read_path about it. Absolute and selector paths also lose their proof through EnvValue::Text and PathBuf. No current wrong-kind call established.

Generate typed key constants and the erased iterable registry from the same declaration. Constrain config_dir_override to path keys. Return AbsolutePath for absolute inputs, keep the empty selector refusal and retain raw OsString for byte-preserving inputs. Keep one pure resolver for production and fixtures. Derive Hash on EnvRefusal and EnvError so shepr-git/src/lib.rs GitConfigEnvironmentError does not have to enumerate core's refusal variants and reproduce equality by hand.

## AGT-040 - An environment error gives advice that fails

**Hygiene hunt, agents-host.**

- **Misleading environment error.** core/env.rs EnvError::fmt tells every SurroundingWhitespace caller that an empty value equals unset. For SheprSocketPath, resolve explicitly refuses empty selectors. Following the message triggers a second refusal. Derive remediation from EnvKind, test both padded and empty selectors. The diagnostic also echoes the entire padded value. Bound or omit it, especially for user paths. The raw token variables do not pass through this formatter.

## AGT-041 - Two unused public helpers

**Hygiene hunt, agents-host.**

- **Two unused public methods.** Repository-wide identifier search found only declarations of core/pathutil.rs expand_tilde_path and config/validated.rs Setting::into_value. The live path helper is expand_tilde_path_with_home. The private expand_tilde_path_from remains exercised by tests, so those tests can keep testing a parallel implementation after its production caller disappears. Move coverage to the live helper and remove both unused APIs if external consumers are out of scope. Extend scripts/check_dead_test_helpers.py's approach to a review list of unreachable public workspace API, allowing macro uses and entry points. A spelling search cannot prove absence of external callers.

## AGT-042 - Pane ids come from a process global that can panic

**Hygiene hunt, agents-host.**

- **Ambient pane IDs.** core/layout.rs PaneId::alloc uses process-global NEXT_PANE_ID and panics at exhaustion. alloc_from is already fallible and tested, and from_raw is restricted to fixtures. No plausible single hostile input or observed exhaustion here. Keep the uniqueness scope at the server, pass a fallible allocator through creation and split paths, and test exhaustion without affecting an unrelated layout. A type can require the allocator and forbid raw production construction.

## AGT-043 - Checked grid sizes lose their type at once

**Hygiene hunt, agents-host.**

- **Validated bounds can lose their type.** config/validated.rs converts BoundedGridSize to GridSize immediately after checking headless dimensions and repeats the error policy in prose. core/geometry.rs deliberately allows a raw host GridSize outside those limits. Retain BoundedGridSize until a raw grid is required and format its error once. Existing exact-limit tests are useful. I found no separate incorrect grid arithmetic or sidebar numeric rule acceptance in the inspected code.

## AGT-044 - Project file listings mix path bases and lose partial results

**Hygiene hunt, agents-host.**

- **Different coordinate systems in voice names.** git/names.rs listing runs ls-files from the supplied directory, then compares those relative names to status --porcelain=v1 -z paths rooted at the repository. Discovery::Checkout's root is discarded. For a registered project at repo/sub, a modified sub/a can be looked up as a against sub/a and reported unchanged with changes_unknown false. server/server/headless/names.rs Index::load passes the catalog path. Normalize both results to the same checkout-relative base and strip the project prefix once. Extend names_git_and_walk with a nested project, changed tracked and new files. The current fixture only queries the checkout root.
- **Unknown paths lose the cause.** names.rs converts both Git streams wholesale to UTF-8. One non-UTF-8 filename can discard the whole listing or the entire change set. In walk, one unreadable directory, bad name or exhausted 50000-entry budget drops everything through Option. The Git branch tests existence following links, while walk ignores symlinks. Return a typed partial inventory with omissions and unknown change evidence. Split bytes before decoding, decide link treatment once, name the budget and excluded directory set in git/limits.rs or a listing policy. Test valid siblings beside bad names, symlinks and budget exhaustion. The current caller does preserve a general unknown indication.

**Hygiene hunt, voice.**

- **Listing assumptions change ranking.** shepr-git/src/names.rs rejects an entire Git listing on one non-UTF-8 filename or failed existence probe, and walk similarly propagates individual metadata failures. status --porcelain=v1 paths are repository-root relative while ls-files from a nested project directory defaults to cwd-relative paths. Risk of missing the changed-file tie breaker for a project below a Git root. Filesystem walk skips any .git, target and node_modules and excludes symlinks, Git uses ignore rules and tracked files. N turns failures into unknown strings ignored by callers. Define the supported path universe and partial-index policy, normalize to a common root and test nested checkout, unreadable entry, non-UTF-8, symlink and unknown changes. Avoid deciding a tie from incomplete evidence.

**Design hunt, agents-host.**

*Project filenames need a common base and change evidence. High confidence on representation, medium on reachability*

shepr-git/src/names.rs listing joins ls-files output to porcelain v1 status by literal string. runner.rs git_command uses -C with the supplied directory. From a checkout subdirectory, ls-files normally gives paths relative to that directory and porcelain v1 gives repository-relative paths even with the "." pathspec. A changed src/a.rs can therefore be looked up as a.rs. The existing names_git_and_walk test uses the checkout root. I did not verify whether every configured project is necessarily a checkout root.

Listing.paths is a BTreeMap<String, bool> with a trailing slash encoding directory and a parallel changes_unknown flag. Failed status gives every file false. walk emits explicit folders, Git emits entries whose kind is inferred from spelling. shepr-server/src/server/headless/names.rs reconstructs folders and forwards changed into Details::Path. names/matching.rs uses true to break ties. One non-UTF-8 path also discards the entire Git listing through String::from_utf8.

Choose one base using the checkout discovered by listing. Compare repo-relative bytes, then strip the selected prefix for display. Decode NUL-separated paths individually. Return typed file and folder entries with change evidence or a separate known set of changed paths. Preserve the global unknown diagnostic and positive-only ranking. Test a nested project, similarly named files at both levels, a failed status and one unrepresentable name beside a valid one.

## AGT-045 - Git metadata files are read without limits

**Hygiene hunt, agents-host.**

- **Unbounded metadata reads.** git/discovery.rs locate_git_dir and git_common_dir_for_git_dir use access.rs read_to_string without a cap. A huge gitfile can consume memory. A FIFO commondir or loose ref can stall File::open before even the bounded ref reader runs. Use a pinned regular-file primitive within announced mount access and a cap for every metadata format. Retain the absent versus unreadable distinction of read_git_ref_file_state. Test oversized gitfile and commondir plus nonregular refs without actually blocking.

## AGT-046 - A missing Git revision is recognised by its wording

**Hygiene hunt, agents-host.**

- **Probe semantics depend on English prose.** git/discovery.rs decides a missing revision by searching stderr for "Needed a single revision". runner.rs pins LC_ALL=C, which covers translations but not changed wording or a wrapper. Use an exit-status-based quiet verification where possible and test changed wording, absent refs and genuine read errors. Do not classify all failures as a missing ref.

## AGT-047 - Git error text reaches logs and the cache

**Hygiene hunt, agents-host.**

- **Git error payloads reach logs and cache.** git/discovery.rs copies the complete stderr lossily, git/lib.rs GitReadError displays it trimmed, status.rs stores and deduplicates the error, and server/app/events.rs logs %error. MAX_GIT_PIPE_BYTES allows 8 MiB per stream. A failing helper or Git config diagnostic can emit private names, URLs, multiline text or volatile details that defeat deduplication. Keep a stable operation, cwd and exit/error category for identity and a small sanitized preview only where safe. Test repeated failures with different stderr, oversized lines and a sentinel. No actual secrets seen.

## AGT-048 - Git config tracking guesses the host's defaults

**Hygiene hunt, agents-host.**

- **The dependency model guesses host Git defaults.** git/config.rs git_user_config_paths_at hardcodes /etc/gitconfig, HOME/.gitconfig and XDG or HOME/.config/git/config, with its own boolean parser for GIT_CONFIG_NOSYSTEM also used in discovery.rs. Git's actual origin listing and double query help for existing inputs. An absent system file under a different Git installation prefix has no origin to stamp, so its later creation can escape the guessed set. Invalid booleans become false on this side while the inherited raw value goes to Git. Model unresolved dependencies as retryable, capture one Git environment for discovery and launch, and compare behavior against a fixture executable with different origins and malformed overrides.

## AGT-049 - The Git program found depends on the calling thread

**Hygiene hunt, agents-host.**

- **Executable selection depends on worker context.** git/access.rs git_program searches PATH relative to / with a /bin:/usr/bin fallback inside CONTEXT and returns a bare git outside. names.rs uses run_git outside the usual refresh context. A wrapper, relative entry or empty PATH can change which program runs. The physical resolution also means an executable symlink can have a different argv0. Make search policy explicit for both callers, pass mount announcement as a capability, and test empty, relative and symlinked PATHs in both modes. The thread-local DENIED and CONTEXT currently also require callers to understand start_job and scoped reset order.

## AGT-050 - A file stamp is trusted as proof of unchanged content

**Hygiene hunt, agents-host.**

- **File identity is not content identity.** platform/file_stamp.rs includes device, inode, length, mtime and ctime down to nanoseconds. git/config.rs stamp and deps_current rely on equality for tracked dependencies. A same-length in-place edit within one coarse filesystem tick can preserve all fields. The second origin query during population does not catch a later collision. Bound reuse by age or hash the small inputs when freshness matters. Test equal synthetic stamps with changed contents. I did not measure actual filesystem resolution.

## AGT-051 - Git refresh requests can queue behind a stalled worker

**Hygiene hunt, agents-host.**

- **Refresh scheduling has two owners.** server/app/git_refresh.rs coalesces in-flight refresh requests but mark_due sends worker.invalidate before checking that flag. git/worker.rs spawn uses an unbounded channel and invalidate can send repeatedly while cache_may_hold_entries stays true. A stalled worker can accumulate redundant invalidations, and the public refresh API itself accepts multiple outstanding target vectors. Coalesce invalidation in the worker mailbox, explicitly preserve ordering relative to clear and refresh, and test a blocked worker with a burst. The normal server scheduler already limits refresh vectors.

## AGT-052 - Git cache decisions read the clock themselves

**Hygiene hunt, agents-host.**

- **Clock injection stops at the worker.** git/status.rs git_status_snapshot samples Instant directly, config.rs builds read_at at several sites and tests elapsed internally, worker.rs samples progress while abandon_stalled takes an external now. runner.rs has a clock seam and server scheduling already passes now. Give cache decisions and progress the same clock source, leave wall IO deadlines at the boundary and extend brokkr.toml's clock rule to Git. Test retry and stall thresholds without real sleeps.

## AGT-053 - One unusual mount name loses the whole mount table

**Hygiene hunt, agents-host.**

- **Mount parsing assumes UTF-8 before decoding paths.** platform/mounts.rs MountTable::read reads all of /proc/self/mountinfo as a String, then from_mountinfo decodes octal bytes into OsString. A single literal non-UTF-8 name loses the whole table. Malformed short rows instead disappear through filter_map. git/access.rs explicitly logs degraded discovery and coarse quarantine on read failure. mounts.rs also notes that unmounted btrfs subvolumes can differ in st_dev without a separate mount entry. Parse bytes with explicit partial coverage and test invalid bytes and omitted coverage. The device approximation is a deliberate tradeoff to avoid blocking stat. Keep that limitation visible and treat uncertain boundaries as unknown where possible.

## AGT-054 - Process stat records have three parsers

**Hygiene hunt, agents-host.**

- **Three proc stat readers.** platform/process.rs ProcStat::read caps bytes, checks pid and uses lossy comm decoding. ipc.rs process_comm and meters/mod.rs read and Sampler::sample read UTF-8 strings separately with their own field parsing. A non-UTF-8 comm loses the peer name and CPU sample despite valid numeric fields. Factor one bounded byte record with optional typed projections for diagnostics and CPU/RSS. Test invalid bytes, nested parentheses, newlines and PID mismatch at every adapter. Escape control characters when a peer name goes into diagnostic text.

**Design hunt, agents-host.**

*The same stat record has three parsers. High confidence*

shepr-platform/src/process.rs ProcStat::read and parse bound the read, check the pid and decode comm lossily. ipc.rs process_comm and meters/mod.rs read and stat require the whole record to be UTF-8. All three locate the end of comm, and two count fields to starttime. They agree on ordinary input. A non-UTF-8 comm can erase a CPU sample even when every numeric field is present. The meter's process function compares only start ticks between samples. Server already holds a pid too. Two different servers started in one tick can be compared if the selected socket changes.

Share a bounded byte record reader with named field access. Let IPC select comm, observation select job fields, and metering select CPU and RSS without requiring unrelated fields. Key previous CPU counters by ProcessInstance. Keep the additional PID namespace proof in process_identity.rs for persistent runtime markers. That is a stronger question than sampling a process in the current view.

## AGT-055 - Partial process information looks like absence

**Hygiene hunt, agents-host.**

- **Partial procfs is often indistinguishable from absence.** platform/proc_tree.rs process_task_ids and process_task_children return empty on unreadable task or children files. Missing procfs support, access restrictions and scan budget exhaustion can leave only the leader and miss a wrapper child. process_cwd also rejects a live directory literally ending in " (deleted)". private_file.rs reopens pinned files through /proc/self/fd, so a restricted proc mount can also refuse config reads. process.rs ProcessHandle::open hides pidfd failure while open_checked retains it, and platform/tests.rs expects pidfd_open on a live child. Preserve refusal of unsafe fallback. Surface a partial-scan flag and rate-limited capability diagnostic, and exercise unavailable proc and pidfd through injected adapters. Test the literal suffix ambiguity and keep unknown when identity cannot be proven.

## AGT-056 - Clipboard helper deadlines leave out spawn and exit

**Hygiene hunt, agents-host.**

- **Clipboard deadlines omit spawn and reap.** platform/clipboard.rs read_selection_text_with_clock tries the next command even after expiry. The write path checks first. Both spawn synchronously and kill_and_reap waits without a deadline, so the two-second helper allowance cannot bound a stuck exec or uninterruptible child. Missing executable, invalid UTF-8, empty, oversized and timed out all become None. Reuse supervised.rs admission, deadline and background reap for finite helpers. Check the budget before each attempt and keep a private typed outcome for a final diagnostic without clipboard contents. Test expired fallback, failed spawn, oversized input and stuck cleanup. Preserve docs/clipboard.md's OSC 52 write fallback and local-only read policy.

## AGT-057 - Long-lived helper children have uneven ownership

**Hygiene hunt, agents-host.**

- **Selection owners and daemon children have different lifetime policies.** clipboard.rs wait_for_selection_owner_startup treats survival of 100 ms or remaining budget as success and detach_clipboard_owner creates a thread waiting under a mutex per live owner. A helper that reads then never owns or exits can report success and accumulate children and threads. The mutex is a spawn-failure handoff, no demonstrated competing live waiter. daemon.rs SpawnedDaemon::disarm loses the child handle on reaper spawn failure, and Drop waits synchronously after group and child kill. supervised.rs already retains reservations for stuck children and retries reaper startup. Give long-lived owners a shared bounded reaper with explicit detach semantics. Test stuck owners, failed reaper spawn and failed daemon cleanup. A living helper alone cannot prove clipboard ownership.

## AGT-058 - Helper searches disagree about directories and execute access

**Hygiene hunt, agents-host.**

- **Helper discovery can give false advice.** clipboard.rs missing_helper_package checks relative PATH candidates against the caller's cwd, but clipboard_helper_dir starts helpers in /. integration/actions.rs uses mode bits for Python, config/shell.rs uses classify_executable and its captured cwd, and git/access.rs performs yet another search. Share executable classification and make cwd and unset PATH behavior required arguments. Test an executable visible only relative to the original directory and a non-executable mount through a fake classifier.

## AGT-059 - Signal setup is global and unchecked

**Hygiene hunt, agents-host.**

- **Signal setup is global and unchecked.** platform/host.rs watch_terminal_resize_signal, ignore_server_hangup and set_sigpipe_disposition discard sigaction results and previous handlers. Failed SIGWINCH installation loses short gestures between polls, failed SIGHUP protection can end the daemon before its own task starts, and an unrelated later handler can replace either. The resize flag is consumed by the first caller. Make the process entry point own registration and propagate critical failures, recording best-effort fallback once for the others. Use isolated child tests like resize_signal_tests.rs plus injected registration failure.

## AGT-060 - Directory watches report fewer changes than they promise

**Hygiene hunt, agents-host.**

- **Directory watches have a narrower event set than their API claims.** platform/dir_watch.rs new watches create, moved-to, attributes and directory retirement. wait and wait_for_entry promise changes generally, but ordinary content writes, deletion and moved-from are missing. drain loops until WouldBlock even after finding the entry, delaying timeout and input under sustained churn. wait_inner maps EINTR to TimedOut even for Forever and checked_add overflow to Forever. Name the socket-appearance semantics or widen the mask, bound each drain, retry interrupts against the original deadline and handle overflow explicitly. Test deletion, endless unrelated events and interrupt with a fake poll/read pair.

## AGT-061 - File logging can block every thread that logs

**Hygiene hunt, agents-host.**

- **File logging blocks producers.** platform/logging.rs RotatingFileGuard::write holds the state mutex through open, flock, metadata, rotation and write_all. A stalled log filesystem can block all logging threads including the thread reporting a stall elsewhere. Errors are acknowledged as full writes and surfaced only on recovery via a raw "shepr: file logging resumed" line, outside scripts/check_structured_logs.py's event contract. A permanent failure never gets that message. Use a bounded sink worker, explicit drop accounting and an independent nonrecursive failure indication. Test a blocked sink, recovery and permanent failure. The existing soft rotation cap permits an arbitrarily large single message on an empty file, so enforce diagnostic size before writing as well.

## AGT-062 - GPU readings can mix sampling periods

**Hygiene hunt, agents-host.**

- **GPU fallback mixes observation periods.** platform/meters/mod.rs Sampler::sample updates last on every tick but calls drm::Clients::sample only if either NVML process value is missing. DRM update divides the delta since its last sample by just the latest tick interval. With DRM at ticks one and three and full NVML at tick two, two intervals can be charged to one. Track DRM's own last sample or invalidate its baseline on skipped ticks. Test alternating availability with synthetic counters.

## AGT-063 - GPU use can be credited to the wrong device

**Hygiene hunt, agents-host.**

- **GPU attribution depends on topology.** meters/drm.rs filters /dev/dri descriptors, falls back to driver name when drm-pdev is absent, and totals same-named engines across devices. Two same-driver devices can collide or contribute to one percentage. meters/nvml.rs uses libnvidia-ml.so.1, exact adapter text on multi-card hosts and fixed row capacities. It returns immediately on the first matching device with process memory, even if the process uses two identical cards, or can reject ambiguity before a later match. Unsupported symbols and excess rows lose the sample silently. Bind to a device identity when available, retain unknown on ambiguity, and test multiple matching devices, missing pdev, unsupported symbols and capacity overflow. No driver ABI or hardware validated.

## AGT-064 - Skipped runtime cleanup leaves no trace

**Hygiene hunt, agents-host.**

- **Conservative cleanup can silently accumulate artifacts.** platform/owned_runtime.rs sweep skips unreadable parents, entries, markers and ambiguous owners, including when process_identity.rs cannot establish namespace continuity. Keeping an unproven entry is correct. Return counts by skip reason and rate-limit persistent IO failures so an unusable runtime root is distinguishable from live owners. Test repeated unreadable markers and recovery. Keep these artifacts in their shepr-owned runtime branches. I found no justification to sweep unrelated ignored directories or move scratch into another tool's tree.

## AGT-065 - Two callers choose which foreground job names the agent

**Design hunt, agents-host.**

*One probe should choose the process and retain its identity. High confidence on the split, medium on races*

Three sites know the leader wins. shepr-detect/src/lib.rs select_agent_process_in_job ranks a complete job. shepr-mux/src/pane/process_probe.rs probe_foreground_process_from_jobs and shepr-server/src/app/usage.rs scan independently decide that recognizing the leader alone suffices to skip a complete job. They agree today. Changing the ranking to prefer stronger evidence from a sibling would leave both fast paths behind. The usage reader's subsequent checks of the shell, provider, environment and fresh process facts are separate and worth keeping.

The platform already has ProcessInstance in proc_environ.rs. ForegroundProcess and ProcGroupMember in proc_tree.rs split it back into pid and start_ticks. Stat, cmdline and then relative path resolution can see different occupants of a pid. In particular shepr-detect/src/lib.rs resolved_agent_from_path_token interprets a bare Pid by building a Linux /proc path itself. The start time on the returned selection describes the initial stat only. A process can also exec without changing incarnation.

Move the leader shortcut and fallback behind a blocking shepr-detect probe with a lazy job supplier. Return the selected process facts and job context even when selection fails, so mux can still distinguish shell, other job and unavailable. Keep the held background lookup conditional. Move cwd-relative resolution into platform and pass ProcessInstance. Use a stable proc directory handle or check incarnation around reads where the evidence matters. Preserve usage's fresh recognition after the read. This also gives the process recognizer a natural module separate from screen detection and the crate root.

**Design hunt, panes-persist.**

*Share the foreground selection rule, preserve stricter evidence for actions*

High confidence. shepr-mux/pane/process_probe.rs::probe_foreground_process and probe_foreground_process_from_jobs try the foreground group leader first and fall through to a full foreground job if that leader identifies no agent. shepr-server/app/usage.rs::scan independently makes exactly that choice. Both call shepr-detect/lib.rs::select_agent_process_in_job, which only decides within one job. The paths agree today. Changing the fallback at one site can attribute usage to a different agent from the detector.

Move the lazy two-job selection into shepr-detect, returning selected process facts and the job evidence even when unidentified. Keep background incarnation checks in the detector and environment reads and freshness checks in usage. server/pane_input.rs::foreground_agent uses leader-only evidence for interruption and dictation. Preserve that narrower policy explicitly. The post-read process checks are valuable rechecks.

**Design hunt, usage.**

- app/usage.rs scan and shepr-mux/src/pane/process_probe.rs probe_foreground_process_from_jobs independently choose the recognized leader first and fall back to the shell foreground job. Both already delegate within-job selection to shepr_detect::select_agent_process_in_job. Move the lazy choice between jobs into shepr-detect too, returning the selected process and enough job evidence for mux. Preserve usage's fresh incarnation and environment checks before accepting evidence. Those are necessary rechecks. service_usage currently walks all workspaces and builds a hint map even before checking whether tracking exists, and send_sources clones and sorts discovered paths each pass. Consider invalidating discovery inputs on hint and runtime changes. I did not measure event-loop cost.

## AGT-066 - A pending session start is kept in several places

**Design hunt, agents-host.**

*Use one pending selection for promotion and explanation. High confidence*

In ownership/source.rs HookSourceState.pending_start_at is separate from HookGeneration's suppressed payload and its pending_start. The start's sequence comes from the source-wide sequence. park_start, process_exited, activate and observe_process must maintain these together. parked_awaiting reconstructs a live start by zipping the two options. It independently evaluates expiry, session mismatch and report survival alongside observe_process. The shared start_carries and parked_start_expired already remove some duplication. The two branches in park_start and park_report also independently backdate the initial detector floor by PARKED_START_LIFETIME.

In particular, with a pending start A and a pending report B for another session, parked_awaiting can say B awaits a start. An observation promoting A consumes B and filters it out. That is a conditional opportunity for B before promotion, and worth testing explicitly. I found no evidence that B gets applied to A.

Store a PendingStart with session, receive time and ordering evidence in the released generation. Let that generation compute one resolution for a given observation time, including what expires, what can be promoted and what still awaits a start. Diagnostics can inspect it and process observation can consume it. Give initial suppression one constructor. Keep the distinct relaunch waiting for exit then presence at pane level. Split source.rs by the data each transition owns, with source order and generation tests beside them and cross-source traces at the pane boundary. The present module mixes the source reducer, pane policy, test entry points and transition tests.

## AGT-067 - Detection verdicts lose their type on the way to arbitration

**Design hunt, agents-host.**

*Detection already has the right type and loses it at arbitration. High confidence*

shepr-detect/src/lib.rs distinguishes Skip from State(Detection), and only Idle and Blocked have visibility. shepr-server/src/app/state/actions/events.rs handle_state_event breaks a StateChanged verdict into state and visible_blocker. ownership/detection.rs, HookEvent::Detection in source.rs and source/detection.rs then take Option<Agent>, AgentState and two consecutive bools. transition_detection repairs the inconsistent blocker case by checking Blocked again. Swapping those flags would turn a blocker into release evidence. shepr-mux/src/terminal/state/resume.rs abandon_agent_resume sends the same positional arguments for clearing failed launch evidence.

Define detector events for presence, a screen update carrying Detection, a process exit with its subject and final evidence, and clearing detection. Preserve any genuinely unidentified observations. Keep Skip out of update calls. Store a dated fallback verdict instead of three independently writable fields, retaining the separate detector watermark because hooks can invalidate screens without invalidating exits. The visible idle hold in mux and a visible blocker overriding a partial hook answer different questions.

Keep ownership/lifecycle.rs effective_row as the owner of effective identity, state and reason. effective.rs caches state while identity and reason are derived. Prefer computing the row before and after each admitted transition and deriving the mutation once. source/start.rs, source/report.rs and source/detection.rs currently each capture old state and session, recompute and compare, including a second pass for a promoted relaunch. Preserve the case of a changed agent in the same state and a changed reason with no state change. I found no proven stale cache.

## AGT-068 - Two scans decide which detection rule won

**Design hunt, agents-host.**

*Share the winning rule, keep two evaluation costs. High confidence*

shepr-detect/src/manifest.rs compile_manifest_with_catalog owns stable priority order. detect_with_manifest scans it until the first match. explain_loaded_manifest scans declaration order, stores booleans, then searches priority order for the first true bit. The same predicate and order make the answers agree today, covered by manifest/tests.rs priority_ordered_detection_agrees_with_full_explain. The remaining duplicated question is which matching rule supplies the verdict, including a skip. DetectionExplain also exposes independent optional fields for a match, skip and fallback.

Have a single priority walk return a winning rule index or typed fallback. With an evidence sink, continue to collect all matches into declaration-order slots. With no sink, return immediately and allocate no evidence. Derive explanation fields from the winner including the fallback reason. Keep the manifest compiler, region extraction and runtime evaluation as separate modules. Keep the bundled TOML as the rule vocabulary. There is no reason to introduce another manifest source.

## AGT-069 - Hook status accepts a file the installer refuses

**Design hunt, agents-host.**

*Status can accept a document the installer refuses. High confidence*

shepr-integration/src/actions.rs install_if_present skips a Current installation. registry.rs read_json decodes into serde_json::Value. json_hook_commands_registered and the Antigravity arm of hook_registration_is_current inspect that value. Duplicate object keys have collapsed. targets.rs prepare_json and the Antigravity install branch instead go through json_edit.rs install_json or install_block, both calling parse_root and reject_duplicate_keys before even a no-op. A Claude settings file with two hooks keys, last one canonical, and current asset bytes can therefore pass silently until a later asset update causes an installation error.

Give user-owned JSON one strict document reader. Compute a registration plan with unchanged, edit and typed refusal outcomes. Use that plan for inspection and editing. Today registry.rs recursively counts installed commands and checks canonical entries, while json_edit.rs remove_managed_hook_commands decides what actually stays. Both share some predicates, but only an installation exercises the complete decision. Preserve the no-write current path, the locked reread and conflict checks, and the distinction between a repairable managed block and ambiguous user data. Grok's wholly owned file already shares a semantic predicate. Kimi can repair malformed content inside its own markers. Neither needs blanket rejection.

## AGT-070 - Integration assets are listed in several inventories

**Design hunt, agents-host.**

*One asset inventory should serve generation, installation and contract tests. High confidence*

shepr-integration/src/bundle.rs SPECS maps target to source asset, decoder and kind. lib.rs includes asset literals. registry.rs spec_for pairs bytes with target, destination, executable flag and role. shepr-server/src/agent_integration_contract_tests.rs lists the paths and targets again and maps some paths to runner names. actions.rs guesses interpreter requirements by looking for the substring "command -v python3" in the bytes. A harmless shell rewrite can silence a warning. python3_available_on_path tests mode bits, while shepr-platform/src/executable.rs classify_executable checks actual execute access. These can disagree on noexec mounts. This check is advisory and the pane PATH may differ.

Use one literal asset declaration generating include_str! calls, target inventories and test metadata. Give shell assets a declared interpreter and reuse platform access classification with a regular-file requirement. Keep per-agent contract inputs and expected observations independent. Existing bundled_assets_are_current and coverage tests still have value for generated bytes and actual transport. Keep the JS plugin, extension and TUI retry policies separate.

The same pattern applies one layer lower. shepr-agent/src/lib.rs declares Agent, ordered AGENTS, IntegrationTarget, its inverse agent(), source() and exhaustive last-variant checks. The inverse is guarded at compile time and I found no disagreement. Generate the enum and inverse from descriptor rows, retaining explicit source strings such as shepr:agy. Keep exact source parsing separate from executable normalization and config aliases. Move installer-only event names, matchers and action rows into integration where registration and generation consume them, after checking other consumers. Keep authority, replacement and resume policy in agent.

## AGT-071 - Git answers are built in two places and lose causes

**Design hunt, agents-host.**

*The cache and the fresh computation both define a Git answer. High confidence*

shepr-git/src/status.rs GitStatusCacheEntry::snapshot maps a miss to OutsideRepository or ReadFailed from repo_root and read_errors, and maps a hit to a branch and optional counts. git_status_snapshot constructs those same answers inline for failed discovery, failed fingerprint, reused hit and fresh hit. All paths I traced agree today. Each returns a snapshot plus an optional cache entry even though these branches all produce an entry. refresh.rs compute_refresh distributes the snapshot while separately committing the entry.

Make the result one entry and derive the snapshot once. Give misses an explicit cause and preserve identity.rs BranchName through GitBranch::Named rather than converting to unrestricted String. Distinguish the grouping key from the current repository verdict. git_status_discovery can assign Outside to an unreadable cwd, and refresh may reread a previously outside path after a repository appeared. Avoid treating the key as proof of absence. Keep periodic rediscovery and checkout grouping. The generic worker has a sensible boundary with the server.

Related diagnostic loss in runner.rs run_git_with_program_and_clock turns ChildEnd::Exhausted into Spawn(WouldBlock) and Overflowed into Process(InvalidData). GitIoError in lib.rs retains only kind and errno, so even the explanatory text can disappear on conversion. Keep capacity and output-limit variants through GitCommandError and GitReadError. Test distinct deduplication for a full budget, failed exec and oversized output. parse_git_ahead_behind_output also accepts stray trailing fields, a small mismatch with InvalidOutput.

## AGT-072 - Child output streams are told apart by position

**Design hunt, agents-host.**

*Supervised output loses stream identity. High confidence*

shepr-platform/src/supervised.rs SupervisedRun has extra_pipes and a Vec<StreamSpec> with Extra(usize). validate_streams proves the indexes, uniqueness and count dynamically. ChildReport returns an unlabelled vector. shepr-git/src/runner.rs consumes stdout then stderr by position, shepr-server/src/claude.rs helper takes first(), and shepr-usage/src/agy.rs and agy/desktop.rs index reports. Reordering a valid request can silently swap data and diagnostics. No current swap found.

Use named optional stdout and stderr specs and an ordered collection of extra specs whose length defines the pipes. Return the same named shape including partial reports on deadline. Encapsulate complete capture versus usable prefix in StreamReport methods. Keep the deadline, child budget, process-group teardown and reaper here. Consumers still decide which partial evidence is useful.

## AGT-073 - A failed publication can leave a visible file

**Design hunt, agents-host.**

*Publication can report failure with a visible target. High confidence on the error path*

shepr-platform/src/publish_file.rs PublishOptions permits ReplaceExisting with DirectoryOrWithdraw, rejected at prepare_at. prepare_private already knows which durability belongs to each publication mode. More importantly commit_with_directory_sync calls cleanup(target) after a failed directory sync for an exclusive create. cleanup only logs an unlink error. The caller gets the same original Err whether withdrawal succeeded or the newly linked target remains visible. Published::NotDurable already represents a kept replacement. Staging cleanup from Drop and deliberate withdrawal have different information requirements.

Encode valid combinations as replace or exclusive create with their allowed sync policies. Separate best-effort staging cleanup from withdrawal. Return a typed possibly published result with both errors if withdrawal fails. Test with injected sync and unlink failures. Keep shepr-integration/src/atomic_replace.rs on its file-only policy with separate metadata handling. I did not reproduce filesystem failure or determine which operators have encountered it.

# How each report spells its paths

**Defect hunt, agents-host.**

Static review only. I read the supplied brief, the relevant contracts, source and test fixtures. I did not build, run tests, start agents, inspect live screens or contact services. Examples below are source traces and proposed regression cases. Paths under a crate start at its src directory. I excluded drive project resolution.

**Hygiene hunt, agents-host.**

Static inspection only. I followed consumers outside the seven crates, excluding drive project resolution. Paths like integration/env.rs mean crates/shepr-integration/src/env.rs. Confidence is high in the code paths and comparisons below. Conditional consequences are predictions from those paths. I did not run builds, tests, agents, Git probes or host experiments, inspect installed configs, verify external tool versions or consult other reports. There is no evidence here that a particular host has experienced a failure.

**Design hunt, agents-host.**

I would start with process recognition, hook ordering and registration. They can change which agent appears to own a pane, which conversation survives a restart and whether a broken integration is silently skipped. The largest structural payoff is to keep evidence intact from the Linux probe through arbitration, and to let one description of an integration drive installation, inspection and reporting.

This is a static review. Paths below start at crates/ unless stated otherwise. High confidence means I could follow the relevant branches in the source. Medium means the consequence depends on timing, an external program or an unresolved policy choice. I did not build, run tests, inspect live processes or user files, consult upstream, or check the drive project resolver. I sampled tests, defaults, manifests and generated assets. I did not validate individual screen patterns against captures or audit every Linux syscall. Suggested tests are prospective.

**Hygiene hunt, master-server.**

Static review only. I read the production scope, checked relevant tests, documentation and build rules, and followed contracts across the CLI, config, paths, usage, transport and client boundaries. No builds, test runs, live requests, real credentials, host inspections or external tool checks. Below, bare filenames refer to crates/shepr-server/src/app/master/. Server paths are relative to crates/shepr-server/src/. Schema means crates/shepr-api/src/schema/master.rs. Each item gives the evidence and a way to keep the fix in place. Confidence is high for code paths and literal comparisons. Where consequences depend on timing, installed tools or data, I call that out. The order follows the flow of work.

**Design hunt, master-server.**

I would change two boundaries first. Give Master and its sibling drive process a typed private request and reply, including the pinned routes. Then make the worker own a turn state machine whose outputs are durable transitions and specific jobs. The current design uses the public transcript as a model language, an execution plan, an evidence store, a presentation format and a recovery protocol. Several real differences in behavior follow from that choice.

Paths below are relative to crates/shepr-server/src/app/master/ unless qualified. "Schema" means crates/shepr-api/src/schema/master.rs. Confidence is high for code paths and differences described below. I call out inferences about runtime effects separately. I read production code, selected tests and related consumers and producers. I did no builds, executions, fault injection, live provider or fleet checks. I have no evidence about the owner's actual routing, registry contents or external tool versions.

**Design hunt, panes-persist.**

Source review only. Paths below start at crates/, usually at the named crate's src/. I traced production paths and read selected tests, including the local serde_json decoder for the locked version. I did not run the code, reproduce races, or test real agents, filesystems or logind. Confidence refers to the code path. I call out where reachability or the intended policy is less certain.

**Defect hunt, tui-shell.**

Static review only. Paths beginning with shell/ and client_loop/ are under
crates/shepr-client/src/. I traced the relevant producer and consumer code
and read test cases. I did not build, run tests, start a client, measure
timing or exercise a real terminal, display server or SSH connection.
Confidence describes the code path, not how often the condition occurs.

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

**Hygiene hunt, voice.**

Static review only. I traced desktop capture, recognition, settings, actions, correction and delivery, including the shared boundaries with Master, pane input and web. I read the voice reference and installer, relevant manual sections, repository rules and existing checks. I did not run builds, tests, the installer, hardware, a window, models or servers. I did not inspect local model data, the external roest implementation, real agent screens or deployment environments. I sampled tests and the generated dictionary rather than auditing the corpus or licenses. No live failures are claimed.

Paths below are relative to crates unless otherwise specified. V means shepr-voice/src, G means shepr-gui/src/voice, S means shepr-server/src/server, N means S/headless/names.rs and its names/ directory, P means shepr-protocol/src/names.rs. Confidence is high for code and literal comparisons. "Risk" marks an inferred outcome dependent on scheduling, input or host conditions, with medium confidence unless stated otherwise. Each item includes a way to enforce the change.

**Defect hunt, web-chat.**

Static review only. I read the web service and embedded client, shared chat
parser, relevant user and implementation contracts, and the browser scenarios.
I followed the wire types into the client observer, pane input, drive reports,
Master page and command handling, native renderer and voice session boundary.
I did not run a build, test, browser, service, microphone or model, or contact
another host. The sequences below are deductions from the code. Paths like
assets/app.js and fleet.rs are relative to crates/shepr-web/src.

**Defect hunt, window.**

Static review only. I did not build, run tests, start a window, contact a server or exercise a compositor. The examples below are traces through the code, not observations from live runs. Paths are relative to crates/shepr-gui/src unless qualified. Confidence is high unless noted.

# What the hunters would keep, and what they did not check

**Defect hunt, agents-host.**

I found no separate confirmed defect in the agent source allowlist, resume argv construction, fleet filtering, sidebar rule precedence, or clipboard helper routing. I did not validate external agent versions, real hook event ordering, live filesystem races, every bundled manifest or every platform helper. The highest consequence cases to verify first are relaunch order, foreground authorization and preservation of user hook commands.

**Hygiene hunt, agents-host.**

The existing dependency rules keep installation out of clients and manifests out of arbitration. The environment, clock, limits and structured logging rules cover many Rust spellings. They do not prove equivalent shell, JS and Python behavior, catch every inline numeric literal or establish how a host actually installed an executable. The highest leverage checks here are shared input/output fixtures at those language boundaries, typed snapshots and fallible constructors at the Rust boundaries, and fault injection around IO and publication. I found no additional issue in the inspected Unix socket pathname limit and its standard-library parity test, the isolated sidebar rule finite-number checks, or the generated asset freshness mechanism itself. This was a source review, not an exhaustive execution or a proof of all transition interleavings.

**Design hunt, agents-host.**

The highest-value existing types are AgentSource and ReportOrigin for exact bundled identity, PersistedAgentSession for pairing an accepted reference with its owner, ReportedSessionStart for separating unknown from omitted, and HookOutcome for separating admission from visible change. Keep the success reply for fire-and-forget hooks distinct from the diagnostic admission result. A second wire validation at the reducer boundary is legitimate.

In core, SplitRatio, SplitPath, BoundedGridSize, ScrollbackBudget and HistoryLines already put geometry and budget policy behind operations. I found no competing allocator or split extent policy. Sidebar rule conversion in shepr-config/src/sidebar/rules.rs is a useful model for turning loose input into one Condition. Fleet filtering belongs in validate_client before connectors are built. In platform, preserve the distinction between unreachable and stale in ipc.rs, the owned socket identity and the stronger namespace evidence for runtime cleanup. These boundaries do more to constrain callers than a blanket split by file size would.
