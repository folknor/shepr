use std::path::Path;

use super::env::CommandDirectory;
use shepr_agent::IntegrationTarget as Target;
use shepr_core::env::ConfigRoot;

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
    registered_command(directory, action, true)
}

/// Concrete registrations name a known command target. Dynamic registrations
/// validate the directory when reading the event policy.
pub(crate) fn hook_command(target: Target, action: Option<&str>) -> String {
    let directory = CommandDirectory::new(target).expect("command registration");
    directory_command(&directory, action)
}

fn registered_command(
    directory: &CommandDirectory,
    action: Option<&str>,
    validate: bool,
) -> String {
    let target = directory.target;
    // XDG paths are absolute already. Only agent overrides expand tilde.
    let expand = r#"case "$hook_dir" in "~") hook_dir="$HOME" ;; "~/"*) hook_dir="$HOME/${hook_dir#\~/}" ;; esac"#;
    let setup = if validate {
        let check = r#"case "$hook_dir" in /*) ;; *) exit 1 ;; esac"#;
        if target == Target::Devin {
            check.to_owned()
        } else {
            format!("{expand}; {check}")
        }
    } else {
        expand.to_owned()
    };
    let mut prefix = format!("{}; {setup}", directory.directory_setup());
    if validate {
        // An unset HOME must not turn the fallback into a path under /.
        prefix = prefix.replace("$HOME", "${HOME:?}");
    }
    execute_hook(directory, action, &prefix)
}

fn execute_hook(directory: &CommandDirectory, action: Option<&str>, setup: &str) -> String {
    let relative_path = super::registry::primary_asset_path(directory.target).join("/");
    let mut command = format!(r#"{setup}; exec sh "$hook_dir/{relative_path}""#);
    if let Some(action) = action {
        command.push(' ');
        command.push_str(&shepr_core::shell_quote::quote(action));
    }
    command
}

pub(super) fn previous_registration(target: Target, command: &str) -> bool {
    let Ok(directory) = CommandDirectory::new(target) else {
        return false;
    };
    let filename = super::registry::primary_asset_path(target).last().copied();
    target.hook_events().iter().any(|event| {
        let action = event.action.map(shepr_agent::IntegrationHookAction::as_str);
        [false, true].into_iter().any(|validate| {
            let generated = registered_command(&directory, action, validate);
            ((!validate || directory.config_root().is_some()) && generated == command)
                || filename.is_some_and(|name| {
                    name != super::SHELL_HOOK_INSTALL_NAME
                        && generated.replace(name, super::SHELL_HOOK_INSTALL_NAME) == command
                })
        })
    })
}

/// The absolute command format used by earlier installers, for recognizing
/// and repairing registrations written by a host before runtime resolution.
pub(crate) fn legacy_hook_command(hook_path: &Path, action: Option<&str>) -> String {
    let mut command = hook_command_prefix(hook_path);
    if let Some(action) = action {
        command.push(' ');
        command.push_str(&shepr_core::shell_quote::quote(action));
    }
    command
}

pub(crate) fn hook_command_prefix(hook_path: &Path) -> String {
    format!(
        "sh {}",
        shepr_core::shell_quote::quote_always(&hook_path.display().to_string())
    )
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
        IntegrationTarget::all().filter(|target| !target.hook_events().is_empty())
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
            assert!(target.hook_events().is_empty(), "{target:?}");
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
                    let action = target
                        .hook_events()
                        .iter()
                        .find_map(|event| event.action)
                        .map(shepr_agent::IntegrationHookAction::as_str);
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

    #[test]
    fn recognizes_the_previous_host_relative_registration() {
        let directory = super::CommandDirectory::new(IntegrationTarget::Claude).expect("command");
        let validated = super::registered_command(&directory, Some("session"), true);
        assert!(super::previous_registration(
            IntegrationTarget::Claude,
            &validated
        ));
        assert_ne!(
            validated,
            hook_command(IntegrationTarget::Claude, Some("session"))
        );
        let previous = "hook_dir=\"${CLAUDE_CONFIG_DIR:-$HOME/.claude}\"; case \"$hook_dir\" in \"~\") hook_dir=\"$HOME\" ;; \"~/\"*) hook_dir=\"$HOME/${hook_dir#\\~/}\" ;; esac; exec sh \"$hook_dir/hooks/shepr-agent-state.sh\" session";
        assert!(super::previous_registration(
            IntegrationTarget::Claude,
            previous
        ));
    }
}
