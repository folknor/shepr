use std::path::{Path, PathBuf};

use super::env::CommandDirectory;
use shepr_agent::IntegrationTarget as Target;
use shepr_core::env::ConfigRoot;
use shepr_core::shell_quote;

/// Both the status line and the event hooks select on the executing host.
/// Check HOME only for a default or tilde. Never reinterpret a relative HOME
/// as a second tilde override. Run inside a subshell for silent status probes.
pub(super) fn config_setup(root: ConfigRoot) -> String {
    let variable = root.variable().name();
    let fallback = root.fallback();
    let missing = if root.empty_is_unset() {
        format!(r#"[ -z "${{{variable}-}}" ]"#)
    } else {
        format!(r#"[ -z "${{{variable}+x}}" ]"#)
    };
    format!(
        r#"if {missing}; then hook_dir="~/{fallback}"; else hook_dir="${variable}"; fi
case "$hook_dir" in
    *[[:space:]]) exit 1 ;;
    /*) ;;
    "~"|"~/"*) case "${{HOME-}}" in
        *[[:space:]]) exit 1 ;;
        /*) hook_dir="$HOME${{hook_dir#\~}}" ;;
        *) exit 1 ;;
    esac ;;
    *) exit 1 ;;
esac"#
    )
}

impl CommandDirectory {
    fn default_under_home(&self) -> PathBuf {
        let root = PathBuf::from(self.fallback);
        if self.target == Target::Devin {
            root.join("devin")
        } else {
            root
        }
    }

    fn directory_setup(&self) -> String {
        let fallback = format!("$HOME/{}", self.fallback);
        let root = match self.variable {
            Some(variable) => format!("${{{}:-{fallback}}}", variable.name()),
            None => fallback,
        };
        let suffix = if self.target == Target::Devin {
            "/devin"
        } else {
            ""
        };
        format!("hook_dir=\"{root}{suffix}\"")
    }
}

/// Build a command that resolves the hook under this host's agent config
/// directory. A config shared by several hosts therefore points at each
/// host's locally installed asset.
///
/// The command is a POSIX shell script, so it relies on the agent handing it to
/// a shell rather than splitting and executing it. Claude Code and Kimi run hook
/// commands with `sh -c`, and Codex with `$SHELL -lc`, which in a shepr pane is
/// the pane shell config holds to the POSIX family; the other agents document
/// their hooks as shell commands.
pub(super) fn directory_command(directory: &CommandDirectory, action: Option<&str>) -> String {
    if let Some(root) = directory.config_root() {
        let setup = config_setup(root);
        return execute_hook(directory, action, &setup);
    }
    // XDG paths are absolute already. Only agent overrides expand tilde.
    let expand = r#"case "$hook_dir" in "~") hook_dir="$HOME" ;; "~/"*) hook_dir="$HOME/${hook_dir#\~/}" ;; esac"#;
    let check = r#"case "$hook_dir" in /*) ;; *) exit 1 ;; esac"#;
    let setup = if directory.target == Target::Devin {
        check.to_owned()
    } else {
        format!("{expand}; {check}")
    };
    // An unset HOME must not turn the fallback into a path under /.
    let prefix = format!("{}; {setup}", directory.directory_setup()).replace("$HOME", "${HOME:?}");
    execute_hook(directory, action, &prefix)
}

/// Concrete registrations name a known command target. Dynamic registrations
/// validate the directory when reading the event policy.
pub(crate) fn hook_command(target: Target, action: Option<&str>) -> String {
    let directory = CommandDirectory::new(target).expect("command registration");
    directory_command(&directory, action)
}

/// Runs the reporter, after a setup that left its directory in `hook_dir`.
const RUN_REPORTER: &str = "; exec sh \"$hook_dir/";

fn execute_hook(directory: &CommandDirectory, action: Option<&str>, setup: &str) -> String {
    let relative_path = super::registry::primary_asset_path(directory.target).join("/");
    let mut command = format!(r#"{setup}{RUN_REPORTER}{relative_path}""#);
    if let Some(action) = action {
        command.push(' ');
        command.push_str(&shell_quote::quote(action));
    }
    command
}

/// Whether a shepr build wrote `command` to register `target`'s reporter.
///
/// The text of a registration changes between builds: the directory setup, the
/// reporter's file name and all of the embedded drive code have. An installer
/// that knows only its own text adds a second live hook beside the older one,
/// and there is no uninstall command to clear it. So the proof is what the
/// command does, never its exact text. It is one of:
///
/// - a shell text that only selects `hook_dir` and then runs this target's
///   reporter there, with at most an action word
/// - `sh` with the quoted absolute path of this target's reporter under the
///   agent's default directory, which installers wrote before commands
///   resolved the directory themselves
/// - the drive marker on a single `exec` whose arguments are quoted words
///
/// Anything more in the command is the user's, and then the whole command is
/// left alone. A change to the generated text has to stay within these forms
/// or add one; older installs must keep matching.
pub(super) fn is_own_command(target: Target, command: &str) -> bool {
    if let Some(drive) = command.strip_prefix(super::CLAUDE_DRIVE_MARKER) {
        return target == Target::Claude
            && drive
                .strip_prefix("exec ")
                .is_some_and(|arguments| quoted_words(arguments).is_some());
    }
    let Ok(directory) = CommandDirectory::new(target) else {
        return false;
    };
    let current: PathBuf = super::registry::primary_asset_path(target).iter().collect();
    // Every shell reporter once had the basename that only Claude's keeps.
    let scripts = [
        current.with_file_name(super::CLAUDE_HOOK_INSTALL_NAME),
        current,
    ];
    if let Some((setup, run)) = command.rsplit_once(RUN_REPORTER) {
        return run.split_once('"').is_some_and(|(script, action)| {
            scripts.iter().any(|own| own == Path::new(script))
                && (action.is_empty()
                    || action
                        .strip_prefix(' ')
                        .is_some_and(shell_quote::is_plain_word))
                && only_selects_directory(setup)
        });
    }
    if !command.starts_with("sh '") {
        return false;
    }
    let Some(words) = quoted_words(command) else {
        return false;
    };
    let ([_, path] | [_, path, _]) = words.as_slice() else {
        return false;
    };
    let path = Path::new(path);
    path.is_absolute()
        && scripts
            .iter()
            .any(|own| path.ends_with(directory.default_under_home().join(own)))
}

/// Whether a shell text does nothing but test values and assign `hook_dir`.
fn only_selects_directory(setup: &str) -> bool {
    let mut code = String::new();
    let mut quoted = false;
    for part in setup.split('"') {
        if !quoted {
            code.push_str(part);
        } else if part.contains("$(") || part.contains('`') {
            return false;
        }
        quoted = !quoted;
    }
    // Each part toggles, so an unclosed quote leaves this false.
    quoted
        && code.contains("hook_dir=")
        && code
            .split(|ch: char| ch.is_whitespace() || matches!(ch, ';' | '|' | ')'))
            .filter(|word| !word.is_empty())
            .all(|word| {
                matches!(
                    word,
                    "hook_dir="
                        | "if"
                        | "then"
                        | "else"
                        | "fi"
                        | "case"
                        | "in"
                        | "esac"
                        | "exit"
                        | "1"
                        | "["
                        | "-z"
                        | "]"
                        | "/*"
                        | "*"
                        | "*[[:space:]]"
                )
            })
}

/// The words of a command spelled only as `shell_quote` spells them. Any
/// operator, expansion or comment outside single quotes is `None`.
fn quoted_words(command: &str) -> Option<Vec<String>> {
    let mut words = vec![String::new()];
    let mut chars = command.chars();
    while let Some(ch) = chars.next() {
        if ch == ' ' {
            words.push(String::new());
            continue;
        }
        let word = words.last_mut()?;
        match ch {
            '\'' => loop {
                match chars.next()? {
                    '\'' => break,
                    literal => word.push(literal),
                }
            },
            '\\' => word.push(chars.next().filter(|escaped| *escaped == '\'')?),
            '=' => word.push(ch),
            _ if shell_quote::is_plain_word(ch.encode_utf8(&mut [0; 4])) => word.push(ch),
            _ => return None,
        }
    }
    Some(words)
}

#[cfg(test)]
mod tests {
    use shepr_agent::IntegrationTarget;

    use super::hook_command;
    use crate::env::AgentIntegrationPaths;
    use shepr_core::env::EnvVar;

    /// Targets whose registration holds a command; the others are loaded from
    /// a directory or by their own config and never build one.
    fn command_targets() -> impl Iterator<Item = IntegrationTarget> {
        IntegrationTarget::all().filter(|target| !crate::events::hook_events(*target).is_empty())
    }

    #[test]
    fn targets_without_a_registered_command_have_no_hook_events() {
        for target in [
            IntegrationTarget::Pi,
            IntegrationTarget::Omp,
            IntegrationTarget::Opencode,
            IntegrationTarget::Kilo,
        ] {
            assert!(super::CommandDirectory::new(target).is_err());
            assert!(crate::events::hook_events(target).is_empty(), "{target:?}");
        }
    }

    /// Runs each registered command as an agent that hands it to a POSIX shell
    /// does (`sh -c`), against a stand-in hook that prints how it was reached.
    /// The command must resolve the same directory the installer wrote the
    /// asset into (parity with `env.rs`, whatever the override or `~` form)
    /// and pass the action through.
    #[test]
    fn registered_commands_run_under_sh_and_reach_the_installed_hook() {
        let overrides: [Option<&str>; 4] = [None, Some(""), Some("~/shell-parity"), Some("~")];
        for target in command_targets() {
            let override_var = target.agent().descriptor().config_dir_override;
            for xdg_config_home in [false, true] {
                for value in overrides {
                    let env = shepr_test_support::IsolatedEnv::new();
                    if xdg_config_home {
                        env.set(EnvVar::XdgConfigHome, env.path().join("xdg"));
                    }
                    // An absolute override is the one form with no HOME in it.
                    let absolute = env.path().join("absolute-override");
                    let value = match (value, override_var) {
                        (Some(value), Some(variable)) => {
                            env.set(variable, value);
                            Some(value)
                        }
                        (None, Some(variable)) if xdg_config_home => {
                            env.set(variable, &absolute);
                            None
                        }
                        _ => None,
                    };
                    let paths = AgentIntegrationPaths::resolve();
                    if target == IntegrationTarget::Claude && value == Some("") {
                        assert!(paths.directory(target).is_err());
                        continue;
                    }
                    let hook = crate::registry::target_path(&paths, target).expect("hook path");
                    std::fs::create_dir_all(hook.parent().expect("hook parent"))
                        .expect("create hook directory");
                    std::fs::write(&hook, "printf '%s|%s' \"$0\" \"$1\"\n")
                        .expect("write stand-in hook");
                    let action = crate::events::hook_events(target)
                        .iter()
                        .find_map(|event| event.action)
                        .map(crate::events::IntegrationHookAction::as_str);
                    let command = hook_command(target, action);

                    // host-program-ok: the registered command is the subject, run as its agent runs it
                    let output = shepr_test_support::command_in_scratch("sh", "registered-command")
                        .arg("-c")
                        .arg(&command)
                        .output()
                        .expect("run sh");

                    let context =
                        format!("{target:?} override {value:?} xdg {xdg_config_home}: {command}");
                    assert!(output.status.success(), "{context}");
                    assert_eq!(
                        String::from_utf8_lossy(&output.stdout),
                        format!("{}|{}", hook.display(), action.unwrap_or("")),
                        "{context}"
                    );
                }
            }
        }
    }

    #[test]
    fn config_overrides_agree_in_shell_installer_and_process_discovery() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        for target in [IntegrationTarget::Claude, IntegrationTarget::Codex] {
            let directory = super::CommandDirectory::new(target).expect("command");
            let root = directory.config_root().expect("config");
            for value in [
                b"".as_slice(),
                b"relative",
                b"/padded ",
                b" /padded",
                b"~/link",
                b"~/raw\xff",
                b"/link/../raw\xff",
            ] {
                let env = shepr_test_support::IsolatedEnv::new();
                env.set(root.variable(), OsStr::from_bytes(value));
                let home = env.home();
                let selected = root.resolve(Some(value), Some(home.as_os_str().as_bytes()));
                let installed = AgentIntegrationPaths::resolve().directory(target);
                let command = format!(r#"{}; printf %s "$hook_dir""#, super::config_setup(root));
                // host-program-ok: run only the generated directory selection.
                let output = shepr_test_support::command_in_scratch("sh", "config-root")
                    .arg("-c")
                    .arg(command)
                    .output()
                    .expect("run sh");
                match selected {
                    Ok(Some(path)) => {
                        assert_eq!(installed.expect("directory"), path);
                        assert!(output.status.success());
                        assert_eq!(output.stdout, path.as_os_str().as_bytes());
                    }
                    _ => {
                        assert!(installed.is_err());
                        assert_eq!(output.status.code(), Some(1));
                    }
                }
            }
        }
    }

    #[test]
    fn relative_overrides_are_refused_by_installer_and_shell() {
        for target in command_targets() {
            let directory = super::CommandDirectory::new(target).expect("command");
            let Some(variable) = directory.variable else {
                continue;
            };
            let env = shepr_test_support::IsolatedEnv::new();
            env.set(variable, "relative");
            let paths = AgentIntegrationPaths::resolve();
            assert!(crate::registry::target_path(&paths, target).is_err());
            // host-program-ok: run the registration as the agent does
            let status = shepr_test_support::command_in_scratch("sh", "relative-command")
                .arg("-c")
                .arg(hook_command(target, None))
                .status()
                .expect("run sh");
            assert_eq!(status.code(), Some(1));
        }
    }

    /// What this build writes must be recognised by the next one, so a new
    /// shape of command fails here until `is_own_command` knows it.
    #[test]
    fn every_command_this_build_writes_is_recognised() {
        use crate::events::{IntegrationHookAction, hook_events};
        for target in command_targets() {
            for event in hook_events(target) {
                let command = hook_command(target, event.action.map(IntegrationHookAction::as_str));
                assert!(super::is_own_command(target, &command), "{command}");
            }
        }
        for profile in [
            shepr_paths::BuildProfile::Release,
            shepr_paths::BuildProfile::Dev,
        ] {
            let drive = crate::claude_drive_hook(profile);
            let command = drive[0]["hooks"][0]["command"].as_str().expect("command");
            assert!(super::is_own_command(IntegrationTarget::Claude, command));
            assert!(!super::is_own_command(IntegrationTarget::Codex, command));
        }
    }

    /// Texts that earlier builds wrote. They are on the owner's machines.
    #[test]
    fn registrations_of_earlier_builds_are_recognised() {
        for (target, command) in [
            (
                IntegrationTarget::Claude,
                r#"hook_dir="${CLAUDE_CONFIG_DIR:-$HOME/.claude}"; case "$hook_dir" in "~") hook_dir="$HOME" ;; "~/"*) hook_dir="$HOME/${hook_dir#\~/}" ;; esac; exec sh "$hook_dir/hooks/shepr-agent-state.sh" session"#,
            ),
            (
                IntegrationTarget::Codex,
                r#"hook_dir="${CODEX_HOME:-${HOME:?}/.codex}"; case "$hook_dir" in "~") hook_dir="${HOME:?}" ;; "~/"*) hook_dir="${HOME:?}/${hook_dir#\~/}" ;; esac; case "$hook_dir" in /*) ;; *) exit 1 ;; esac; exec sh "$hook_dir/shepr-agent-state.sh" working"#,
            ),
            (
                IntegrationTarget::Devin,
                r#"hook_dir="${XDG_CONFIG_HOME:-${HOME:?}/.config}/devin"; case "$hook_dir" in /*) ;; *) exit 1 ;; esac; exec sh "$hook_dir/shepr-devin-state.sh" session"#,
            ),
            (
                IntegrationTarget::Copilot,
                "sh '/home/it'\\''s/.copilot/hooks/shepr-agent-state.sh'",
            ),
            (
                IntegrationTarget::Devin,
                "sh '/home/other/.config/devin/shepr-agent-state.sh' session",
            ),
            (
                IntegrationTarget::Claude,
                "# shepr:claude-drive\nexec /usr/bin/python3 -I -c 'an older '\\''drive'\\'' script; with | operators\n' release",
            ),
        ] {
            assert!(super::is_own_command(target, command), "{command}");
        }
    }

    #[test]
    fn a_command_that_does_anything_else_is_the_users() {
        let target = IntegrationTarget::Claude;
        let current = hook_command(target, Some("session"));
        for command in [
            format!("{current}; echo keep"),
            format!("echo keep; {current}"),
            format!("preflight && {current}"),
            current.replace("hook_dir=\"$HOME", "hook_dir=\"$(mine)$HOME"),
            current.replace("shepr-agent-state.sh", "mine.sh"),
            "sh '/home/me/.claude/hooks/shepr-agent-state.sh' session && echo keep".to_owned(),
            "sh '/owner/shepr-agent-state.sh' session".to_owned(),
            "sh 'relative/.claude/hooks/shepr-agent-state.sh' session".to_owned(),
            "# shepr:claude-drive\necho keep".to_owned(),
            "# shepr:claude-drive\nexec /usr/bin/python3 -c 'x' release; echo keep".to_owned(),
        ] {
            assert_ne!(command, current, "test precondition");
            assert!(!super::is_own_command(target, &command), "{command}");
        }
    }
}
