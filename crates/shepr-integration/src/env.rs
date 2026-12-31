use crate::types::{InstallError, InstallResult};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::{collections::HashMap, io::ErrorKind};

use shepr_agent::{Agent, IntegrationTarget};
use shepr_core::env::{ConfigRoot, EnvVar};

#[derive(Clone, Debug)]
struct DirectoryError(std::sync::Arc<io::Error>);

impl std::fmt::Display for DirectoryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self.0.as_ref(), formatter)
    }
}

impl std::error::Error for DirectoryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.0.as_ref())
    }
}

fn capture_directory(result: InstallResult<PathBuf>) -> CapturedDirectory {
    result.map_err(std::sync::Arc::new)
}

fn captured_directory(result: &CapturedDirectory) -> InstallResult<PathBuf> {
    result.clone().map_err(InstallError::Shared)
}

type CapturedDirectory = Result<PathBuf, std::sync::Arc<super::types::InstallError>>;
type CapturedEnvPath = Result<Option<PathBuf>, DirectoryError>;

/// Captured besides each agent's own directory override.
const BASE_VARIABLES: [EnvVar; 4] = [
    EnvVar::Home,
    EnvVar::XdgConfigHome,
    EnvVar::XdgStateHome,
    EnvVar::XdgRuntimeDir,
];

#[derive(Clone, Debug)]
pub(super) struct IntegrationEnvironment {
    paths: HashMap<EnvVar, CapturedEnvPath>,
}

impl IntegrationEnvironment {
    fn capture(read_path: impl Fn(EnvVar) -> io::Result<Option<PathBuf>>) -> Self {
        let paths = BASE_VARIABLES
            .into_iter()
            .chain(
                shepr_agent::AGENTS
                    .iter()
                    // Only agents with an integration target have a directory
                    // to install into; another agent's override is never read.
                    .filter_map(|descriptor| {
                        descriptor.integration.and(descriptor.config_dir_override)
                    }),
            )
            .map(|variable| {
                let value =
                    read_path(variable).map_err(|error| DirectoryError(std::sync::Arc::new(error)));
                (variable, value)
            })
            .collect();
        Self { paths }
    }

    fn path(&self, variable: EnvVar) -> io::Result<Option<PathBuf>> {
        let path = self.config_path(variable)?;
        // Only the shared config roots use HOME as raw path bytes.
        if variable == EnvVar::Home {
            return Ok(shepr_core::env::resolve_path(
                variable,
                path.as_ref().map(|value| value.as_os_str()),
            )?);
        }
        Ok(path)
    }

    fn config_path(&self, variable: EnvVar) -> io::Result<Option<PathBuf>> {
        match self.paths.get(&variable) {
            Some(Ok(path)) => Ok(path.clone()),
            Some(Err(error)) => Err(io::Error::new(error.0.kind(), error.clone())),
            None => Err(io::Error::new(
                ErrorKind::NotFound,
                format!("integration environment variable {variable} was not resolved"),
            )),
        }
    }

    fn home_dir(&self) -> io::Result<PathBuf> {
        self.path(EnvVar::Home)?
            .ok_or_else(shepr_core::pathutil::missing_home_error)
    }
}

/// Agent-owned config locations, resolved once by the caller that starts an
/// install (the server, at launch). Install and status code receives this
/// value and never consults the process environment while it is choosing
/// files to read or write. Most agent-specific overrides expand `~` and must
/// be absolute. OMP's `PI_CONFIG_DIR` is a home-relative config root, matching
/// OMP's own path resolution.
///
/// The environment read is the server's, not that of the agents in its panes.
/// A server started over SSH runs under a non-interactive shell, which reads
/// only files like `~/.zshenv`, while panes run interactive login shells. An
/// override such as `CLAUDE_CONFIG_DIR` exported only in an interactive rc
/// file therefore reaches the agent but not the server, which then installs
/// into the default directory. Such an override has to be exported where
/// non-interactive shells read it. Reading each detected agent's own
/// environment instead was considered and not built: shepr's owner sets none
/// of these overrides.
#[derive(Clone, Debug)]
pub struct AgentIntegrationPaths {
    directories: HashMap<IntegrationTarget, CapturedDirectory>,
    opencode_state: CapturedDirectory,
    lock_dir: CapturedDirectory,
}

impl AgentIntegrationPaths {
    pub fn resolve() -> Self {
        Self::resolve_with(|variable| {
            shepr_core::env::read_config_path(variable).map_err(io::Error::from)
        })
    }

    fn resolve_with(read_path: impl Fn(EnvVar) -> io::Result<Option<PathBuf>>) -> Self {
        let environment = IntegrationEnvironment::capture(read_path);
        let directories = IntegrationTarget::all()
            .map(|target| {
                (
                    target,
                    capture_directory(super::registry::resolve_target_directory(
                        &environment,
                        target,
                    )),
                )
            })
            .collect();
        Self {
            directories,
            opencode_state: capture_directory(opencode_state_dir(&environment)),
            lock_dir: capture_directory(resolve_lock_dir(&environment)),
        }
    }

    pub(crate) fn directory(&self, target: IntegrationTarget) -> InstallResult<PathBuf> {
        let directory = self.directories.get(&target).ok_or_else(|| {
            InstallError::from(io::Error::new(
                ErrorKind::NotFound,
                format!("integration directory for {target:?} was not resolved"),
            ))
        })?;
        captured_directory(directory)
    }

    pub(crate) fn opencode_state_directory(&self) -> InstallResult<PathBuf> {
        captured_directory(&self.opencode_state)
    }

    pub(crate) fn lock_dir(&self) -> InstallResult<PathBuf> {
        captured_directory(&self.lock_dir)
    }
}

/// The locks of every installed file, in one place per user. Never put them
/// beside the files: the agents' config directories are often kept in version
/// control.
fn resolve_lock_dir(environment: &IntegrationEnvironment) -> InstallResult<PathBuf> {
    let xdg_runtime_dir = shepr_paths::xdg_runtime_dir_with(|variable| environment.path(variable))?;
    Ok(shepr_paths::integration_lock_dir(&xdg_runtime_dir))
}

pub(super) fn pi_extension_dir(environment: &IntegrationEnvironment) -> InstallResult<PathBuf> {
    Ok(config_dir_from_env_or_home(environment, Agent::Pi, &[".pi", "agent"])?.join("extensions"))
}

pub(super) fn omp_extension_dir(environment: &IntegrationEnvironment) -> InstallResult<PathBuf> {
    Ok(omp_config_root(environment)?
        .join("agent")
        .join("extensions"))
}

fn omp_config_root(environment: &IntegrationEnvironment) -> InstallResult<PathBuf> {
    let home = environment.home_dir()?;
    let config_dir = environment
        .path(EnvVar::PiConfigDir)?
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| ".omp".into());
    let bytes = config_dir.as_os_str().as_bytes();

    // Keep the shell command's tilde convenience while treating every other
    // PI_CONFIG_DIR value as a component beneath home. OMP joins this setting
    // to home even when it begins with `/`.
    if bytes == b"~" || bytes.starts_with(b"~/") {
        return Ok(shepr_core::pathutil::expand_tilde_path_with_home(
            config_dir,
            Some(&home),
        )?);
    }

    let config_dir = if config_dir.is_absolute() {
        config_dir.strip_prefix("/").unwrap_or(&config_dir)
    } else {
        config_dir.as_path()
    };
    Ok(home.join(config_dir))
}

/// Only agents that register shell commands have a portable directory recipe.
pub(super) struct CommandDirectory {
    pub(super) target: IntegrationTarget,
    pub(super) variable: Option<EnvVar>,
    pub(super) fallback: &'static str,
}

impl CommandDirectory {
    pub(super) fn new(target: IntegrationTarget) -> InstallResult<Self> {
        use IntegrationTarget::*;

        let fallback = match target {
            Claude => ConfigRoot::Claude.fallback(),
            Codex => ConfigRoot::Codex.fallback(),
            Kimi => ".kimi-code",
            Copilot => ".copilot",
            Devin => ".config",
            Droid => ".factory",
            Cursor => ".cursor",
            Mastracode => ".mastracode",
            AntigravityCli => ".gemini/config",
            Grok => ".grok",
            Pi | Omp | Opencode | Kilo => {
                return Err(InstallError::ConfigShape(format!(
                    "{target:?} registers no shell command"
                )));
            }
        };
        let variable = if target == Devin {
            Some(EnvVar::XdgConfigHome)
        } else {
            target.agent().descriptor().config_dir_override
        };
        Ok(Self {
            target,
            variable,
            fallback,
        })
    }

    pub(super) fn config_root(&self) -> Option<ConfigRoot> {
        match self.variable?.kind() {
            shepr_core::env::EnvKind::ConfigPath(root) => Some(root),
            _ => None,
        }
    }

    fn resolve(&self, environment: &IntegrationEnvironment) -> InstallResult<PathBuf> {
        if let Some(root) = self.config_root() {
            return root
                .select_with(environment.config_path(root.variable())?, || {
                    environment.config_path(EnvVar::Home)
                })?
                .map(shepr_core::absolute_path::AbsolutePath::into_path_buf)
                .ok_or_else(|| shepr_core::pathutil::missing_home_error().into());
        }
        if self.target == IntegrationTarget::Devin {
            return Ok(
                shepr_core::env::xdg_config_home_with(|var| environment.path(var))?.join("devin"),
            );
        }
        config_dir_from_env_or_home(environment, self.target.agent(), &[self.fallback])
    }
}

pub(super) fn claude_dir(environment: &IntegrationEnvironment) -> InstallResult<PathBuf> {
    CommandDirectory::new(IntegrationTarget::Claude)?.resolve(environment)
}

pub(super) fn codex_dir(environment: &IntegrationEnvironment) -> InstallResult<PathBuf> {
    CommandDirectory::new(IntegrationTarget::Codex)?.resolve(environment)
}

pub(super) fn kimi_dir(environment: &IntegrationEnvironment) -> InstallResult<PathBuf> {
    CommandDirectory::new(IntegrationTarget::Kimi)?.resolve(environment)
}

pub(super) fn copilot_dir(environment: &IntegrationEnvironment) -> InstallResult<PathBuf> {
    CommandDirectory::new(IntegrationTarget::Copilot)?.resolve(environment)
}

pub(super) fn devin_dir(environment: &IntegrationEnvironment) -> InstallResult<PathBuf> {
    CommandDirectory::new(IntegrationTarget::Devin)?.resolve(environment)
}

pub(super) fn droid_dir(environment: &IntegrationEnvironment) -> InstallResult<PathBuf> {
    CommandDirectory::new(IntegrationTarget::Droid)?.resolve(environment)
}

fn agent_config_override(
    environment: &IntegrationEnvironment,
    agent: Agent,
) -> InstallResult<Option<PathBuf>> {
    match agent.descriptor().config_dir_override {
        Some(variable) => environment
            .path(variable)?
            .map(|value| {
                let path = expand_tilde_path_with_environment(value, environment)?;
                if !path.is_absolute() {
                    return Err(InstallError::config_shape(format!(
                        "{variable} must be an absolute path; use an absolute path or ~/..."
                    )));
                }
                Ok(path)
            })
            .transpose(),
        None => Ok(None),
    }
}

fn config_dir_from_env_or_home(
    environment: &IntegrationEnvironment,
    agent: Agent,
    home_relative_segments: &[&str],
) -> InstallResult<PathBuf> {
    if let Some(value) = agent_config_override(environment, agent)? {
        return Ok(value);
    }

    let mut path = environment.home_dir()?;
    for segment in home_relative_segments {
        path.push(segment);
    }
    Ok(path)
}

pub(super) fn opencode_dir(environment: &IntegrationEnvironment) -> InstallResult<PathBuf> {
    // opencode reads its global config, plugins included, from
    // OPENCODE_CONFIG_DIR when it is set.
    if let Some(value) = agent_config_override(environment, Agent::OpenCode)? {
        return Ok(value);
    }
    Ok(
        shepr_core::env::xdg_config_home_with(|variable| environment.path(variable))?
            .join("opencode"),
    )
}

fn opencode_state_dir(environment: &IntegrationEnvironment) -> InstallResult<PathBuf> {
    Ok(
        shepr_core::env::xdg_state_home_with(|variable| environment.path(variable))?
            .join("opencode"),
    )
}

pub(super) fn kilo_dir(environment: &IntegrationEnvironment) -> InstallResult<PathBuf> {
    Ok(shepr_core::env::xdg_config_home_with(|variable| environment.path(variable))?.join("kilo"))
}

pub(super) fn cursor_dir(environment: &IntegrationEnvironment) -> InstallResult<PathBuf> {
    CommandDirectory::new(IntegrationTarget::Cursor)?.resolve(environment)
}

pub(super) fn mastracode_dir(environment: &IntegrationEnvironment) -> InstallResult<PathBuf> {
    CommandDirectory::new(IntegrationTarget::Mastracode)?.resolve(environment)
}

pub(super) fn antigravity_cli_dir(environment: &IntegrationEnvironment) -> InstallResult<PathBuf> {
    // Antigravity CLI discovers global customizations (hooks.json included)
    // from ~/.gemini/config; ~/.gemini/antigravity-cli holds runtime data and
    // is never read for hooks.
    CommandDirectory::new(IntegrationTarget::AntigravityCli)?.resolve(environment)
}

pub(super) fn grok_dir(environment: &IntegrationEnvironment) -> InstallResult<PathBuf> {
    // The grok CLI honors GROK_HOME as its config home (config.toml,
    // auth.json, hooks/); mirror it so hook installs land where grok looks.
    CommandDirectory::new(IntegrationTarget::Grok)?.resolve(environment)
}

fn expand_tilde_path_with_environment(
    value: PathBuf,
    environment: &IntegrationEnvironment,
) -> InstallResult<PathBuf> {
    let bytes = value.as_os_str().as_bytes();
    let needs_home = bytes == b"~" || bytes.starts_with(b"~/");
    let home = if needs_home {
        Some(environment.home_dir()?)
    } else {
        None
    };
    shepr_core::pathutil::expand_tilde_path_with_home(value, home.as_deref())
        .map_err(InstallError::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn paths_with(values: &[(EnvVar, &str)]) -> AgentIntegrationPaths {
        let values: HashMap<EnvVar, OsString> = values
            .iter()
            .map(|(variable, value)| (*variable, OsString::from(value)))
            .collect();
        AgentIntegrationPaths::resolve_with(|variable| {
            shepr_core::env::resolve_path(variable, values.get(&variable).map(OsString::as_os_str))
                .map_err(io::Error::from)
        })
    }

    fn directory(
        paths: &AgentIntegrationPaths,
        target: IntegrationTarget,
    ) -> InstallResult<PathBuf> {
        paths.directory(target)
    }

    #[test]
    fn config_dir_env_override_expands_tilde() {
        let env = paths_with(&[
            (EnvVar::Home, "/test/home"),
            (EnvVar::CursorConfigDir, "~/cursor-home"),
        ]);
        assert_eq!(
            directory(&env, IntegrationTarget::Cursor).expect("test precondition"),
            PathBuf::from("/test/home/cursor-home")
        );
        // Empty is unset; padding is refused naming the variable.
        let env = paths_with(&[(EnvVar::Home, "/test/home"), (EnvVar::CursorConfigDir, "")]);
        assert_eq!(
            directory(&env, IntegrationTarget::Cursor).expect("test precondition"),
            PathBuf::from("/test/home/.cursor")
        );
        let env = paths_with(&[
            (EnvVar::Home, "/test/home"),
            (EnvVar::CursorConfigDir, "~/cursor-home "),
        ]);
        let error =
            directory(&env, IntegrationTarget::Cursor).expect_err("a padded override is refused");
        assert!(error.to_string().contains("CURSOR_CONFIG_DIR"), "{error}");
    }

    #[test]
    fn relative_config_overrides_are_refused_for_agents_other_than_omp() {
        let values = HashMap::from([
            (EnvVar::Home, OsString::from("/test/home")),
            (EnvVar::ClaudeConfigDir, OsString::from("relative/config")),
            (EnvVar::CodexHome, OsString::from("relative/config")),
            (EnvVar::CopilotHome, OsString::from("relative/config")),
            (EnvVar::CursorConfigDir, OsString::from("relative/config")),
            (EnvVar::KimiCodeHome, OsString::from("relative/config")),
            (EnvVar::GrokHome, OsString::from("relative/config")),
            (EnvVar::PiCodingAgentDir, OsString::from("relative/config")),
            (
                EnvVar::AntigravityCliConfigDir,
                OsString::from("relative/config"),
            ),
        ]);
        let environment = IntegrationEnvironment::capture(|variable| {
            shepr_core::env::resolve_path(variable, values.get(&variable).map(OsString::as_os_str))
                .map_err(io::Error::from)
        });

        for (agent, variable) in [
            (Agent::Claude, EnvVar::ClaudeConfigDir),
            (Agent::Codex, EnvVar::CodexHome),
            (Agent::GithubCopilot, EnvVar::CopilotHome),
            (Agent::Cursor, EnvVar::CursorConfigDir),
            (Agent::Kimi, EnvVar::KimiCodeHome),
            (Agent::Grok, EnvVar::GrokHome),
            (Agent::Pi, EnvVar::PiCodingAgentDir),
            (Agent::Antigravity, EnvVar::AntigravityCliConfigDir),
        ] {
            let error = agent_config_override(&environment, agent)
                .expect_err("a relative agent config override is refused");
            assert!(error.to_string().contains(&variable.to_string()), "{error}");
        }
    }

    #[test]
    fn omp_pi_config_dir_override_expands_tilde() {
        let env = paths_with(&[
            (EnvVar::Home, "/test/home"),
            (EnvVar::PiConfigDir, "~/.omp2"),
        ]);
        assert_eq!(
            directory(&env, IntegrationTarget::Omp).expect("test precondition"),
            PathBuf::from("/test/home/.omp2/agent/extensions")
        );
    }

    #[test]
    fn omp_pi_config_dir_is_resolved_under_home_for_relative_and_absolute_values() {
        for (value, expected) in [
            (
                "relative/omp-work",
                "/test/home/relative/omp-work/agent/extensions",
            ),
            ("/tmp/omp-work", "/test/home/tmp/omp-work/agent/extensions"),
            ("~//work", "/test/home/work/agent/extensions"),
            ("~///", "/test/home/agent/extensions"),
            ("", "/test/home/.omp/agent/extensions"),
        ] {
            let env = paths_with(&[(EnvVar::Home, "/test/home"), (EnvVar::PiConfigDir, value)]);
            assert_eq!(
                directory(&env, IntegrationTarget::Omp).expect("OMP config root"),
                PathBuf::from(expected),
                "PI_CONFIG_DIR={value:?}"
            );
        }
    }

    #[test]
    fn opencode_state_dir_defaults_to_local_state() {
        let env = paths_with(&[(EnvVar::Home, "/test/home")]);
        assert_eq!(
            env.opencode_state_directory().expect("test precondition"),
            PathBuf::from("/test/home/.local/state/opencode")
        );
    }

    #[test]
    fn opencode_state_dir_honors_xdg_state_home() {
        let xdg = "/test/state";
        let env = paths_with(&[(EnvVar::Home, "/test/home"), (EnvVar::XdgStateHome, xdg)]);
        assert_eq!(
            env.opencode_state_directory().expect("test precondition"),
            PathBuf::from(xdg).join("opencode")
        );
    }

    #[test]
    fn devin_dir_ignores_empty_and_refuses_relative_xdg_config_home() {
        let env = paths_with(&[(EnvVar::Home, "/test/home"), (EnvVar::XdgConfigHome, "")]);
        assert_eq!(
            directory(&env, IntegrationTarget::Devin).expect("home fallback"),
            PathBuf::from("/test/home/.config/devin")
        );
        let env = paths_with(&[
            (EnvVar::Home, "/test/home"),
            (EnvVar::XdgConfigHome, "relative/config"),
        ]);
        let error = directory(&env, IntegrationTarget::Devin)
            .expect_err("a relative XDG config home is refused");
        assert!(error.to_string().contains("XDG_CONFIG_HOME"), "{error}");

        let xdg = "/test/config";
        let env = paths_with(&[(EnvVar::Home, "/test/home"), (EnvVar::XdgConfigHome, xdg)]);
        assert_eq!(
            directory(&env, IntegrationTarget::Devin).expect("absolute XDG path"),
            PathBuf::from(xdg).join("devin")
        );
    }

    #[test]
    fn opencode_and_kilo_dirs_honor_absolute_xdg_config_home() {
        let env = paths_with(&[(EnvVar::Home, "/test/home")]);
        assert_eq!(
            directory(&env, IntegrationTarget::Opencode).expect("home fallback"),
            PathBuf::from("/test/home/.config/opencode")
        );
        let env = paths_with(&[
            (EnvVar::Home, "/test/home"),
            (EnvVar::XdgConfigHome, "relative/config"),
        ]);
        assert!(
            directory(&env, IntegrationTarget::Kilo).is_err(),
            "a relative XDG config home is refused"
        );

        let xdg = "/test/config";
        let env = paths_with(&[(EnvVar::Home, "/test/home"), (EnvVar::XdgConfigHome, xdg)]);
        assert_eq!(
            directory(&env, IntegrationTarget::Opencode).expect("absolute XDG path"),
            PathBuf::from(xdg).join("opencode")
        );
        assert_eq!(
            directory(&env, IntegrationTarget::Kilo).expect("absolute XDG path"),
            PathBuf::from(xdg).join("kilo")
        );
    }

    #[test]
    fn opencode_dir_prefers_opencode_config_dir_over_xdg_config_home() {
        let env = paths_with(&[
            (EnvVar::Home, "/test/home"),
            (EnvVar::XdgConfigHome, "/test/config"),
            (EnvVar::OpencodeConfigDir, "~/opencode-work"),
        ]);
        assert_eq!(
            directory(&env, IntegrationTarget::Opencode).expect("override"),
            PathBuf::from("/test/home/opencode-work")
        );
        // The override is opencode's own; kilo keeps the XDG location.
        assert_eq!(
            directory(&env, IntegrationTarget::Kilo).expect("XDG path"),
            PathBuf::from("/test/config/kilo")
        );
        let env = paths_with(&[
            (EnvVar::Home, "/test/home"),
            (EnvVar::OpencodeConfigDir, ""),
        ]);
        assert_eq!(
            directory(&env, IntegrationTarget::Opencode).expect("empty is unset"),
            PathBuf::from("/test/home/.config/opencode")
        );
    }

    #[test]
    fn opencode_state_dir_ignores_empty_and_refuses_relative_xdg_state_home() {
        let env = paths_with(&[(EnvVar::Home, "/test/home"), (EnvVar::XdgStateHome, "")]);
        assert_eq!(
            env.opencode_state_directory().expect("home fallback"),
            PathBuf::from("/test/home/.local/state/opencode")
        );
        let env = paths_with(&[
            (EnvVar::Home, "/test/home"),
            (EnvVar::XdgStateHome, "relative/state"),
        ]);
        assert!(
            env.opencode_state_directory().is_err(),
            "a relative XDG state home is refused"
        );
    }

    #[test]
    fn resolve_captures_each_integration_path_value_once() {
        let values = HashMap::from([
            (EnvVar::Home, OsString::from("/test/home")),
            (EnvVar::GrokHome, OsString::from("/test/grok")),
        ]);
        let reads = std::cell::RefCell::new(HashMap::<EnvVar, usize>::new());
        let paths = AgentIntegrationPaths::resolve_with(|variable| {
            *reads.borrow_mut().entry(variable).or_default() += 1;
            shepr_core::env::resolve_path(variable, values.get(&variable).map(OsString::as_os_str))
                .map_err(io::Error::from)
        });

        for variable in BASE_VARIABLES.into_iter().chain(
            shepr_agent::AGENTS
                .iter()
                // Only agents with an integration target have a directory
                // to install into; another agent's override is never read.
                .filter_map(|descriptor| {
                    descriptor.integration.and(descriptor.config_dir_override)
                }),
        ) {
            assert_eq!(reads.borrow().get(&variable), Some(&1), "{variable}");
        }
        for unused in [EnvVar::QoderConfigDir, EnvVar::QwenHome] {
            assert!(!reads.borrow().contains_key(&unused), "{unused}");
        }
        assert_eq!(
            directory(&paths, IntegrationTarget::Grok).expect("captured Grok path"),
            PathBuf::from("/test/grok")
        );
    }
}
