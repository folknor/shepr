use std::path::Path;

use super::env::CommandDirectory;
use shepr_agent::IntegrationTarget as Target;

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
    let relative_path = super::registry::primary_asset_path(target).join("/");
    // XDG paths are absolute already. Only agent overrides expand tilde.
    let expand = r#"case "$hook_dir" in "~") hook_dir="$HOME" ;; "~/"*) hook_dir="$HOME/${hook_dir#\~/}" ;; esac; "#;
    let setup = if validate {
        let expansion = if target == Target::Devin { "" } else { expand };
        format!(r#"{expansion}case "$hook_dir" in /*) ;; *) exit 1 ;; esac; "#)
    } else {
        expand.to_owned()
    };
    let mut command = format!(
        "{}; {setup}exec sh \"$hook_dir/{relative_path}\"",
        directory.directory_setup()
    );
    if validate {
        // An unset HOME must not turn the fallback into a path under /.
        command = command.replace("$HOME", "${HOME:?}");
    }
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
            (!validate && generated == command)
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
        let previous = "hook_dir=\"${CLAUDE_CONFIG_DIR:-$HOME/.claude}\"; case \"$hook_dir\" in \"~\") hook_dir=\"$HOME\" ;; \"~/\"*) hook_dir=\"$HOME/${hook_dir#\\~/}\" ;; esac; exec sh \"$hook_dir/hooks/shepr-agent-state.sh\" session";
        assert!(super::previous_registration(
            IntegrationTarget::Claude,
            previous
        ));
    }
}
