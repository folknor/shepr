use crate::types::InstallResult;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use shepr_agent::IntegrationTarget as Target;

use super::env::{AgentIntegrationPaths, IntegrationEnvironment};
use super::registration::{HookEventPolicy, HooksRoot, JsonShape, Registration, RequiredJsonField};
use super::types::{ArtifactRole, InstallError, IntegrationOutdatedReason};

#[derive(Clone, Copy)]
pub(super) struct ManagedAsset {
    reporter: Option<Reporter>,
    pub(super) contents: &'static str,
    pub(super) path: &'static [&'static str],
    pub(super) role: Option<ArtifactRole>,
}

impl ManagedAsset {
    pub(super) fn is_python3_shell(&self) -> bool {
        matches!(self.reporter.map(|r| r.kind), Some(Kind::Python3Shell { .. }))
    }
}

/// The shell around a Python decoder: its gates and bookkeeping.
#[derive(Clone, Copy)]
#[cfg(test)]
pub(super) struct ShellHook {
    /// A file of agent-specific shell gates, run after the shared ones.
    pub(super) gate: Option<&'static str>,
    /// Whether the shell stamps the report's seq when the hook starts.
    pub(super) early_seq: bool,
    /// Whether exits print an empty JSON object, as the agent expects.
    pub(super) empty_object: bool,
}

/// Each kind keeps its own delivery policy, written by hand in its kit: the
/// plugins try once, the extensions retry once in the same queue slot, and the
/// TUI plugin retries while its selection is current. They differ because the
/// agents' lifecycles do; one shared policy is not wanted.
#[derive(Clone, Copy)]
pub(super) enum Kind {
    Python3Shell {
        #[cfg(test)]
        hook: ShellHook,
    },
    /// The OpenCode and Kilo server plugins: one attempt per report.
    Plugin(&'static str),
    /// The OpenCode TUI plugin, which keeps its own selection transport.
    Tui(&'static str),
    /// The OpenCode v2 loader entrypoint that re-exports the generated TUI plugin.
    TuiEntrypoint(&'static str),
    /// The Pi and OMP extensions: a retry and a coalescing state queue.
    Extension(&'static str),
}

macro_rules! python3_shell {
    ($gate:expr, $early:expr, $empty:expr) => {
        Kind::Python3Shell {
            #[cfg(test)]
            hook: ShellHook {
                gate: $gate,
                early_seq: $early,
                empty_object: $empty,
            },
        }
    };
}

/// The server contract replays shell reporters directly and loads a pinned
/// trace for each Bun reporter. Decoder templates are needed only to generate
/// the committed bytes in this crate's tests.
#[derive(Clone, Copy)]
pub struct Reporter {
    pub asset: &'static str,
    pub(super) kind: Kind,
    #[cfg(test)]
    pub(super) decoder: &'static str,
}

impl Reporter {
    pub fn bun_trace(self) -> Option<&'static str> {
        match self.kind {
            Kind::Python3Shell { .. } => None,
            Kind::Plugin(name)
            | Kind::Tui(name)
            | Kind::TuiEntrypoint(name)
            | Kind::Extension(name) => Some(name),
        }
    }
}

pub fn bundled_reporters() -> impl Iterator<Item = (Target, Reporter)> {
    Target::all().flat_map(|target| {
        managed_assets(target).filter_map(move |asset| asset.reporter.map(|r| (target, r)))
    })
}

#[derive(Clone, Copy)]
struct IntegrationSpec {
    target: Target,
    directory: fn(&IntegrationEnvironment) -> InstallResult<PathBuf>,
    primary_asset: ManagedAsset,
    additional_assets: &'static [ManagedAsset],
    presence_directory: PresenceDirectory,
    registration: Registration,
}

#[derive(Clone, Copy)]
enum PresenceDirectory {
    TargetDirectory,
    ParentDirectory,
}

const NO_REQUIRED_JSON_FIELDS: &[RequiredJsonField] = &[];
const CURSOR_REQUIRED_JSON_FIELDS: &[RequiredJsonField] = &[RequiredJsonField {
    key: "version",
    default: || 1.into(),
}];

/// Claude's status command, installed only where the owner has none. It prints
/// nothing and reports the pane, the source and the numeric limits alone.
pub(super) const CLAUDE_REQUIRED_JSON_FIELDS: &[RequiredJsonField] = &[RequiredJsonField {
    key: "statusLine",
    default: || {
        serde_json::json!({
            "type": "command",
            "command": format!(r#"(
    {}
    if [ "${{SHEPR_BUILD_PROFILE:-}}" = release ] && [ -n "${{SHEPR_PANE_ID:-}}" ] && [ -z "${{HRAFNAR_WORKER_RUN:-}}" ]; then
        /usr/bin/timeout -s KILL 0.6s /usr/bin/python3 -I -S "$hook_dir/hooks/shepr-limits.py"
    fi
) >/dev/null 2>&1 || :"#, super::command::config_setup(shepr_core::env::ConfigRoot::Claude))
        })
    },
}];

const fn spec_for(target: Target) -> &'static IntegrationSpec {
    match target {
        Target::Pi => &IntegrationSpec {
            target: Target::Pi,
            directory: super::env::pi_extension_dir,
            registration: Registration::DirectoryLoaded,
            primary_asset: reporter!(
                "pi/shepr-agent-state.ts",
                "pi.ts",
                Kind::Extension("pi"),
                &[super::PI_EXTENSION_INSTALL_NAME],
                Some(ArtifactRole::Extension),
            ),
            additional_assets: &[],
            presence_directory: PresenceDirectory::ParentDirectory,
        },
        Target::Omp => &IntegrationSpec {
            target: Target::Omp,
            directory: super::env::omp_extension_dir,
            registration: Registration::DirectoryLoaded,
            primary_asset: reporter!(
                "omp/shepr-agent-state.ts",
                "omp.ts",
                Kind::Extension("omp"),
                &[super::OMP_EXTENSION_INSTALL_NAME],
                Some(ArtifactRole::Extension),
            ),
            additional_assets: &[],
            presence_directory: PresenceDirectory::ParentDirectory,
        },
        Target::Claude => &IntegrationSpec {
            target: Target::Claude,
            directory: super::env::claude_dir,
            registration: Registration::Json {
                file: super::CLAUDE_SETTINGS_NAME,
                root: HooksRoot::HooksKey,
                shape: JsonShape::Nested(super::HOOK_TIMEOUT),
                artifact_role: ArtifactRole::Settings,
                document_description: "Claude settings",
                required_fields: CLAUDE_REQUIRED_JSON_FIELDS,
                event_policy: HookEventPolicy::CLAUDE,
            },
            primary_asset: reporter!(
                "claude/shepr-agent-state.sh",
                "claude.py",
                python3_shell!(Some("claude.gate.sh"), false, false),
                &["hooks", super::CLAUDE_HOOK_INSTALL_NAME],
                Some(ArtifactRole::Hook),
            ),
            additional_assets: &[ManagedAsset {
                reporter: None,
                contents: super::CLAUDE_LIMITS_ASSET,
                path: &["hooks", "shepr-limits.py"],
                role: None,
            }],
            presence_directory: PresenceDirectory::TargetDirectory,
        },
        Target::Codex => &IntegrationSpec {
            target: Target::Codex,
            directory: super::env::codex_dir,
            registration: Registration::Codex {
                hooks: super::CODEX_HOOKS_NAME,
                config: super::CODEX_CONFIG_NAME,
                timeout: super::HOOK_TIMEOUT,
                hooks_artifact_role: ArtifactRole::Hooks,
                config_artifact_role: ArtifactRole::Config,
                document_description: "Codex hooks file",
                required_fields: NO_REQUIRED_JSON_FIELDS,
                event_policy: HookEventPolicy::DESCRIPTOR,
            },
            primary_asset: reporter!(
                "codex/shepr-agent-state.sh",
                "codex.py",
                python3_shell!(None, true, false),
                &[super::CODEX_HOOK_INSTALL_NAME],
                Some(ArtifactRole::Hook),
            ),
            additional_assets: &[],
            presence_directory: PresenceDirectory::TargetDirectory,
        },
        Target::Copilot => &IntegrationSpec {
            target: Target::Copilot,
            directory: super::env::copilot_dir,
            registration: Registration::Json {
                file: super::COPILOT_SETTINGS_NAME,
                root: HooksRoot::HooksKey,
                shape: JsonShape::Direct(super::HOOK_TIMEOUT),
                artifact_role: ArtifactRole::Settings,
                document_description: "Copilot settings",
                required_fields: NO_REQUIRED_JSON_FIELDS,
                event_policy: HookEventPolicy::COPILOT,
            },
            primary_asset: reporter!(
                "copilot/shepr-agent-state.sh",
                "copilot.py",
                python3_shell!(None, false, false),
                &["hooks", super::COPILOT_HOOK_INSTALL_NAME],
                Some(ArtifactRole::Hook),
            ),
            additional_assets: &[],
            presence_directory: PresenceDirectory::TargetDirectory,
        },
        Target::Devin => &IntegrationSpec {
            target: Target::Devin,
            directory: super::env::devin_dir,
            registration: Registration::Json {
                file: super::DEVIN_CONFIG_NAME,
                root: HooksRoot::HooksKey,
                shape: JsonShape::Nested(super::HOOK_TIMEOUT),
                artifact_role: ArtifactRole::Settings,
                document_description: "Devin config",
                required_fields: NO_REQUIRED_JSON_FIELDS,
                event_policy: HookEventPolicy::DESCRIPTOR,
            },
            primary_asset: reporter!(
                "devin/shepr-agent-state.sh",
                "devin.py",
                python3_shell!(None, false, false),
                &[super::DEVIN_HOOK_INSTALL_NAME],
                Some(ArtifactRole::Hook),
            ),
            additional_assets: &[],
            presence_directory: PresenceDirectory::TargetDirectory,
        },
        Target::Droid => &IntegrationSpec {
            target: Target::Droid,
            directory: super::env::droid_dir,
            registration: Registration::Json {
                file: super::DROID_SETTINGS_NAME,
                root: HooksRoot::HooksKey,
                shape: JsonShape::Nested(super::HOOK_TIMEOUT),
                artifact_role: ArtifactRole::Hooks,
                document_description: "Droid settings",
                required_fields: NO_REQUIRED_JSON_FIELDS,
                event_policy: HookEventPolicy::DESCRIPTOR,
            },
            primary_asset: reporter!(
                "droid/shepr-agent-state.sh",
                "droid.py",
                python3_shell!(None, false, false),
                &["hooks", super::DROID_HOOK_INSTALL_NAME],
                Some(ArtifactRole::Hook),
            ),
            additional_assets: &[],
            presence_directory: PresenceDirectory::TargetDirectory,
        },
        Target::Kimi => &IntegrationSpec {
            target: Target::Kimi,
            directory: super::env::kimi_dir,
            registration: Registration::Kimi {
                file: super::KIMI_CONFIG_NAME,
                timeout: super::HOOK_TIMEOUT,
            },
            primary_asset: reporter!(
                "kimi/shepr-agent-state.sh",
                "kimi.py",
                python3_shell!(None, true, false),
                &["hooks", super::KIMI_HOOK_INSTALL_NAME],
                Some(ArtifactRole::Hook),
            ),
            additional_assets: &[],
            presence_directory: PresenceDirectory::TargetDirectory,
        },
        Target::Opencode => &IntegrationSpec {
            target: Target::Opencode,
            directory: super::env::opencode_dir,
            registration: Registration::Opencode,
            primary_asset: reporter!(
                "opencode/shepr-agent-state.js",
                "opencode.js",
                Kind::Plugin("opencode"),
                &["plugins", super::OPENCODE_PLUGIN_INSTALL_NAME],
                Some(ArtifactRole::Plugin),
            ),
            additional_assets: &[
                reporter!(
                    "opencode/shepr-tui-session.js",
                    "opencode_tui.js",
                    Kind::Tui("opencode_tui_v1"),
                    &[super::OPENCODE_TUI_PLUGIN_INSTALL_NAME],
                    Some(ArtifactRole::TuiPlugin),
                ),
                reporter!(
                    "opencode/tui.js",
                    "opencode_tui_entry.js",
                    Kind::TuiEntrypoint("opencode_tui_v2"),
                    &[super::OPENCODE_V2_TUI_PLUGIN_DIR, "tui.js"],
                    None,
                ),
            ],
            presence_directory: PresenceDirectory::TargetDirectory,
        },
        Target::Kilo => &IntegrationSpec {
            target: Target::Kilo,
            directory: super::env::kilo_dir,
            registration: Registration::DirectoryLoaded,
            primary_asset: reporter!(
                "kilo/shepr-agent-state.js",
                "kilo.js",
                Kind::Plugin("kilo"),
                &["plugin", super::KILO_PLUGIN_INSTALL_NAME],
                Some(ArtifactRole::Plugin),
            ),
            additional_assets: &[],
            presence_directory: PresenceDirectory::TargetDirectory,
        },
        Target::Cursor => &IntegrationSpec {
            target: Target::Cursor,
            directory: super::env::cursor_dir,
            registration: Registration::Json {
                file: super::CURSOR_HOOKS_NAME,
                root: HooksRoot::HooksKey,
                shape: JsonShape::Simple,
                artifact_role: ArtifactRole::UpdatedHooks,
                document_description: "Cursor hooks file",
                required_fields: CURSOR_REQUIRED_JSON_FIELDS,
                event_policy: HookEventPolicy::DESCRIPTOR,
            },
            primary_asset: reporter!(
                "cursor/shepr-agent-state.sh",
                "cursor.py",
                python3_shell!(None, false, false),
                &[super::CURSOR_HOOK_INSTALL_NAME],
                Some(ArtifactRole::Hook),
            ),
            additional_assets: &[],
            presence_directory: PresenceDirectory::TargetDirectory,
        },
        Target::Mastracode => &IntegrationSpec {
            target: Target::Mastracode,
            directory: super::env::mastracode_dir,
            registration: Registration::Json {
                file: super::MASTRACODE_HOOKS_NAME,
                root: HooksRoot::Document,
                shape: JsonShape::Flat(super::HOOK_TIMEOUT),
                artifact_role: ArtifactRole::Hooks,
                document_description: "MastraCode hooks file",
                required_fields: NO_REQUIRED_JSON_FIELDS,
                event_policy: HookEventPolicy::DESCRIPTOR,
            },
            primary_asset: reporter!(
                "mastracode/shepr-agent-state.sh",
                "mastracode.py",
                python3_shell!(None, true, false),
                &["hooks", super::MASTRACODE_HOOK_INSTALL_NAME],
                Some(ArtifactRole::Hook),
            ),
            additional_assets: &[],
            presence_directory: PresenceDirectory::TargetDirectory,
        },
        Target::AntigravityCli => &IntegrationSpec {
            target: Target::AntigravityCli,
            directory: super::env::antigravity_cli_dir,
            registration: Registration::AntigravityCli {
                file: super::ANTIGRAVITY_CLI_HOOKS_NAME,
                timeout: super::HOOK_TIMEOUT,
            },
            primary_asset: reporter!(
                "antigravity_cli/shepr-agent-state.sh",
                "antigravity_cli.py",
                python3_shell!(None, false, true),
                &["hooks", super::ANTIGRAVITY_CLI_HOOK_INSTALL_NAME],
                Some(ArtifactRole::Hook),
            ),
            additional_assets: &[],
            presence_directory: PresenceDirectory::TargetDirectory,
        },
        Target::Grok => &IntegrationSpec {
            target: Target::Grok,
            directory: super::env::grok_dir,
            registration: Registration::Grok {
                file: super::GROK_HOOK_CONFIG_NAME,
                timeout: super::HOOK_TIMEOUT,
            },
            primary_asset: reporter!(
                "grok/shepr-agent-state.sh",
                "grok.py",
                python3_shell!(None, false, false),
                &["hooks", super::GROK_HOOK_INSTALL_NAME],
                Some(ArtifactRole::Hook),
            ),
            additional_assets: &[],
            presence_directory: PresenceDirectory::TargetDirectory,
        },
    }
}

#[cfg(test)]
pub(super) const OPENCODE_TUI_PLUGIN_ASSET: &str =
    spec_for(Target::Opencode).additional_assets[0].contents;
#[cfg(test)]
pub(super) const OPENCODE_V2_TUI_PLUGIN_ASSET: &str =
    spec_for(Target::Opencode).additional_assets[1].contents;

pub(super) fn resolve_target_directory(
    environment: &IntegrationEnvironment,
    target: Target,
) -> InstallResult<PathBuf> {
    (spec_for(target).directory)(environment)
}

pub(super) fn registration(target: Target) -> Registration {
    spec_for(target).registration
}

pub(super) fn target_directory(
    paths: &AgentIntegrationPaths,
    target: Target,
) -> InstallResult<PathBuf> {
    paths.directory(target)
}

#[cfg(test)]
pub(super) fn target_path(paths: &AgentIntegrationPaths, target: Target) -> InstallResult<PathBuf> {
    installed_path(paths, spec_for(target))
}

/// The path, under the agent directory, of the file `target`'s registered
/// commands run.
pub(super) fn primary_asset_path(target: Target) -> &'static [&'static str] {
    spec_for(target).primary_asset.path
}

pub(super) fn managed_assets(target: Target) -> impl Iterator<Item = &'static ManagedAsset> {
    let spec = spec_for(target);
    std::iter::once(&spec.primary_asset).chain(spec.additional_assets.iter())
}

/// The primary managed file `spec` installs, whose bundled bytes status checks.
fn installed_path(paths: &AgentIntegrationPaths, spec: &IntegrationSpec) -> InstallResult<PathBuf> {
    let mut path = paths.directory(spec.target)?;
    for part in spec.primary_asset.path {
        path.push(part);
    }
    Ok(path)
}

/// The status of `target`'s integration on this host. A directory that could
/// not be resolved, or an installed file that could not be stat'ed, is an
/// error, not `NotInstalled`.
pub(crate) fn integration_status(
    paths: &AgentIntegrationPaths,
    target: Target,
) -> Result<super::IntegrationStatus, InstallError> {
    let spec = spec_for(target);
    let path = installed_path(paths, spec)?;
    integration_status_at_with_paths(target, path, paths)
}

/// Whether `target`'s agent is present on this host: its own config
/// directory already exists. Install never creates that directory, only
/// shepr's files and subdirectories inside it. Pi and OMP resolve to the
/// `extensions` directory inside the agent directory, which install creates
/// when missing, so for them the agent directory is its parent.
pub(crate) fn agent_present(paths: &AgentIntegrationPaths, target: Target) -> InstallResult<bool> {
    super::file_ops::is_dir(&agent_directory(paths, target)?)
}

pub(super) fn agent_directory(
    paths: &AgentIntegrationPaths,
    target: Target,
) -> InstallResult<PathBuf> {
    let spec = spec_for(target);
    let directory = paths.directory(target)?;
    let agent_directory = match spec.presence_directory {
        PresenceDirectory::TargetDirectory => directory,
        PresenceDirectory::ParentDirectory => {
            directory.parent().map(Path::to_path_buf).ok_or_else(|| {
                InstallError::from(io::Error::other(format!(
                    "{} extension directory {} has no parent",
                    target.label(),
                    directory.display()
                )))
            })?
        }
    };
    Ok(agent_directory)
}

/// Whether the Shepr-owned Grok hook config matches semantically. JSON
/// formatting and object key order do not affect validity; install shares this
/// predicate so a Current config is not rewritten just for formatting.
fn grok_hook_config_is_valid(config_path: &Path, timeout: Duration) -> InstallResult<bool> {
    let expected_config = super::targets::grok_hook_config_with_timeout(timeout)?;
    let Some(content) = read_config_content(config_path)? else {
        return Ok(false);
    };
    // Status counts an ambiguous document as outdated. Installation
    // reports the specific conflict before publishing the reporter.
    Ok(super::json_edit::grok_hook_config_matches(&content, config_path, &expected_config)
        .unwrap_or(false))
}

fn opencode_tui_integration_is_valid(plugin_path: &Path, state_dir: &Path) -> InstallResult<bool> {
    let Some(config_dir) = plugin_path.parent().and_then(Path::parent) else {
        return Ok(false);
    };
    for asset in managed_assets(Target::Opencode).skip(1) {
        let mut path = config_dir.to_path_buf();
        for part in asset.path {
            path.push(part);
        }
        if !file_matches_asset(&path, asset.contents)? {
            return Ok(false);
        }
    }
    if !super::opencode_config::tui_plugin_is_configured(
        config_dir,
        super::OPENCODE_TUI_PLUGIN_SPEC,
    )? {
        return Ok(false);
    }
    super::opencode_config::cli_plugin_is_registered_or_deferred(
        config_dir,
        state_dir,
        super::OPENCODE_V2_TUI_PLUGIN_SPEC,
    )
}

/// `levels` directories up from `path` (1 is the parent).
fn ancestor(path: &Path, levels: usize) -> Option<&Path> {
    let mut current = path;
    for _ in 0..levels {
        current = current.parent()?;
    }
    Some(current)
}

// Registration reads use the same regular-file policy as install.
fn read_config_content(path: &Path) -> InstallResult<Option<String>> {
    super::file_ops::read_if_file(path)
}

/// An unchanged edit is the only current registration. Refusals, including
/// duplicate keys, propagate before the launcher can skip a current asset.
fn json_registration_current(
    path: &Path,
    edit: impl FnOnce(&str) -> InstallResult<String>,
) -> InstallResult<bool> {
    let Some(content) = read_config_content(path)? else {
        return Ok(false);
    };
    let updated = edit(&content)?;
    super::file_ops::check_file_size(path, updated.len())?;
    Ok(updated == content)
}

fn read_toml(path: &Path) -> InstallResult<Option<toml::Value>> {
    let Some(content) = read_config_content(path)? else {
        return Ok(None);
    };
    toml::from_str(&content)
        .map(Some)
        .map_err(|error| super::config_edit::toml_failure(path, &content, error.span()))
}

fn codex_hooks_feature_enabled(config_path: &Path) -> InstallResult<bool> {
    let feature_enabled = read_toml(config_path)?.and_then(|config| {
        config
            .get("features")
            .and_then(|features| features.get("hooks"))
            .and_then(toml::Value::as_bool)
    });
    Ok(feature_enabled == Some(true))
}

fn kimi_hooks_registered(
    config_path: &Path,
    timeout: Duration,
) -> InstallResult<bool> {
    let Some(content) = read_config_content(config_path)? else {
        return Ok(false);
    };
    // The registration comparison preserves TOML source text. Parse the full
    // file here so syntax errors inside the managed block are surfaced too.
    toml::from_str::<toml::Value>(&content)
        .map_err(|error| super::config_edit::toml_failure(config_path, &content, error.span()))?;
    super::config_edit::kimi_config_block_with_timeout_is_current(&content, timeout)
}

fn hook_registration_is_current(
    spec: &IntegrationSpec,
    hook_path: &Path,
    paths: &AgentIntegrationPaths,
) -> InstallResult<bool> {
    let Some(dir) = ancestor(hook_path, spec.primary_asset.path.len()) else {
        return Ok(false);
    };
    let registered = match spec.registration {
        Registration::DirectoryLoaded => true,
        Registration::Grok { file, timeout } => {
            grok_hook_config_is_valid(&dir.join("hooks").join(file), timeout)?
        }
        Registration::Opencode => {
            return opencode_tui_integration_is_valid(
                hook_path,
                &paths.opencode_state_directory()?,
            );
        }
        Registration::Kimi { file, timeout } => {
            kimi_hooks_registered(&dir.join(file), timeout)?
        }
        Registration::AntigravityCli { file, timeout } => {
            let expected_block = super::targets::antigravity_cli_hook_block_with_timeout(timeout)?;
            let path = dir.join(file);
            json_registration_current(&path, |content| {
                super::json_edit::install_block(
                    content,
                    &path,
                    super::ANTIGRAVITY_CLI_HOOK_BLOCK_NAME,
                    &expected_block,
                )
            })?
        }
        Registration::Codex {
            hooks,
            config,
            timeout,
            required_fields,
            event_policy,
            document_description,
            ..
        } => {
            let path = dir.join(hooks);
            json_registration_current(&path, |content| {
                super::json_edit::install_json(
                    content,
                    &path,
                    HooksRoot::HooksKey,
                    JsonShape::Nested(timeout).expected_events(spec.target, event_policy)?,
                    required_fields,
                    document_description,
                )
            })? && codex_hooks_feature_enabled(&dir.join(config))?
        }
        Registration::Json {
            file,
            root,
            shape,
            required_fields,
            event_policy,
            document_description,
            ..
        } => {
            let path = dir.join(file);
            json_registration_current(&path, |content| {
                super::json_edit::install_json(
                    content,
                    &path,
                    root,
                    shape.expected_events(spec.target, event_policy)?,
                    required_fields,
                    document_description,
                )
            })?
        }
    };
    Ok(registered)
}

fn file_matches_asset(path: &Path, asset: &str) -> InstallResult<bool> {
    Ok(super::file_ops::read_config_bytes(path)?
        .is_some_and(|content| content.as_slice() == asset.as_bytes()))
}

fn integration_state_for_path(path: &Path, expected_asset: &str) -> InstallResult<Option<bool>> {
    // Exact bytes are the sole asset identity; pin and bound every asset read.
    Ok(super::file_ops::read_config_bytes(path)?
        .map(|content| content.as_slice() == expected_asset.as_bytes()))
}

/// The status of the integration installed at `path`. A stat or read error on
/// its asset, or a stat, read or parse error on its registration config, is
/// returned. A missing registration reads `Outdated`, so the next install
/// repairs it.
fn integration_status_at_with_paths(
    target: shepr_agent::IntegrationTarget,
    path: PathBuf,
    paths: &AgentIntegrationPaths,
) -> Result<super::IntegrationStatus, InstallError> {
    let spec = spec_for(target);
    let expected_asset = spec.primary_asset.contents;
    let asset_current = integration_state_for_path(&path, expected_asset)?;
    let Some(asset_current) = asset_current else {
        return Ok(super::IntegrationStatus {
            target,
            path,
            state: super::IntegrationStatusKind::NotInstalled,
            outdated_reason: None,
        });
    };
    let registration_current = hook_registration_is_current(spec, &path, paths)?;
    let (state, outdated_reason) = match (asset_current, registration_current) {
        (true, true) => (super::IntegrationStatusKind::Current, None),
        (true, false) => (
            super::IntegrationStatusKind::Outdated,
            Some(IntegrationOutdatedReason::Registration),
        ),
        (false, true) => (
            super::IntegrationStatusKind::Outdated,
            Some(IntegrationOutdatedReason::Asset),
        ),
        (false, false) => (
            super::IntegrationStatusKind::Outdated,
            Some(IntegrationOutdatedReason::AssetAndRegistration),
        ),
    };

    Ok(super::IntegrationStatus {
        target,
        path,
        state,
        outdated_reason,
    })
}

#[cfg(test)]
pub(crate) fn integration_hook_timeout(target: Target) -> InstallResult<Duration> {
    spec_for(target).registration.timeout().ok_or_else(|| {
        InstallError::from(io::Error::other(format!(
            "{target:?} does not register timed hooks"
        )))
    })
}

#[cfg(test)]
pub(crate) fn integration_asset(target: Target) -> &'static str {
    spec_for(target).primary_asset.contents
}

/// `integration_status_at_with_paths` with the paths resolved from the
/// process environment.
#[cfg(test)]
pub(crate) fn integration_status_at(
    target: shepr_agent::IntegrationTarget,
    path: PathBuf,
) -> Result<super::IntegrationStatus, InstallError> {
    let paths = AgentIntegrationPaths::resolve();
    integration_status_at_with_paths(target, path, &paths)
}

/// One status per supported target, in descriptor order.
#[cfg(test)]
pub(crate) fn integration_status_rows(
    paths: &AgentIntegrationPaths,
) -> Vec<Result<super::IntegrationStatus, InstallError>> {
    Target::all()
        .map(|target| integration_status(paths, target))
        .collect()
}

#[cfg(test)]
mod registration_tests {
    use std::fs;

    use super::super::command::hook_command;
    use super::*;
    use crate::IntegrationStatusKind;
    use crate::types::InstallErrorKind;
    use shepr_agent::IntegrationTarget;

    #[test]
    fn antigravity_integration_uses_the_canonical_agent_label() {
        assert_eq!(
            IntegrationTarget::AntigravityCli.label(),
            shepr_agent::Agent::Antigravity.label()
        );
    }

    /// Status compares the installed files with the bundled bytes and the
    /// agent config with what install writes, so every target must read
    /// Current straight after its own install.
    #[test]
    fn every_target_reads_current_right_after_install() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let paths = AgentIntegrationPaths::resolve();
        for spec in Target::all().map(spec_for) {
            let label = spec.target.label();
            let agent_directory = agent_directory(&paths, spec.target).expect("test precondition");
            fs::create_dir_all(&agent_directory).expect("test precondition");
            super::super::targets::install(&paths, spec.target)
                .unwrap_or_else(|error| panic!("{label} install failed: {error}"));
            let status = integration_status(&paths, spec.target)
                .unwrap_or_else(|error| panic!("{label} status failed: {error}"));
            assert_eq!(status.state, IntegrationStatusKind::Current, "{label}");
        }
    }

    #[test]
    fn every_config_target_is_checked_before_any_asset_changes() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let paths = AgentIntegrationPaths::resolve();
        for target in Target::all() {
            let dir = target_directory(&paths, target).expect("target directory");
            let config_paths = registration(target).config_paths(&dir);
            let Some(config_path) = config_paths.first() else {
                continue;
            };
            fs::create_dir_all(agent_directory(&paths, target).expect("agent directory"))
                .expect("create agent directory");
            fs::create_dir_all(config_path).expect("occupy config with directory");
            let hook_path = target_path(&paths, target).expect("hook path");
            fs::create_dir_all(hook_path.parent().expect("hook parent"))
                .expect("create hook parent");
            fs::write(&hook_path, "previous hook").expect("write previous hook");

            assert!(
                super::super::targets::install(&paths, target).is_err(),
                "{target:?}"
            );
            assert_eq!(
                fs::read_to_string(&hook_path).expect("read previous hook"),
                "previous hook",
                "{target:?}"
            );
            assert!(
                super::super::file_ops::is_dir(config_path).expect("config remains a directory")
            );
        }
    }

    #[test]
    fn codex_prepares_both_configs_before_publishing_either_or_the_hook() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let paths = AgentIntegrationPaths::resolve();
        let dir = target_directory(&paths, Target::Codex).expect("Codex directory");
        fs::create_dir_all(&dir).expect("create Codex directory");
        let hook = target_path(&paths, Target::Codex).expect("hook path");
        let hooks = dir.join(super::super::CODEX_HOOKS_NAME);
        let config = dir.join(super::super::CODEX_CONFIG_NAME);
        fs::write(&hook, "previous hook").expect("write hook");
        fs::write(&hooks, "{}\n").expect("write hooks config");
        fs::write(&config, "[broken\n").expect("write malformed TOML config");

        assert!(super::super::targets::install(&paths, Target::Codex).is_err());
        assert_eq!(
            fs::read_to_string(hook).expect("read hook"),
            "previous hook"
        );
        assert_eq!(fs::read_to_string(hooks).expect("read hooks"), "{}\n");
        assert_eq!(
            fs::read_to_string(config).expect("read config"),
            "[broken\n"
        );
    }

    #[test]
    fn codex_disabled_hooks_are_refused_without_publishing_anything() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let paths = AgentIntegrationPaths::resolve();
        let dir = target_directory(&paths, Target::Codex).expect("Codex directory");
        fs::create_dir_all(&dir).expect("create Codex directory");
        let hook = target_path(&paths, Target::Codex).expect("hook path");
        let hooks = dir.join(super::super::CODEX_HOOKS_NAME);
        let config = dir.join(super::super::CODEX_CONFIG_NAME);
        let original = "model = \"x\"\n[features]\nhooks = false\ncodex_hooks = true\n";
        fs::write(&config, original).expect("write user's config");

        let error = super::super::targets::install(&paths, Target::Codex)
            .expect_err("explicit global opt-out must be respected");

        assert!(error.to_string().contains("features.hooks = false"));
        assert_eq!(fs::read_to_string(&config).expect("read config"), original);
        assert!(
            !hooks.try_exists().expect("stat hooks config"),
            "hooks config must not be published"
        );
        assert!(
            !hook.try_exists().expect("stat hook asset"),
            "hook asset must not be published"
        );
    }

    #[test]
    fn grok_refuses_to_overwrite_unreadable_or_unknown_commands() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let paths = AgentIntegrationPaths::resolve();
        let dir = target_directory(&paths, Target::Grok).expect("Grok directory");
        fs::create_dir_all(agent_directory(&paths, Target::Grok).expect("agent directory"))
            .expect("create Grok directory");
        super::super::targets::install(&paths, Target::Grok).expect("initial install");

        let config = dir.join("hooks").join(super::super::GROK_HOOK_CONFIG_NAME);
        fs::write(&config, "{ truncated").expect("corrupt owned hook config");
        let status = integration_status(&paths, Target::Grok).expect("status malformed config");
        assert_eq!(status.state, IntegrationStatusKind::Outdated);

        for input in [
            "{ truncated",
            r#"{"hooks":{"Start":[{"command":"keep"}]}}"#,
            r#"{"hooks":{"Start":[{"command":"keep"}]},"hooks":{}}"#,
        ] {
            fs::write(&config, input).expect("config");
            super::super::targets::install(&paths, Target::Grok).expect_err("ambiguous config");
            assert_eq!(fs::read_to_string(&config).expect("read config"), input);
        }
    }

    #[test]
    fn bundled_integration_specs_register_their_assets() {
        for spec in Target::all().map(spec_for) {
            assert!(spec.primary_asset.reporter.is_some());
            assert_eq!(
                spec.primary_asset.is_python3_shell(),
                !crate::events::hook_events(spec.target).is_empty(),
                "{:?} command registration and interpreter must agree",
                spec.target
            );
            assert!(
                !spec.primary_asset.contents.is_empty(),
                "{} must register its bundled assets",
                spec.target.label()
            );
        }
    }

    #[test]
    fn bundled_integration_assets_report_the_descriptor_identity() {
        for spec in Target::all().map(spec_for) {
            let agent = spec.target.agent();
            let source = agent
                .integration_source()
                .expect("integration targets must have a source");
            for (index, asset) in std::iter::once(&spec.primary_asset)
                .chain(spec.additional_assets.iter())
                .enumerate()
            {
                // OpenCode V2 re-exports the TUI reporter, so its identity lives in that asset.
                if matches!(asset.reporter.map(|r| r.kind), Some(Kind::TuiEntrypoint(_))) {
                    continue;
                }
                assert!(
                    asset.contents.contains(source),
                    "{} bundled asset {index} must report source {source:?}",
                    agent.label()
                );
                assert!(
                    asset.contents.lines().any(|line| {
                        line == format!("const SOURCE = \"{source}\";")
                            || line == format!("const source = \"{source}\";")
                            || line == format!("SOURCE = \"{source}\"")
                    }),
                    "{} bundled asset {index} must declare its source on a generated SOURCE line",
                    agent.label()
                );
            }
        }
    }

    #[test]
    fn unresolvable_integration_directories_are_reported_as_error_rows() {
        let env = shepr_test_support::IsolatedEnv::new();
        env.remove("HOME");
        let paths = crate::AgentIntegrationPaths::resolve();

        let rows = integration_status_rows(&paths);
        assert_eq!(
            rows.len(),
            IntegrationTarget::all().count(),
            "one row per target"
        );
        let errors = rows.iter().filter(|row| row.is_err()).count();
        assert!(errors > 0, "targets under HOME cannot resolve without it");
        // An unresolved directory is an error for the presence check too, so
        // auto-install logs it instead of reading the agent as absent.
        assert!(
            IntegrationTarget::all().any(|target| agent_present(&paths, target).is_err()),
            "presence under HOME cannot resolve without it"
        );
    }

    fn read_test_json(path: &Path) -> serde_json::Value {
        let bytes = fs::read(path).expect("read installed config");
        serde_json::from_slice(&bytes).expect("installed JSON")
    }

    #[test]
    fn config_status_readers_distinguish_missing_files_from_errors() {
        let dir = base("config-status-readers");
        let json_path = dir.join("settings.json");
        let toml_path = dir.join("config.toml");

        let json_status = || {
            json_registration_current(&json_path, |text| {
                super::super::json_edit::install_block(
                    text,
                    &json_path,
                    "shepr",
                    &serde_json::Value::Null,
                )
            })
        };
        assert!(!json_status().expect("missing JSON config"));
        assert!(
            read_toml(&toml_path)
                .expect("missing TOML config")
                .is_none()
        );

        fs::write(&json_path, "{ invalid json").expect("test precondition");
        let error = json_status().expect_err("invalid JSON must be reported");
        assert_eq!(error.kind(), InstallErrorKind::ConfigUnparseable);

        fs::write(&toml_path, "[broken\n").expect("test precondition");
        let error = read_toml(&toml_path).expect_err("invalid TOML must be reported");
        assert!(error.to_string().contains("cannot parse"));

        fs::remove_file(&json_path).expect("test precondition");
        fs::create_dir(&json_path).expect("test precondition");
        let error = json_status().expect_err("JSON read failure must be reported");
        assert_eq!(error.kind(), InstallErrorKind::NotRegularFile);
    }

    fn base(name: &str) -> PathBuf {
        shepr_test_support::ScratchDir::new(name).to_path_buf()
    }

    fn write_current_hook(target: IntegrationTarget, path: &Path) {
        fs::create_dir_all(path.parent().expect("test precondition")).expect("test precondition");
        let asset = integration_asset(target);
        fs::write(path, asset).expect("test precondition");
        if target == Target::Claude {
            fs::write(
                path.with_file_name("shepr-limits.py"),
                super::super::CLAUDE_LIMITS_ASSET,
            )
            .expect("limits");
        }
    }

    fn state(target: IntegrationTarget, hook: &Path) -> IntegrationStatusKind {
        integration_status_at(target, hook.to_path_buf())
            .expect("stat hook")
            .state
    }

    #[test]
    fn claude_hook_without_settings_entry_is_outdated() {
        let dir = base("claude");
        let hook = dir.join("hooks").join("shepr-agent-state.sh");
        write_current_hook(IntegrationTarget::Claude, &hook);
        assert_eq!(
            state(IntegrationTarget::Claude, &hook),
            IntegrationStatusKind::Outdated
        );
        assert_eq!(
            integration_status_at(IntegrationTarget::Claude, hook.clone())
                .expect("stat hook")
                .outdated_reason,
            Some(IntegrationOutdatedReason::Registration)
        );

        let settings_path = dir.join("settings.json");
        let target = Target::Claude;
        let installed = super::super::json_edit::install_claude_settings(
            "{}",
            &settings_path,
            integration_hook_timeout(target).expect("test precondition"),
        )
        .expect("test precondition");
        fs::write(&settings_path, installed).expect("test precondition");
        assert_eq!(
            state(IntegrationTarget::Claude, &hook),
            IntegrationStatusKind::Current
        );

        fs::write(&hook, "edited managed asset").expect("test precondition");
        assert_eq!(
            integration_status_at(IntegrationTarget::Claude, hook.clone())
                .expect("stat edited hook")
                .outdated_reason,
            Some(IntegrationOutdatedReason::Asset)
        );
        fs::write(&hook, integration_asset(Target::Claude)).expect("restore managed asset");

        // The user deleting the entry leaves the hook file current but inert.
        fs::write(&settings_path, "{\"hooks\":{}}").expect("test precondition");
        assert_eq!(
            state(IntegrationTarget::Claude, &hook),
            IntegrationStatusKind::Outdated
        );
        fs::write(&hook, "edited managed asset").expect("test precondition");
        assert_eq!(
            integration_status_at(IntegrationTarget::Claude, hook.clone())
                .expect("stat edited hook")
                .outdated_reason,
            Some(IntegrationOutdatedReason::AssetAndRegistration)
        );
        fs::write(&hook, integration_asset(Target::Claude)).expect("restore managed asset");
        fs::write(&settings_path, "{ not json").expect("test precondition");
        let error = integration_status_at(IntegrationTarget::Claude, hook.clone())
            .expect_err("invalid config must be reported");
        assert_eq!(error.kind(), InstallErrorKind::ConfigUnparseable);

        fs::remove_file(&settings_path).expect("test precondition");
        fs::create_dir(&settings_path).expect("test precondition");
        let error = integration_status_at(IntegrationTarget::Claude, hook)
            .expect_err("config read failure must be reported");
        assert_eq!(error.kind(), InstallErrorKind::NotRegularFile);
    }

    #[test]
    fn claude_command_outside_the_installed_shape_is_outdated() {
        let dir = base("claude-shape");
        let hook = dir.join("hooks").join("shepr-agent-state.sh");
        write_current_hook(IntegrationTarget::Claude, &hook);
        let settings_path = dir.join("settings.json");
        let command = hook_command(IntegrationTarget::Claude, Some("session"));
        let matcher = super::super::registration::claude_session_start_matcher();
        let write = |session_start: serde_json::Value| {
            let settings = serde_json::json!({ "statusLine":null, "hooks": { "SessionStart": session_start, "Stop": crate::claude_drive_hook("release") } });
            fs::write(&settings_path, settings.to_string()).expect("test precondition");
        };

        write(serde_json::json!([
            { "matcher": matcher, "hooks": [{ "type": "command", "command": command, "timeout": crate::limits::HOOK_TIMEOUT.as_secs() }] }
        ]));
        assert_eq!(
            state(IntegrationTarget::Claude, &hook),
            IntegrationStatusKind::Current
        );

        // Claude has no per-hook disable switch, so an unknown `disabled` field
        // does not stop the hook running and does not unregister it.
        write(serde_json::json!([{ "matcher": matcher, "hooks": [
            { "type": "command", "command": command, "timeout": crate::limits::HOOK_TIMEOUT.as_secs(), "disabled": true }
        ] }]));
        assert_eq!(
            state(IntegrationTarget::Claude, &hook),
            IntegrationStatusKind::Current
        );

        for session_start in [
            // An unrelated field of another hook carries the command string.
            serde_json::json!([{ "matcher": matcher, "hooks": [
                { "type": "command", "command": "echo keep", "description": command }
            ] }]),
            // The right hook under a group with another matcher.
            serde_json::json!([{ "matcher": "startup", "hooks": [
                { "type": "command", "command": command }
            ] }]),
        ] {
            write(session_start.clone());
            assert_eq!(
                state(IntegrationTarget::Claude, &hook),
                IntegrationStatusKind::Outdated,
                "{session_start}"
            );
        }
    }

    #[test]
    fn codex_needs_the_hooks_entry_and_the_feature_flag() {
        let dir = base("codex");
        let hook = dir.join(super::super::CODEX_HOOK_INSTALL_NAME);
        write_current_hook(IntegrationTarget::Codex, &hook);
        let entry = |action| {
            serde_json::json!([
                { "hooks": [{ "type": "command", "command": hook_command(IntegrationTarget::Codex, Some(action)), "timeout": super::super::HOOK_TIMEOUT.as_secs() }] }
            ])
        };
        let hooks_json = serde_json::json!({
            "hooks": {
                "SessionStart": entry("session"),
                "UserPromptSubmit": entry("working"),
                "Stop": entry("idle"),
                "Interrupt": entry("idle"),
            }
        });
        fs::write(dir.join("hooks.json"), hooks_json.to_string()).expect("test precondition");
        assert_eq!(
            state(IntegrationTarget::Codex, &hook),
            IntegrationStatusKind::Outdated
        );
        fs::write(
            dir.join("config.toml"),
            "model = \"x\"\n[features]\nhooks = true\n",
        )
        .expect("test precondition");
        assert_eq!(
            state(IntegrationTarget::Codex, &hook),
            IntegrationStatusKind::Current
        );
        fs::write(dir.join("config.toml"), "features.hooks = false\n").expect("test precondition");
        assert_eq!(
            state(IntegrationTarget::Codex, &hook),
            IntegrationStatusKind::Outdated
        );
    }

    #[test]
    fn kimi_needs_every_hook_table() {
        let dir = base("kimi");
        let hook = dir.join("hooks").join(super::super::KIMI_HOOK_INSTALL_NAME);
        write_current_hook(IntegrationTarget::Kimi, &hook);
        let config_path = dir.join("config.toml");
        let config = super::super::config_edit::build_kimi_config_with_hooks("")
            .expect("test precondition");
        fs::write(&config_path, &config).expect("test precondition");
        assert_eq!(
            state(IntegrationTarget::Kimi, &hook),
            IntegrationStatusKind::Current
        );
        // Keep the end marker so a missing table can be repaired.
        let truncated = config
            .rsplit_once("[[hooks]]")
            .map(|(head, _)| format!("{head}{}\n", crate::KIMI_CONFIG_BLOCK_END))
            .expect("test precondition");
        fs::write(&config_path, truncated).expect("test precondition");
        assert_eq!(
            state(IntegrationTarget::Kimi, &hook),
            IntegrationStatusKind::Outdated
        );
    }

    #[test]
    fn kimi_status_rejects_and_install_removes_stale_managed_event() {
        let env = shepr_test_support::IsolatedEnv::new();
        let dir = env.home().join(".kimi-code");
        fs::create_dir_all(&dir).expect("test precondition");
        let paths = AgentIntegrationPaths::resolve();
        super::super::targets::install(&paths, IntegrationTarget::Kimi).expect("install");

        let status = integration_status(&paths, IntegrationTarget::Kimi).expect("status");
        assert_eq!(status.state, IntegrationStatusKind::Current);
        let config_path = dir.join(super::super::KIMI_CONFIG_NAME);
        let config = fs::read_to_string(&config_path).expect("test precondition");
        let stale_registration = format!(
            "[[hooks]]\nevent = \"OldEvent\"\ncommand = {}\ntimeout = {}\n\n{}",
            super::super::config_edit::toml_basic_string(&hook_command(
                IntegrationTarget::Kimi,
                Some("session"),
            )),
            super::super::HOOK_TIMEOUT.as_secs(),
            super::super::KIMI_CONFIG_BLOCK_END,
        );
        let stale = config.replace(super::super::KIMI_CONFIG_BLOCK_END, &stale_registration);
        assert_ne!(stale, config, "test precondition");
        fs::write(&config_path, stale).expect("test precondition");
        assert_eq!(
            integration_status(&paths, IntegrationTarget::Kimi)
                .expect("status")
                .state,
            IntegrationStatusKind::Outdated
        );

        super::super::targets::install(&paths, IntegrationTarget::Kimi).expect("reinstall");
        assert_eq!(
            integration_status(&paths, IntegrationTarget::Kimi)
                .expect("status")
                .state,
            IntegrationStatusKind::Current
        );
        assert!(
            !fs::read_to_string(&config_path)
                .expect("test precondition")
                .contains("OldEvent")
        );
    }

    #[test]
    fn kimi_status_and_install_reject_a_hook_outside_the_managed_block() {
        let env = shepr_test_support::IsolatedEnv::new();
        let dir = env.home().join(".kimi-code");
        fs::create_dir_all(&dir).expect("test precondition");
        let paths = AgentIntegrationPaths::resolve();
        super::super::targets::install(&paths, IntegrationTarget::Kimi).expect("install");

        let config_path = dir.join(super::super::KIMI_CONFIG_NAME);
        let config = fs::read_to_string(&config_path).expect("test precondition");
        let external_hook = format!(
            "[[hooks]]\nevent = \"SessionStart\"\ncommand = {}\ntimeout = {}\n\n",
            super::super::config_edit::toml_basic_string(&hook_command(
                IntegrationTarget::Kimi,
                Some("session")
            )),
            super::super::HOOK_TIMEOUT.as_secs()
        );
        let config_with_external_hook = format!("{external_hook}{config}");
        fs::write(&config_path, &config_with_external_hook).expect("test precondition");

        let status_error = integration_status(&paths, IntegrationTarget::Kimi)
            .expect_err("status must explain the conflict");
        assert_eq!(
            status_error.kind(),
            crate::types::InstallErrorKind::ManagedBlockConflict
        );
        let error = super::super::targets::install(&paths, IntegrationTarget::Kimi)
            .expect_err("an unmarked shepr hook must not be installed twice")
            .to_string();
        assert_eq!(status_error.to_string(), error);
        assert!(error.contains("outside its managed block"), "{error}");
        assert_eq!(
            fs::read_to_string(&config_path).expect("test precondition"),
            config_with_external_hook
        );
    }

    #[test]
    fn mastracode_checks_flat_top_level_events() {
        let dir = base("mastracode");
        let hook = dir
            .join("hooks")
            .join(super::super::MASTRACODE_HOOK_INSTALL_NAME);
        write_current_hook(IntegrationTarget::Mastracode, &hook);
        let mut document = serde_json::Map::new();
        let timeout_millis = super::super::registration::timeout_millis(super::super::HOOK_TIMEOUT)
            .expect("test precondition");
        for event_spec in crate::events::hook_events(IntegrationTarget::Mastracode) {
            let Some(action) = event_spec.action else {
                continue;
            };
            document.insert(
                event_spec.event.to_string(),
                serde_json::json!([{ "type": "command", "command": hook_command(IntegrationTarget::Mastracode, Some(action.as_str())), "timeout": timeout_millis, "description": super::super::config_edit::MASTRACODE_HOOK_DESCRIPTION }]),
            );
        }
        fs::write(
            dir.join("hooks.json"),
            serde_json::Value::Object(document.clone()).to_string(),
        )
        .expect("test precondition");
        assert_eq!(
            state(IntegrationTarget::Mastracode, &hook),
            IntegrationStatusKind::Current
        );
        document.remove("Stop");
        fs::write(
            dir.join("hooks.json"),
            serde_json::Value::Object(document).to_string(),
        )
        .expect("test precondition");
        assert_eq!(
            state(IntegrationTarget::Mastracode, &hook),
            IntegrationStatusKind::Outdated
        );
    }

    #[test]
    fn install_with_unparseable_config_writes_no_hook() {
        let env = shepr_test_support::IsolatedEnv::new();

        let claude = base("claude-malformed");
        fs::write(claude.join("settings.json"), "{ not json").expect("test precondition");
        env.set("CLAUDE_CONFIG_DIR", &claude);
        let result = super::super::targets::install(
            &super::super::env::AgentIntegrationPaths::resolve(),
            IntegrationTarget::Claude,
        );
        assert!(result.is_err());
        assert!(
            !claude
                .join("hooks")
                .join(super::super::CLAUDE_HOOK_INSTALL_NAME)
                .try_exists()
                .expect("stat hook")
        );

        let codex = base("codex-malformed");
        fs::write(codex.join("hooks.json"), "[1,").expect("test precondition");
        env.set("CODEX_HOME", &codex);
        let result = super::super::targets::install(
            &super::super::env::AgentIntegrationPaths::resolve(),
            IntegrationTarget::Codex,
        );
        assert!(result.is_err());
        assert!(
            !codex
                .join(super::super::CODEX_HOOK_INSTALL_NAME)
                .try_exists()
                .expect("stat hook")
        );

        let copilot = base("copilot-malformed");
        fs::write(copilot.join("settings.json"), "{\"hooks\": []}").expect("test precondition");
        env.set("COPILOT_HOME", &copilot);
        let result = super::super::targets::install(
            &super::super::env::AgentIntegrationPaths::resolve(),
            IntegrationTarget::Copilot,
        );
        assert!(result.is_err());
        assert!(!copilot.join("hooks").try_exists().expect("stat hooks dir"));
    }

    /// For every JSON-registered target: a fresh install reads Current, a
    /// hand-edited entry (moved under another matcher) reads Outdated, and a
    /// reinstall repairs it back to Current. An unknown `disabled` field does
    /// not unregister the hook, since none of these agents honours one.
    #[test]
    fn install_repairs_every_registration_status_rejects() {
        use super::super::targets;

        type Install = fn(&super::super::env::AgentIntegrationPaths) -> InstallResult<()>;
        let env = shepr_test_support::IsolatedEnv::new();
        let home = env.home();
        let cases: [(IntegrationTarget, &[&str], &str, HooksRoot, Install); 7] = [
            (
                IntegrationTarget::Claude,
                &[".claude"],
                "settings.json",
                HooksRoot::HooksKey,
                |paths| targets::install(paths, IntegrationTarget::Claude).map(|_| ()),
            ),
            (
                IntegrationTarget::Codex,
                &[".codex"],
                "hooks.json",
                HooksRoot::HooksKey,
                |paths| targets::install(paths, IntegrationTarget::Codex).map(|_| ()),
            ),
            (
                IntegrationTarget::Copilot,
                &[".copilot"],
                "settings.json",
                HooksRoot::HooksKey,
                |paths| targets::install(paths, IntegrationTarget::Copilot).map(|_| ()),
            ),
            (
                IntegrationTarget::Devin,
                &[".config", "devin"],
                "config.json",
                HooksRoot::HooksKey,
                |paths| targets::install(paths, IntegrationTarget::Devin).map(|_| ()),
            ),
            (
                IntegrationTarget::Droid,
                &[".factory"],
                "settings.json",
                HooksRoot::HooksKey,
                |paths| targets::install(paths, IntegrationTarget::Droid).map(|_| ()),
            ),
            (
                IntegrationTarget::Cursor,
                &[".cursor"],
                "hooks.json",
                HooksRoot::HooksKey,
                |paths| targets::install(paths, IntegrationTarget::Cursor).map(|_| ()),
            ),
            (
                IntegrationTarget::Mastracode,
                &[".mastracode"],
                "hooks.json",
                HooksRoot::Document,
                |paths| targets::install(paths, IntegrationTarget::Mastracode).map(|_| ()),
            ),
        ];

        for (target, dir_parts, config_name, root, install) in cases {
            let dir = dir_parts
                .iter()
                .fold(home.clone(), |dir, part| dir.join(part));
            fs::create_dir_all(&dir).expect("test precondition");
            let paths = super::super::env::AgentIntegrationPaths::resolve();
            let status = || {
                integration_status_rows(&paths)
                    .into_iter()
                    .filter_map(Result::ok)
                    .find(|status| status.target == target)
                    .expect("status row")
            };
            let config_path = dir.join(config_name);
            // Apply `edit` to every event entry that carries this hook.
            let edit_entries = |edit: &dyn Fn(&mut serde_json::Map<String, serde_json::Value>)| {
                // Registered commands resolve the hook's directory when they
                // run, so they name the managed file, not its absolute path.
                let hook = status()
                    .path
                    .file_name()
                    .expect("managed hook file name")
                    .to_string_lossy()
                    .into_owned();
                let mut document = read_test_json(&config_path);
                let events = match root {
                    HooksRoot::HooksKey => document.get_mut("hooks"),
                    HooksRoot::Document => Some(&mut document),
                }
                .and_then(serde_json::Value::as_object_mut)
                .expect("test precondition");
                for entries in events
                    .values_mut()
                    .filter_map(serde_json::Value::as_array_mut)
                {
                    for entry in entries {
                        if entry.to_string().contains(&hook) {
                            edit(entry.as_object_mut().expect("test precondition"));
                        }
                    }
                }
                fs::write(&config_path, document.to_string()).expect("test precondition");
            };

            install(&paths).expect("install");
            assert_eq!(status().state, IntegrationStatusKind::Current, "{target:?}");

            let original = fs::read_to_string(&config_path).expect("installed JSON");
            let duplicate = original.replacen('{', r#"{"hooks":{},"hooks":{},"#, 1);
            fs::write(&config_path, &duplicate).expect("duplicate keys");
            assert!(integration_status(&paths, target).is_err());
            install(&paths).expect_err("ambiguous document");
            assert_eq!(
                fs::read_to_string(&config_path).expect("unchanged"),
                duplicate
            );
            fs::write(&config_path, original).expect("restore JSON");

            edit_entries(&|entry| {
                entry.insert("disabled".to_owned(), serde_json::Value::Bool(true));
            });
            assert_eq!(status().state, IntegrationStatusKind::Current, "{target:?}");

            edit_entries(&|entry| {
                entry.insert("matcher".to_owned(), "hand-edited".into());
            });
            assert_eq!(
                status().state,
                IntegrationStatusKind::Outdated,
                "{target:?}"
            );

            install(&paths).expect("reinstall");
            assert_eq!(status().state, IntegrationStatusKind::Current, "{target:?}");
            let document = fs::read_to_string(&config_path).expect("test precondition");
            assert!(!document.contains("hand-edited"), "{target:?}: {document}");

            let descriptor_action = crate::events::hook_events(target)
                .first()
                .and_then(|event| event.action)
                .map(crate::events::IntegrationHookAction::as_str);
            let stale_command = super::super::command::hook_command(target, descriptor_action);
            let stale_entry = match target {
                IntegrationTarget::Claude
                | IntegrationTarget::Codex
                | IntegrationTarget::Devin
                | IntegrationTarget::Droid => serde_json::json!({
                    "matcher": "previous matcher",
                    "hooks": [{
                        "type": "command",
                        "command": stale_command,
                        "timeout": 5,
                    }],
                }),
                IntegrationTarget::Copilot => serde_json::json!({
                    "type": "command",
                    "bash": stale_command,
                    "timeoutSec": 5,
                }),
                IntegrationTarget::Cursor => serde_json::json!({"command": stale_command}),
                IntegrationTarget::Mastracode => serde_json::json!({
                    "type": "command",
                    "command": stale_command,
                    "timeout": 5,
                    "description": super::super::config_edit::MASTRACODE_HOOK_DESCRIPTION,
                }),
                _ => unreachable!("only JSON hook targets are listed"),
            };
            let mut document = read_test_json(&config_path);
            let events = match root {
                HooksRoot::HooksKey => document.get_mut("hooks"),
                HooksRoot::Document => Some(&mut document),
            }
            .and_then(serde_json::Value::as_object_mut)
            .expect("test precondition");
            events
                .entry("PreviousEvent".to_owned())
                .or_insert_with(|| serde_json::json!([]))
                .as_array_mut()
                .expect("test precondition")
                .push(stale_entry);
            fs::write(&config_path, document.to_string()).expect("test precondition");
            assert_eq!(
                status().state,
                IntegrationStatusKind::Outdated,
                "{target:?}"
            );

            install(&paths).expect("reinstall removes stale event registrations");
            assert_eq!(status().state, IntegrationStatusKind::Current, "{target:?}");
            let document = read_test_json(&config_path);
            let events = match root {
                HooksRoot::HooksKey => document.get("hooks"),
                HooksRoot::Document => Some(&document),
            }
            .and_then(serde_json::Value::as_object)
            .expect("test precondition");
            assert!(!events.contains_key("PreviousEvent"), "{target:?}");
        }
    }

    #[test]
    fn every_target_has_its_exhaustive_spec() {
        for target in IntegrationTarget::all() {
            assert_eq!(spec_for(target).target, target);
        }
    }

    #[test]
    fn agent_presence_is_the_agent_config_directory() {
        let env = shepr_test_support::IsolatedEnv::new();
        let home = env.home();
        let paths = super::super::env::AgentIntegrationPaths::resolve();
        for target in IntegrationTarget::all() {
            assert!(
                !agent_present(&paths, target).expect("presence resolves"),
                "{target:?} is absent in a fresh home"
            );
        }

        // Pi's agent directory exists but its extensions directory does not:
        // the agent is present, and install creates `extensions`.
        fs::create_dir_all(home.join(".pi").join("agent")).expect("test precondition");
        fs::create_dir_all(home.join(".claude")).expect("test precondition");
        let paths = super::super::env::AgentIntegrationPaths::resolve();
        assert!(agent_present(&paths, IntegrationTarget::Pi).expect("presence resolves"));
        assert!(agent_present(&paths, IntegrationTarget::Claude).expect("presence resolves"));
        assert!(!agent_present(&paths, IntegrationTarget::Codex).expect("presence resolves"));
    }

    #[test]
    fn plugin_directory_targets_need_only_the_file() {
        let dir = base("pi");
        let plugin = dir.join("extensions").join("shepr-agent-state.ts");
        write_current_hook(IntegrationTarget::Pi, &plugin);
        assert_eq!(
            state(IntegrationTarget::Pi, &plugin),
            IntegrationStatusKind::Current
        );
    }
}
