//! Agent integration installer: the bundled hook assets and the edits that
//! register them in each agent's own config.

use crate::limits::HOOK_TIMEOUT;

// The target comes from the enclosing installation row. Use the same literal
// for the embedded bytes and the file the generator and contract tests open.
macro_rules! reporter {
    ($asset:literal, $kind:expr, $path:expr, $role:expr,) => {
        ManagedAsset {
            contents: include_str!(concat!("assets/", $asset)),
            path: $path,
            role: $role,
            reporter: Some(Reporter {
                asset: $asset,
                kind: $kind,
            }),
        }
    };
}

mod actions;
mod atomic_replace;
mod command;
mod config_edit;
mod config_file;
mod env;
mod events;
mod file_ops;
mod json_edit;
mod limits;
mod logging;
mod opencode_config;
mod registration;
mod registry;
mod targets;
mod types;

pub use actions::install_present_integrations;
pub use env::AgentIntegrationPaths;
pub use limits::DRIVE_IO;
pub use registry::{Reporter, bundled_reporters};
pub(crate) use types::{IntegrationStatus, IntegrationStatusKind};

const PI_EXTENSION_INSTALL_NAME: &str = "shepr-agent-state.ts";
const OMP_EXTENSION_INSTALL_NAME: &str = "shepr-omp-agent-state.ts";

/// Linux abstract socket name before the single-use offer.
pub const DRIVE_ADDRESS: &str = "\0shepr-drive-";
const TAG_START: &str = "[shepr ";
const TAG_END: &str = "] ";

/// The server retains this exact string until receipt. A hook can only
/// recognise the envelope and must never forward an arbitrary draft.
pub fn tagged_prompt(id: &str, text: &str) -> String {
    format!("{TAG_START}{id}{TAG_END}{text}")
}

/// JSON strings and integers are also Python literals. Keep both commands
/// standalone, including when the installer and agent have different homes.
fn drive_code(target: shepr_agent::IntegrationTarget, script: &str) -> String {
    use shepr_core::env::{ChildEnv, EnvVar, SHEPR_ENV_IN_PANE};
    use shepr_core::limits::{DRIVE_OFFER_BYTES, MAX_CLIENT_REQUEST_BYTES, MAX_DRIVE_PROMPT_BYTES};

    let contract = serde_json::json!({
        "tag": TAG_START, "separator": TAG_END, "prompt_bytes": MAX_DRIVE_PROMPT_BYTES,
        "address": DRIVE_ADDRESS, "offer_bytes": DRIVE_OFFER_BYTES,
        "request_bytes": MAX_CLIENT_REQUEST_BYTES, "source": target.source(),
        "socket": EnvVar::SheprSocketPath.name(), "pane": ChildEnv::SheprPaneId.name(),
        "profile": EnvVar::SheprBuildProfile.name(), "env": EnvVar::SheprEnv.name(),
        "inside": SHEPR_ENV_IN_PANE, "worker": ChildEnv::HrafnarWorkerRun.name(),
        "api_wait": DRIVE_IO.as_secs() + 1, "accept_wait": DRIVE_IO.as_secs() + 2,
        "lifetime": limits::DRIVE_WAIT_SECONDS,
    });
    format!(
        "DRIVE = {contract}\n{}\n{script}",
        include_str!("drive_common.py")
    )
}

/// Only this interactive invocation gets the completion reporter.
pub fn codex_drive_notify() -> String {
    let code = drive_code(
        shepr_agent::IntegrationTarget::Codex,
        include_str!("codex_notify.py"),
    );
    let command = serde_json::json!(["/usr/bin/python3", "-I", "-c", code]);
    format!("notify={command}")
}

const CLAUDE_DRIVE_MARKER: &str = "# shepr:claude-drive\n";

/// Claude executes this hook without terminal input. Dev launches carry it
/// in process-local settings, leaving the user's config untouched.
pub fn claude_drive_hook(profile: shepr_paths::BuildProfile) -> serde_json::Value {
    let code = drive_code(
        shepr_agent::IntegrationTarget::Claude,
        include_str!("drive.py"),
    );
    serde_json::json!([{"hooks":[{
        "type":"command",
        "command": format!("{CLAUDE_DRIVE_MARKER}exec /usr/bin/python3 -I -c {} {}", shepr_core::shell_quote::quote(&code), profile.marker()),
        "asyncRewake":true,
        "timeout":limits::DRIVE_STOP_SECONDS
    }]}])
}

// Never sweep this basename from another target's directory. Aliased
// directories can put Claude's live reporter there. Neither the name nor
// matching shipped bytes prove who wrote a file or who still runs it.
const CLAUDE_HOOK_INSTALL_NAME: &str = "shepr-agent-state.sh";
const CLAUDE_LIMITS_ASSET: &str = include_str!("claude_limits.py");
const CODEX_HOOK_INSTALL_NAME: &str = "shepr-codex-state.sh";
const KIMI_HOOK_INSTALL_NAME: &str = "shepr-kimi-state.sh";
const KIMI_CONFIG_BLOCK_BEGIN: &str = "# >>> shepr kimi integration";
const KIMI_CONFIG_BLOCK_END: &str = "# <<< shepr kimi integration";
const COPILOT_HOOK_INSTALL_NAME: &str = "shepr-copilot-state.sh";
const DEVIN_HOOK_INSTALL_NAME: &str = "shepr-devin-state.sh";
const DROID_HOOK_INSTALL_NAME: &str = "shepr-droid-state.sh";
const OPENCODE_PLUGIN_INSTALL_NAME: &str = "shepr-agent-state.js";
const OPENCODE_TUI_PLUGIN_INSTALL_NAME: &str = "shepr-tui-session.js";
const OPENCODE_TUI_PLUGIN_SPEC: &str = "./shepr-tui-session.js";
const OPENCODE_V2_TUI_PLUGIN_DIR: &str = "shepr-opencode";
const OPENCODE_V2_TUI_PLUGIN_SPEC: &str = "./shepr-opencode";
const KILO_PLUGIN_INSTALL_NAME: &str = "shepr-agent-state.js";
const CURSOR_HOOK_INSTALL_NAME: &str = "shepr-cursor-state.sh";
const ANTIGRAVITY_CLI_HOOK_INSTALL_NAME: &str = "shepr-antigravity-cli-state.sh";
/// Antigravity CLI keys `hooks.json` by hook name, so every Shepr entry lives
/// under one Shepr-owned block that install rewrites.
const ANTIGRAVITY_CLI_HOOK_BLOCK_NAME: &str = "shepr";
const MASTRACODE_HOOK_INSTALL_NAME: &str = "shepr-mastracode-state.sh";
const GROK_HOOK_INSTALL_NAME: &str = "shepr-grok-state.sh";

// Hook assets deliver reports best-effort and discard failures, because the
// host agent may show a failing hook to the operator. The server refuses a
// report for a pane it does not know or from a `source` that is not a
// supported integration's; the hook drops that refusal like any other failure.
//
// Every asset opens the API socket itself and builds one envelope shape: the
// pane gate (a release pane with a socket and a pane id), a single JSON
// request line whose `id` is `<source>:<seq>`, the report's own `source` and
// `seq` params, and a bounded wait on the socket for the reply. The OpenCode
// TUI plugin's session selection report is the one report with no `seq`
// param: its id takes a clock reading in the seq's unit instead (microseconds
// for every JavaScript reporter, nanoseconds for the shell and Python hooks),
// so the id keeps the `<source>:<seq>` shape.
//
// Those shared facts are written once, in `bundle.rs`, the registry and
// the agent and event tables, and generated into each asset as a preamble for its language: shell
// and Python for the hooks, JavaScript for the OpenCode and Kilo plugins and
// the OpenCode TUI plugin, TypeScript for the Pi and OMP extensions. What
// differs by agent is only its decoder, which turns that agent's own
// lifecycle payload into a report and is appended to the preamble.
//
// The files under `assets/` are that generated output, committed because the
// bun tests and the server crate's `agent_integration_contract_tests` module
// run them from disk, and the installer ships those exact bytes. The tests in
// `bundle.rs` fail when one is stale and hold the decoders to spelling none
// of the envelope; the server crate's tests replay each asset's scripted
// reports through the server's report validation. Hooks write directly to the
// server socket, so no reporter command belongs in the CLI.

// Each agent's own config files, named once. The `IntegrationSpec` rows list
// them for the registration check, and install joins the same constants, so
// the two can never spell a file differently.
const CLAUDE_SETTINGS_NAME: &str = "settings.json";
const CODEX_HOOKS_NAME: &str = "hooks.json";
const CODEX_CONFIG_NAME: &str = "config.toml";
const COPILOT_SETTINGS_NAME: &str = "settings.json";
const DEVIN_CONFIG_NAME: &str = "config.json";
const DROID_SETTINGS_NAME: &str = "settings.json";
const KIMI_CONFIG_NAME: &str = "config.toml";
const OPENCODE_TUI_CONFIG_NAME: &str = "tui.jsonc";
const OPENCODE_LEGACY_TUI_CONFIG_NAME: &str = "tui.json";
const OPENCODE_CLI_CONFIG_NAME: &str = "cli.json";
const CURSOR_HOOKS_NAME: &str = "hooks.json";
const MASTRACODE_HOOKS_NAME: &str = "hooks.json";
const ANTIGRAVITY_CLI_HOOKS_NAME: &str = "hooks.json";
/// Lives in Grok's `hooks` directory beside the hook script, not in the
/// agent's config directory like the other names here.
const GROK_HOOK_CONFIG_NAME: &str = "shepr.json";

#[cfg(test)]
mod bundle;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
