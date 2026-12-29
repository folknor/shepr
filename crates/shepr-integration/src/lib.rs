//! Agent integration installer: the bundled hook assets and the edits that
//! register them in each agent's own config.

use crate::limits::HOOK_TIMEOUT;

mod actions;
mod atomic_replace;
mod command;
mod config_edit;
mod config_file;
mod env;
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
pub(crate) use types::{IntegrationStatus, IntegrationStatusKind};

const PI_EXTENSION_INSTALL_NAME: &str = "shepr-agent-state.ts";
const PI_EXTENSION_ASSET: &str = include_str!("assets/pi/shepr-agent-state.ts");
const OMP_EXTENSION_INSTALL_NAME: &str = "shepr-omp-agent-state.ts";
const OMP_EXTENSION_ASSET: &str = include_str!("assets/omp/shepr-agent-state.ts");
// Claude retains the original basename for existing registrations. Other shell
// reporters need distinct names even when hosts alias their hook directories.
// Bundle source filenames are independent of these runtime destinations.
const SHELL_HOOK_INSTALL_NAME: &str = "shepr-agent-state.sh";
/// Only this interactive invocation gets the completion reporter.
pub fn codex_drive_notify() -> String {
    let code = concat!(
        include_str!("drive_common.py"),
        include_str!("codex_notify.py")
    );
    let command = serde_json::json!(["/usr/bin/python3", "-I", "-c", code]);
    format!("notify={command}")
}

/// Claude executes this hook without terminal input. Dev launches carry it
/// in process-local settings, leaving the user's config untouched.
pub fn claude_drive_hook(profile: &str) -> serde_json::Value {
    let code = concat!(include_str!("drive_common.py"), include_str!("drive.py"));
    serde_json::json!([{"hooks":[{
        "type":"command",
        "command": format!("# shepr:claude-drive\nexec /usr/bin/python3 -I -c {} {}", shepr_core::shell_quote::quote(code), shepr_core::shell_quote::quote(profile)),
        "asyncRewake":true,
        "timeout":86400
    }]}])
}

const CLAUDE_HOOK_INSTALL_NAME: &str = SHELL_HOOK_INSTALL_NAME;
const CLAUDE_LIMITS_ASSET: &str = include_str!("claude_limits.py");
const CLAUDE_HOOK_ASSET: &str = include_str!("assets/claude/shepr-agent-state.sh");
const CODEX_HOOK_INSTALL_NAME: &str = "shepr-codex-state.sh";
const CODEX_HOOK_ASSET: &str = include_str!("assets/codex/shepr-agent-state.sh");
const KIMI_HOOK_INSTALL_NAME: &str = "shepr-kimi-state.sh";
const KIMI_HOOK_ASSET: &str = include_str!("assets/kimi/shepr-agent-state.sh");
const KIMI_CONFIG_BLOCK_BEGIN: &str = "# >>> shepr kimi integration";
const KIMI_CONFIG_BLOCK_END: &str = "# <<< shepr kimi integration";
const COPILOT_HOOK_INSTALL_NAME: &str = "shepr-copilot-state.sh";
const COPILOT_HOOK_ASSET: &str = include_str!("assets/copilot/shepr-agent-state.sh");
const DEVIN_HOOK_INSTALL_NAME: &str = "shepr-devin-state.sh";
const DEVIN_HOOK_ASSET: &str = include_str!("assets/devin/shepr-agent-state.sh");
const DROID_HOOK_INSTALL_NAME: &str = "shepr-droid-state.sh";
const DROID_HOOK_ASSET: &str = include_str!("assets/droid/shepr-agent-state.sh");
const OPENCODE_PLUGIN_INSTALL_NAME: &str = "shepr-agent-state.js";
const OPENCODE_PLUGIN_ASSET: &str = include_str!("assets/opencode/shepr-agent-state.js");
const OPENCODE_TUI_PLUGIN_INSTALL_NAME: &str = "shepr-tui-session.js";
const OPENCODE_TUI_PLUGIN_SPEC: &str = "./shepr-tui-session.js";
const OPENCODE_TUI_PLUGIN_ASSET: &str = include_str!("assets/opencode/shepr-tui-session.js");
const OPENCODE_V2_TUI_PLUGIN_DIR: &str = "shepr-opencode";
const OPENCODE_V2_TUI_PLUGIN_SPEC: &str = "./shepr-opencode";
const OPENCODE_V2_TUI_PLUGIN_ASSET: &str = include_str!("assets/opencode/tui.js");
const KILO_PLUGIN_INSTALL_NAME: &str = "shepr-agent-state.js";
const KILO_PLUGIN_ASSET: &str = include_str!("assets/kilo/shepr-agent-state.js");
const CURSOR_HOOK_INSTALL_NAME: &str = "shepr-cursor-state.sh";
const CURSOR_HOOK_ASSET: &str = include_str!("assets/cursor/shepr-agent-state.sh");
const ANTIGRAVITY_CLI_HOOK_INSTALL_NAME: &str = "shepr-antigravity-cli-state.sh";
const ANTIGRAVITY_CLI_HOOK_ASSET: &str =
    include_str!("assets/antigravity_cli/shepr-agent-state.sh");
/// Antigravity CLI keys `hooks.json` by hook name, so every Shepr entry lives
/// under one Shepr-owned block that install rewrites.
const ANTIGRAVITY_CLI_HOOK_BLOCK_NAME: &str = "shepr";
const MASTRACODE_HOOK_INSTALL_NAME: &str = "shepr-mastracode-state.sh";
const MASTRACODE_HOOK_ASSET: &str = include_str!("assets/mastracode/shepr-agent-state.sh");
const GROK_HOOK_INSTALL_NAME: &str = "shepr-grok-state.sh";
const GROK_HOOK_ASSET: &str = include_str!("assets/grok/shepr-agent-state.sh");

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
// Those shared facts are written once, in `bundle.rs` and the agent descriptor
// table, and generated into each asset as a preamble for its language: shell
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
