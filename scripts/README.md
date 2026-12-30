# scripts/

The roster, and what each file's standing is.

This table makes each script's role discoverable. An unwired check reads as
coverage and is not; an unlisted manual tool is hard to find.
`check_scripts_roster.py` (wired at `pre-clippy`) refuses if a file in this
directory has no row below, or a row names a file that is not here, or a row
declared `gate` is not run by a `[[script_check]]` in `brokkr.toml` (and the
reverse).

Three standings:

- **gate** - run by `brokkr check` as a `[[script_check]]`. Changing it changes
  what the gate refuses.
- **tool** - run by hand, deliberately. It has a stated job and no gate wants it.
- **diagnostic** - run by hand while investigating one specific question.

| script | standing | what it is |
|---|---|---|
| `_brokkr_config.py` | gate | shared module: `repository_sources()`, the one definition of "a file this repository authored", and `workspace_member_manifests()`, the root package plus the globbed members |
| `check_agent_asset_tests.py` | gate | the `agent-asset-tests` check: runs each bun test file beside the integration assets in its own process, isolating module mocks, and passes only on a clean run with passing tests, no failure and every test file run |
| `check_dead_test_helpers.py` | gate | the `dead-test-helpers` check: every helper in test-only code (test-cfg items, modules loaded only for tests, dev-only crates) is named by live code its visibility reaches, outside its own body and other dead helpers; rustc misses the `pub` ones it counts as exported API and whatever only they call. It reuses `check_skip_after_scopes.py`'s test-only cfg judgement |
| `check_cited_paths.py` | gate | the `cited-paths` check: every backticked repository path in a comment or durable document names a file in the tree |
| `check_structured_logs.py` | gate | the `structured-logs` check: every info, warn and error event goes through `shepr_platform::structured_log!`, which supplies its event, subsystem and outcome; a direct level macro (qualified, imported, multi-line or nested in another macro) or an `event!` at one of those levels is refused, comments and literals are ignored, and debug and trace are outside its scope; it also holds every `structured_log!` call to the closed subsystem list in the script and refuses a failure field keyed anything but `error` (`err`, `failure`, `reason` and the like), while the macro's `Outcome` type holds the outcomes |
| `check_scripts_roster.py` | gate | the `scripts-roster` check: this table against this directory |
| `check_skip_after_scopes.py` | gate | the `skip-after-scopes` check: every textlint `skip_after` rule re-applied to the production items below a file's first test cfg, which the line-based exemption releases; and that shape itself refused, so a file in a skip_after rule's scope holds no production code below its first `#[cfg(test)]` |
| `check_textlint_excludes.py` | gate | the `textlint-excludes` check: every resolved exclusion names an existing path or matches files, and every clippy escape exception still contains an escape |
| `check_manifest_comments.py` | gate | the `manifest-comments` check: detection manifests exempt TOML strings and quoted screen examples; their comments and keys are checked for gremlins |
| `check_textlint_regions.py` | gate | the `textlint-regions` check: refuses a `region = "code"` textlint whose pattern contains a double quote, since that region masks string literals quotes included and the rule can never match |
| `test_tree.py` | gate | empties this workspace's target/t (.local/test-scratch if target is a symlink) before tests, refusing while a test process holds scratch. No cleanup after tests or in tmploop or brokkr test |
| `check_tree_debris.py` | gate | the `tree-debris` check: every `crates/*/` root holds only `Cargo.toml`, `README.md`, `build.rs`, `src`, `tests`, `benches` and `examples`; an untracked file inside a crate's sources carries an extension those sources already use; and every workspace-root entry is tracked or gitignored |
| `check_workspace_dependencies.py` | gate | the `workspace-dependencies` check: every name the root `[workspace.dependencies]` pins is taken with `workspace = true` and no restated version or path, and an external dependency two members share is pinned there |
| `check_seal_paths.py` | gate | the `seal-paths` check: every `clippy.toml` seal is a path with a reason, the root `clippy.toml` is the only one, and both `disallowed_*` lints are denied (clippy itself refuses a path that no longer resolves) |
| `regenerate_bundled_assets.py` | tool | regenerates committed integration assets after a successful read-only generator test; test filters alone never write assets |
| `notes_drop.py` | tool | removes whole findings entries by ID from a notes document, or with `--bullet` single top-level bullets by the start of their first line (each prefix must match exactly one bullet) |
| `web.py` | tool | isolated Playwright browser sessions with a private shepr server, see [instructions](web/README.md) |
| `window.py` | tool | isolated interactive GUI instances and scenarios, builds four debug programs together with `brokkr run window-build` on a cache miss, see [instructions](window/README.md) |
| `preview_gui.py` | tool | shares the window build cache, private Bash and Nano captures on Xvfb, --input for private Gnome Wayland locally or --plantasjen over SSH |
| `preview_gui.js` | tool | Gnome Shell extension for the disposable preview home only |
| `bench_gui.py` | tool | measures the dev window and server on a private Xvfb display |
| `upstream_watch.py` | tool | reports what upstream herdr changed in its watched paths since the recorded baseline, mapped to our files, to spot fixes worth taking; `--advance` moves the baseline, `--fork-point` checks it |
| `upstream_baseline.txt` | tool | data for `upstream_watch.py`: the upstream herdr commit shepr has caught up to |
| `codex_calls.py` | diagnostic | samples stored codex transcripts and prints totals and masked shapes of their tool calls, never quoted text, to design how the window sums them up |
| `compare_tests.py` | diagnostic | test functions under the given paths in HEAD against the working tree: tests gone or new by name, and tests whose count of assertion-like calls or whose body changed, to check that moved tests kept their strength |
| `narrow_visibility.py` | diagnostic | narrows `pub(crate)` and `pub(in crate::shell)` items of shepr-client one at a time, keeping each change only if `brokkr clippy -p shepr-client` stays clean; `--force` tries every declaration, not just those whose name no other module mentions (slow: one lint run per try) |
| `fix_unwraps.py` | tool | one-off: replaced `.unwrap()` in test code for clippy's `unwrap_used` |
| `replace_literal.py` | tool | replaces every occurrence of a literal string in the named files, for mechanical renames without `sed` |
| `drop_rust_items.py` | tool | removes named top-level `fn` items, with their attributes and doc comments, from a Rust file, for deleting whole tests and helpers |
