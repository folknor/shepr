# Defect hunt - agents-host

Static review only. I read the supplied brief, the relevant contracts, source and test fixtures. I did not build, run tests, start agents, inspect live screens or contact services. Examples below are source traces and proposed regression cases. Paths under a crate start at its src directory. I excluded drive project resolution.

## 1. An older startup can replace the relaunch waiting for process evidence

High confidence. This can save the wrong conversation for Resume.

The Claude policy in shepr-agent/lib.rs says a nested startup cannot replace the live session, and that an early relaunch startup survives until the detector confirms exit and presence. In shepr-detect/ownership/hooks.rs, admit_session_start drops replacement_start for the same source before transition_start even validates the incoming report. In ownership/source/start.rs, refuse_replaced_session_start checks the last committed source sequence. Parking the relaunch never advances that sequence.

Take a live Claude A with sequence 5. A nested startup B gets sequence 10 and is delayed. The real relaunch C with sequence 11 arrives first, while the detector still sees A. It is parked. Now deliver B before the process probe. This erases C, and 10 still passes against 5. The timely exit and presence in ownership/source/detection.rs now promote B. Even a report too old to pass against 5 can erase C before being rejected. No backwards clock step is involved.

Reverse delivery in a_later_start_from_the_source_supersedes_a_held_one in ownership/tests.rs while keeping receipt times increasing. Also try a rejected older start between parking and exit. Keep pending ordering evidence with the source and validate supersession before mutating it. Binding starts to a process incarnation would also resolve the separate ambiguity when unrelated startups occur within the same window.

## 2. An exited process still qualifies as the foreground agent

High confidence in the classification, conditional downstream impact.

shepr-platform/process.rs defines zombies and dead processes as finished. proc_tree.rs checks this in process_facts and is_background_of. Both foreground_group_leader_job and live_process_group_member instead accept a matching process group and only suppress the argv read. The result still has the old comm. shepr-detect/lib.rs process_identity recognizes a comm such as codex by itself. shepr-mux/pane/process_probe.rs takes a recognized leader without consulting the other members.

An unreaped group leader can remain visible while another pipeline member runs in the foreground group. The dead leader can keep winning identification. This also reaches shepr-server/server/pane_input.rs foreground_agent, which supplies the live check for interrupt and dictation. With a surviving prompt or interrupt hint, the server can authorize a key when the identified agent has already exited. The final revision check in shepr-mux/pane/runtime/input.rs only proves the screen did not change. I did not measure how long shells leave this window open.

Exclude finished processes from both foreground paths before building a ForegroundProcess. Test a finished recognized leader with a live unrelated member and a finished recognized nonleader.

## 3. A shell wrapper can retain agent identity after the agent exits

High confidence. This needs no zombie or PID reuse.

In shepr-detect/lib.rs shell_command_agent takes the first whitespace-delimited word of a shell command. For a foreground shell running `sh -c 'codex --version && sleep 60'`, the word is codex for the entire minute. The shell must stay to evaluate the conditional. Its argv does not change when the version command exits. The same applies to an interactive agent followed by another command. The leader shortcut in shepr-mux/pane/process_probe.rs then never inspects the live child. A second, different agent can run under the first one's identity.

The claim at issue is recognizing the agent currently running in the foreground and releasing it on exit. The wrapper's command text is useful for discovery but does not establish current presence. Prefer the living agent child and use its incarnation for ownership. Keep shell command guesses out of the live input authorization path. I did not verify shell-specific process group behavior in a PTY.

## 4. Empty argv fields change what the detector thinks was executed

High confidence. shepr-platform/proc_tree.rs parse_process_argv filters out every empty slice of the NUL-delimited command line. Empty arguments occupy positions. For example, an ordinary process with empty argv[0] and argv[1] equal to claude is presented with claude as its executable. A shell with arguments `sh -c '' codex` is presented as `sh -c codex`. The latter case is short lived, but demonstrates the same shift inside a wrapper. shepr-detect/lib.rs argv0_agent and shell_agent_from_runtime_argv both rely on these positions.

Remove only the terminal delimiter. The existing all-empty refusal can remain. Add cases with an empty first argument and an empty option value.

## 5. A blocking path lookup runs on the server event loop

High confidence in the call path. A stall depends on filesystem availability.

shepr-detect/lib.rs documents identify_agent_in_job as blocking. For an unrecognized path-shaped argv[0] such as /mnt/tools/editor it falls through to resolved_agent_from_path_token and std::fs::canonicalize. A relative script path can also enter the process's working directory through /proc. This is especially relevant when an agent has just handed the terminal to another program.

shepr-server/server/headless.rs and server/headless/endpoint_requests.rs call server/pane_input.rs dictate or interrupt synchronously. Their foreground_agent calls that blocking recognizer directly. A stale mount can therefore stop the server from servicing other panes and clients during the very check intended to refuse a changed target. The mux explicitly keeps filesystem probes off this loop in pane/process_probe.rs.

Use a bounded asynchronous probe with a final check of the original target and revision, or a conservative fast path that requires no filesystem resolution and refuses uncertain authorization. The ordinary background detector can still resolve aliases.

## 6. A blank second row is insufficient evidence of an empty Codex composer

High confidence in the predicate, medium confidence in live reachability. I did not inspect a Codex capture.

In shepr-detect/manifest.rs agent_prompt_row for Codex rejects a nonblank line immediately below the marker. It ignores subsequent lines except for a few response markers. Consider the rows below, with U+203A standing for the actual marker.

    U+203A <space>
    <blank>
      existing draft text
    <blank>
      model

With the cursor at column 2 on the first line, current_codex_prompt_start accepts the marker and nth(1) is blank. shepr-vt/read.rs blank_or_faint_cursor_row checks only that first row. In shepr-server/server/pane_input.rs dictate, an idle owner, matching foreground and no detected blocker now suffice for Enter. A multiline draft with two leading newlines and the cursor moved to its start can meet these checks if rendered this way. This conflicts with docs/drive.md requiring paste only for existing text or an uncertain prompt.

Extend dictation_requires_the_current_prompt_geometry with a blank continuation followed by text. Verify the composer boundary against a real capture before changing detection. A footer can also follow blank rows, so rejecting every later nonblank row would reject the existing positive fixture.

## 7. Legacy hook recognition can delete a user command

High confidence. The JSON editor promises to touch only shepr entries. In shepr-integration/json_edit.rs is_managed_hook_command checks the start and end of a string without checking that the middle is a single quoted pathname. For Claude, a user command such as

    sh '/home/me/preflight.sh' && sh '/home/me/hooks/shepr-agent-state.sh' session

passes the initial `sh '` check, the filename and action suffix, and the slash check. The installer never generated this compound command. remove_managed_hook_commands removes the whole command including preflight. The verification baseline in install_json is decoded after removal, so verify_updated cannot detect that loss. A relative same-basename script also passes the purported absolute registration check.

Recognize the exact legacy serialization including its quoting and absolute path constraints. Preserve ambiguous entries. Test compound commands alongside paths containing literal apostrophes.

## 8. A duplicate nested hook survives every repair

High confidence. In shepr-integration/json_edit.rs canonical_entry_matches treats an expected array as a subset. Put two identical managed commands inside one otherwise canonical Claude SessionStart group. remove_managed_hook_commands finds the expected group, consumes it from the expected list and continues without scanning the other command in that group. Both survive. In registry.rs json_hook_commands_registered collects every managed command and compares sorted lists with multiplicity. The file remains out of date after every install. A stale command beside a current one has the same problem, including older inline Claude Stop commands.

Reconcile managed commands individually within each group, preserving user siblings. Use the same comparison for status and edits. Check that one pass produces one current registration and the second is byte-identical.

## 9. Pi and OMP can share the directory the installer refuses to share

High confidence. shepr-integration/tests.rs install_omp_refuses_a_config_directory_shared_with_pi covers equal path strings. targets.rs install compares PathBuf values. With the usual .pi/agent present and .omp/agent a symlink to it, env.rs returns two different spellings of the same extensions directory. Both installs succeed and deposit shepr-agent-state.ts and shepr-omp-agent-state.ts together. Both are directory-loaded integrations with different source identities. I did not exercise the loaders.

Check filesystem identity of existing extension directories and of the agent parents when extensions has yet to be created. Cover an alias at either level. Also, omp_config_root strips exactly one slash from `~//work` by removing the `~/` prefix. Joining the remaining /work discards HOME. The shared shepr-core/pathutil.rs tilde helper already handles repeated slashes correctly.

## 10. Kimi status never converges without a final newline

High confidence. In shepr-integration/config_edit.rs build_kimi_config_with_timeout deliberately removes the generated trailing newline when replacing a marked block ending at EOF without one. kimi_config_block_with_timeout_is_current compares the captured block to kimi_integration_block, which always ends with a newline. It normalizes CRLF only. Remove the last LF from a current file. Status fails, install preserves those bytes, and status fails again. Compare with the same end-of-file convention used by the writer.

There is a separate data preservation issue in the same parser. Place the two exact KIMI_CONFIG_BLOCK markers from lib.rs on lines inside a TOML multiline literal string, with prose between them. remove_kimi_config_block and the replacement scan both use trimmed lines without TOML context. The installer replaces that prose with hook definitions inside the string. The resulting TOML still parses and the status scan can call it current even though there are no hook tables. Recognize markers only at comment positions and verify the decoded hooks. High confidence in the parser behavior, unusual input.

## 11. Installation can create a config too large for the next launch to read

High confidence. shepr-integration/file_ops.rs read_config_bytes accepts exactly 8 MiB. Use a valid empty Claude settings object padded to this size with JSON whitespace. targets.rs ConfigEdit::prepare adds the registrations, including the inline Python Stop hook, while json_edit.rs preserves trailing whitespace. config_file.rs write_config_for_update checks the old snapshot and publishes the larger result without checking its size. Subsequent reads, including update snapshots, reject it. The next launch cannot repair or upgrade the hooks. Validate the generated size while preparing edits, before asset publication, and test the boundary with a growing edit.

## 12. Git discovery and status disagree about valid HEAD representations

High confidence. shepr-git/discovery.rs validate_git_head explicitly accepts a symlink to refs/heads/main and a regular file with `ref:` followed by variable ASCII whitespace. status.rs read_head_identity_from_files follows a symlink, reads the branch OID and classifies it as detached. It also requires the literal prefix `ref: `, so a tab after the colon falls through to invalid OID. Both lose the branch and upstream information promised in docs/config.md. Use one symbolic HEAD parser for discovery and status, including the link target. Test the same checkout under each spelling.

The gitfile path has a related independent error. discovery.rs locate_git_dir trims both ends of the entire file and then of the path. A gitfile pointing at a directory named `metadata ` with a final literal space selects `metadata` instead. It can therefore select a different checkout or report an unreadable one. The nearby commondir reader and its whitespace test already distinguish line endings from pathname bytes.

## 13. Unicode whitespace changes Git ref identity

High confidence. shepr-git/identity.rs FullRefName admits U+00A0 in branch names. status.rs trims HEAD with Unicode trim, so a branch ending in U+00A0 is looked up as its shorter sibling. discovery.rs read_ref_oid_for_full_ref splits packed-refs on Unicode whitespace. An internal U+00A0 in a name such as feature<U+00A0>one breaks the name into two fields and the exact ref disappears after packing. A trailing U+00A0 can instead make a different ref match. This affects the branch and ahead/behind tokens. Preserve the ref bytes after removing only format delimiters. Compare loose and packed results with both sibling names present.

## 14. Window validation accepts a shortcut the GUI cannot produce

High confidence. docs/config.md applies the same modifier syntax including Hyper to both tables. shepr-config/keybinds.rs parses Hyper and keybinds/window.rs accepts it, so `[window_keys]` with `reset_layout = "hyper+l"` replaces the working default. shepr-gui/input.rs modifiers emits only Control, Shift, Alt and Super. shepr-term/key/mod.rs KeyChord matching preserves Hyper in the canonical identity. No keystroke through that converter can invoke this binding, including the recovery action needed when Lua fails. Reject unsupported modifiers in the window table or carry them through the input path. The TUI has a separate input path.

## Smaller contract discrepancies

- High confidence. shepr-core/layout.rs TileLayout::resize_pane says positive delta grows the pane. In a two-column layout, resizing the left pane left uses the right divider and reduces its ratio. resize_outer_edges_shrink_focused_pane explicitly expects this. Describe directional divider movement and the opposite-edge fallback in the API comment. The test supports keeping the behavior.
- High confidence. docs/clipboard.md says successful pane dictation never presses Enter. docs/drive.md and shepr-mux/pane/runtime/input.rs try_send_dictation explicitly allow it. This affects whether the owner expects a chance to review text. docs/config.md also lists toggle_speech and toggle_speech_master twice.
- High confidence. docs/config.md says uppercase letters denote Shift after allowing non-ASCII characters. shepr-config/keybinds.rs parse_key_chord and shepr-term/key/mod.rs CanonicalKey apply that rule only to ASCII. For example U+00C5 and Shift plus U+00E5 are distinct bindings. Document the ASCII restriction.

## Coverage limits

I found no separate confirmed defect in the agent source allowlist, resume argv construction, fleet filtering, sidebar rule precedence, or clipboard helper routing. I did not validate external agent versions, real hook event ordering, live filesystem races, every bundled manifest or every platform helper. The highest consequence cases to verify first are relaunch order, foreground authorization and preservation of user hook commands.
