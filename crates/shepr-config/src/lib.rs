mod agent;
pub mod claude;
mod diagnostic;
mod io;
mod keybinding_table;
mod keybinds;
mod limits;
mod machine;
mod model;
pub mod projects;
mod shell;
mod sidebar;
mod validated;

pub use self::agent::ConfigAgent;
pub use self::limits::{
    DEFAULT_HEADLESS_COLS, DEFAULT_HEADLESS_ROWS, DEFAULT_SCROLLBACK_LIMIT_BYTES,
};
pub use self::machine::{
    DEFAULT_LOCAL_HUE, LocalConfig, MachineConfig, MachineLabel, MachineLabelError, SshTarget,
    SshTargetError,
};
/// Role-specific raw values. Runtime code receives a [`ValidatedClientConfig`]
/// or [`ValidatedServerConfig`], constructed through validation at launch or
/// through that role's `validate`.
pub use self::model::{ClientConfig, ServerConfig};
pub use self::{
    diagnostic::{ConfigDiagnostic, ConfigDiagnosticKind, ConfigKeyPath, ConfigKeyPathSegment},
    io::{FleetRoute, FleetRoutes, load_client_validated, load_server_validated},
    keybinding_table::HelpGroup,
    keybinds::{
        ActionKeybinds, BindingConfig, IndexedKeybind, IndexedRange, Keybinds, LiveKeybindConfig,
        format_key_chord, parse_key_chord,
    },
    model::{NewTerminalCwdConfig, SidebarBounds, SidebarWidth},
    sidebar::{
        AgentSidebarToken, AgentSidebarTokenKind, AgentsSidebarConfig, SidebarConfig,
        SidebarTokenRendering, SidebarTokenRule, SidebarTokenSpec, SidebarTokenStyle,
        SpaceSidebarToken, SpaceSidebarTokenKind, SpacesSidebarConfig,
    },
    validated::{
        ConfigProvenance, NewTerminalCwd, Setting, ValidatedClientConfig, ValidatedClientUiConfig,
        ValidatedExperimentalConfig, ValidatedServerConfig, ValidatedServerUiConfig,
        ValidatedSessionConfig, ValidatedTerminalConfig,
    },
};

pub const DEFAULT_CLIENT_CONFIG: &str = include_str!("default-client.toml");
pub const DEFAULT_SERVER_CONFIG: &str = include_str!("default-server.toml");

/// Absolute like resolved launch paths, and identical across calls, so two
/// test configs compare equal.
/// The root cannot be created by an unprivileged user: a test that writes
/// through these paths fails instead of leaving files in a shared location.
#[cfg(test)]
pub(crate) fn test_paths() -> shepr_paths::AppPaths {
    let root = std::path::Path::new("/nonexistent/shepr-test-config");
    shepr_paths::AppPaths::rooted_at(root, Some(root), None).expect("short test root")
}

/// Paths under `root`, with no home or current directory.
#[cfg(test)]
pub(crate) fn test_paths_at(root: &std::path::Path) -> shepr_paths::AppPaths {
    shepr_paths::AppPaths::rooted_at(&shepr_test_support::socket_route(root), None, None)
        .expect("scratch roots fit a socket")
}

#[cfg(test)]
impl ClientConfig {
    pub fn collect_diagnostics(&self) -> Vec<String> {
        // Client document validation has no shell or working-directory lookup.
        ValidatedClientConfig::validate(self, None, test_paths())
            .err()
            .unwrap_or_default()
            .into_iter()
            .map(|diagnostic| diagnostic.to_string())
            .collect()
    }
}

#[cfg(test)]
impl ServerConfig {
    pub fn collect_diagnostics(&self) -> Vec<String> {
        ValidatedServerConfig::validate(self, test_paths())
            .err()
            .unwrap_or_default()
            .into_iter()
            .map(|diagnostic| diagnostic.to_string())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::model::{
        AdvancedConfig, ClientUiConfig, ExperimentalConfig, HeadlessConfig, KeysConfig,
        ServerConfig, ServerUiConfig, SessionConfig, TerminalConfig,
    };
    use super::*;

    #[test]
    fn default_template_documented_values_match_defaults() {
        let mut document = String::new();
        let mut section = String::new();
        for line in DEFAULT_CLIENT_CONFIG.lines() {
            let line = line.trim();
            let content = line.strip_prefix("# ").unwrap_or(line);
            if content.starts_with('[') && content.ends_with(']') {
                section = content.to_owned();
                // The machine and local sections hold examples, not the unset
                // defaults.
                if !matches!(
                    section.as_str(),
                    "[ui.sidebar.agents.rows_by_agent]" | "[local]" | "[[machines]]"
                ) {
                    document.push_str(content);
                    document.push('\n');
                }
                continue;
            }
            if matches!(
                section.as_str(),
                "[ui.sidebar.agents.rows_by_agent]" | "[local]" | "[[machines]]"
            ) {
                continue;
            }
            let Some(setting) = line.strip_prefix("# ") else {
                continue;
            };
            let Some((key, _)) = setting.split_once(" = ") else {
                continue;
            };
            if key == "fleet_clients" {
                continue; // Example allowlist, unset by default.
            }
            if !key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            {
                continue;
            }
            document.push_str(setting);
            document.push('\n');
        }
        let mut documented: ClientConfig =
            toml::from_str(&document).expect("documented defaults parse");
        let defaults = ClientConfig::default();
        // These values carry explicitness into validation; raw defaults keep
        // them unset even though the documented template spells them out, so
        // the documented values are checked against the validated defaults.
        let validated =
            ValidatedClientConfig::validate(&ClientConfig::default(), None, test_paths())
                .expect("built-in client defaults validate");
        assert_eq!(
            documented.ui.sidebar_width,
            Some(validated.ui().sidebar_width().value())
        );
        assert_eq!(
            documented.ui.sidebar_start_collapsed,
            Some(*validated.ui().sidebar_start_collapsed.value())
        );
        let explicit = ValidatedClientConfig::validate(&documented, None, test_paths())
            .expect("documented window shortcuts validate");
        assert_eq!(explicit.window_keys.prefix, validated.window_keys.prefix);
        assert_eq!(explicit.window_keys.window, validated.window_keys.window);
        for action in ["switch_workspace", "focus_agent"] {
            assert_eq!(
                explicit.window_keys.window_label(action),
                validated.window_keys.window_label(action)
            );
        }
        documented.window_keys.clear();
        documented.ui.sidebar_width = None;
        documented.ui.sidebar_start_collapsed = None;
        assert_eq!(documented, defaults);
    }

    #[test]
    fn server_default_template_documented_values_match_defaults() {
        let mut document = String::new();
        for line in DEFAULT_SERVER_CONFIG.lines() {
            let line = line.trim();
            let content = line.strip_prefix("# ").unwrap_or(line);
            if content.starts_with('[') && content.ends_with(']') {
                document.push_str(content);
                document.push('\n');
                continue;
            }
            let Some(setting) = line.strip_prefix("# ") else {
                continue;
            };
            let Some((key, _)) = setting.split_once(" = ") else {
                continue;
            };
            if !key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            {
                continue;
            }
            document.push_str(setting);
            document.push('\n');
        }
        let mut documented: ServerConfig =
            toml::from_str(&document).expect("documented defaults parse");
        // The shell is unset by default; the template shows an example value.
        assert!(documented.terminal.default_shell.is_some());
        documented.terminal.default_shell = None;
        assert!(documented.session.master_model.take().is_some());
        assert!(documented.session.master_effort.take().is_some());
        let defaults = ServerConfig::default();
        assert_eq!(documented, defaults);
    }

    #[test]
    fn server_config_documented_defaults_match_defaults() {
        let mut in_server_config = false;
        let mut section = None;
        let mut written_section = None;
        let mut document = String::new();
        let mut documented_fields = BTreeSet::new();

        let docs = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/config.md"),
        )
        .expect("read docs/config.md");
        let effort_row = docs
            .lines()
            .find(|line| line.starts_with("| `master_effort`"))
            .expect("documented Master effort");
        let levels = effort_row.split('"').skip(1).step_by(2).collect::<Vec<_>>();
        assert_eq!(levels, super::model::MASTER_EFFORTS);
        let shell_section = docs
            .split_once("**`default_shell`**")
            .expect("documented pane shells")
            .1
            .split_once("Agent resume")
            .expect("shell rationale")
            .0;
        let names = shell_section
            .split('`')
            .skip(1)
            .step_by(2)
            .skip(1)
            .collect::<Vec<_>>();
        assert_eq!(names, shepr_platform::POSIX_SHELL_NAMES);
        let template = DEFAULT_SERVER_CONFIG.replace("\n# ", " ");
        for allowed in [
            super::model::MASTER_EFFORTS,
            shepr_platform::POSIX_SHELL_NAMES,
        ] {
            let (last, rest) = allowed.split_last().expect("nonempty choices");
            assert!(template.contains(&format!("{} or {last}", rest.join(", "))));
        }
        for line in docs.lines() {
            let line = line.trim();
            if line == "# server.toml" {
                in_server_config = true;
                section = None;
                continue;
            }
            if !in_server_config {
                continue;
            }
            if let Some(header) = line.strip_prefix("## [") {
                let Some((table, _)) = header.split_once(']') else {
                    continue;
                };
                section = Some(table);
                continue;
            }
            let Some(section) = section else {
                continue;
            };
            if !line.starts_with('|') {
                continue;
            }
            let columns = line.split('|').map(str::trim).collect::<Vec<_>>();
            if columns.len() < 5 {
                continue;
            }
            let Some(key) = columns[1]
                .strip_prefix('`')
                .and_then(|key| key.strip_suffix('`'))
            else {
                continue;
            };
            let path = format!("{section}.{key}");
            documented_fields.insert(path.clone());

            // The effective shell default is supplied by the process
            // environment, so it has no raw ServerConfig value to compare.
            if matches!(
                path.as_str(),
                "terminal.default_shell" | "session.master_model" | "session.master_effort"
            ) {
                continue;
            }

            let default = columns[3].trim_matches('`');
            if written_section != Some(section) {
                document.push('[');
                document.push_str(section);
                document.push_str("]\n");
                written_section = Some(section);
            }
            document.push_str(key);
            document.push_str(" = ");
            document.push_str(default);
            document.push('\n');
        }

        let mut fields = server_config_field_paths(ServerConfig::default());
        fields.remove("server");
        fields.remove("terminal");
        fields.remove("session");
        fields.remove("ui");
        fields.remove("advanced");
        fields.remove("experimental");
        assert_eq!(documented_fields, fields);

        let documented: ServerConfig =
            toml::from_str(&document).expect("documented defaults parse");
        assert_eq!(documented, ServerConfig::default());
    }

    #[test]
    fn default_template_documents_every_config_field() {
        let mut config = ClientConfig::default();
        config.machines.push(MachineConfig {
            label: MachineLabel::parse("schema example").expect("valid test label"),
            ssh: SshTarget::parse("example.invalid").expect("valid test target"),
            palette: DEFAULT_LOCAL_HUE,
        });
        let fields = config_field_paths(config);

        let mut documented = BTreeSet::new();
        let mut section = String::new();
        for line in DEFAULT_CLIENT_CONFIG.lines() {
            let line = line.trim();
            let content = line.strip_prefix("# ").unwrap_or(line);
            if content.starts_with('[') && content.ends_with(']') {
                section = content.to_owned();
                let table = section.trim_start_matches('[').trim_end_matches(']');
                // A nested header documents every table above it too.
                for (index, _) in table.match_indices('.') {
                    documented.insert(table[..index].to_owned());
                }
                documented.insert(table.to_owned());
                continue;
            }
            let Some(setting) = line.strip_prefix("# ") else {
                continue;
            };
            let Some((key, _)) = setting.split_once(" = ") else {
                continue;
            };
            if !key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                || section == "[ui.sidebar.agents.rows_by_agent]"
            {
                continue;
            }
            let table = section.trim_start_matches('[').trim_end_matches(']');
            let path = if table.is_empty() {
                key.to_owned()
            } else {
                format!("{table}.{key}")
            };
            documented.insert(path);
        }

        let missing = fields.difference(&documented).collect::<Vec<_>>();
        assert!(
            missing.is_empty(),
            "config template does not document config fields: {missing:?}"
        );
    }

    #[test]
    fn server_default_template_documents_every_config_field() {
        let fields = server_config_field_paths(ServerConfig::default());

        let mut documented = BTreeSet::new();
        let mut section = String::new();
        for line in DEFAULT_SERVER_CONFIG.lines() {
            let line = line.trim();
            let content = line.strip_prefix("# ").unwrap_or(line);
            if content.starts_with('[') && content.ends_with(']') {
                section = content.to_owned();
                let table = section.trim_start_matches('[').trim_end_matches(']');
                // A nested header documents every table above it too.
                for (index, _) in table.match_indices('.') {
                    documented.insert(table[..index].to_owned());
                }
                documented.insert(table.to_owned());
                continue;
            }
            let Some(setting) = line.strip_prefix("# ") else {
                continue;
            };
            let Some((key, _)) = setting.split_once(" = ") else {
                continue;
            };
            if !key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                || section == "[ui.sidebar.agents.rows_by_agent]"
            {
                continue;
            }
            let table = section.trim_start_matches('[').trim_end_matches(']');
            let path = if table.is_empty() {
                key.to_owned()
            } else {
                format!("{table}.{key}")
            };
            documented.insert(path);
        }

        let missing = fields.difference(&documented).collect::<Vec<_>>();
        assert!(
            missing.is_empty(),
            "config template does not document config fields: {missing:?}"
        );
    }

    // These exact destructures make adding a config field a compile error until
    // its documented path is included in this list and the template.
    macro_rules! record_config_fields {
        ($fields:ident, $value:expr, $prefix:expr, $type:ident {
            $($field:ident $(as $key:literal)? => $binding:pat),+ $(,)?
        }) => {
            let $type { $($field: $binding),+ } = $value;
            $(
                // A field whose TOML key differs from its name (`as`) is
                // documented under the key.
                let key = stringify!($field);
                let _ = key;
                $(let key = $key;)?
                let path = if ($prefix).is_empty() {
                    key.to_owned()
                } else {
                    format!("{}.{}", $prefix, key)
                };
                $fields.insert(path);
            )+
        };
    }

    crate::keybinding_rows! {
        $ define_record_key_config_fields;
        actions(field = $action_field)
        indexed(field = $indexed_field)
        navigate(config_field = $navigate_config_field)
        => {
            fn record_key_config_fields(fields: &mut BTreeSet<String>, keys: KeysConfig) {
                let KeysConfig {
                    prefix: _,
                    $($action_field: _,)*
                    $($indexed_field: _,)*
                    $($navigate_config_field: _,)*
                } = keys;
                fields.insert("keys.prefix".to_owned());
                $(fields.insert(format!("keys.{}", stringify!($action_field)));)*
                $(fields.insert(format!("keys.{}", stringify!($indexed_field)));)*
                $(fields.insert(format!("keys.{}", stringify!($navigate_config_field)));)*
            }
        }
    }

    fn config_field_paths(config: ClientConfig) -> BTreeSet<String> {
        let mut fields = BTreeSet::new();
        record_config_fields!(fields, config, "", ClientConfig {
            keys => keys,
            window_keys => _,
            ui => ui,
            local => local,
            fleet_clients => _,
            machines => machines,
        });
        record_config_fields!(fields, local, "local", LocalConfig {
            label => _,
        });
        record_key_config_fields(&mut fields, keys);
        record_config_fields!(fields, ui, "ui", ClientUiConfig {
            sidebar_width => _,
            sidebar_min_width => _,
            sidebar_max_width => _,
            sidebar_start_collapsed => _,
            mouse_capture => _,
            copy_on_select => _,
            sidebar => sidebar,
        });
        record_config_fields!(fields, sidebar, "ui.sidebar", SidebarConfig {
            agents => agents,
            spaces => spaces,
        });
        record_config_fields!(fields, agents, "ui.sidebar.agents", AgentsSidebarConfig {
            rows => _,
            rows_by_agent => _,
            row_gap => _,
        });
        record_config_fields!(fields, spaces, "ui.sidebar.spaces", SpacesSidebarConfig {
            rows => _,
            row_gap => _,
        });
        for machine in machines {
            record_config_fields!(fields, machine, "machines", MachineConfig {
                label => _,
                ssh => _,
                palette => _,
            });
        }
        fields
    }

    fn server_config_field_paths(config: ServerConfig) -> BTreeSet<String> {
        let mut fields = BTreeSet::new();
        record_config_fields!(fields, config, "", ServerConfig {
            terminal => terminal,
            session => session,
            server => server,
            ui => ui,
            advanced => advanced,
            experimental => experimental,
        });
        record_config_fields!(fields, terminal, "terminal", TerminalConfig {
            default_shell => _,
            login_shell => _,
            new_cwd => _,
        });
        record_config_fields!(fields, session, "session", SessionConfig {
            master_session_ttl_minutes => _,
            master_approve_all => _,
            master_model => _,
            master_effort => _,
        });
        record_config_fields!(fields, server, "server", HeadlessConfig {
            headless_cols => _,
            headless_rows => _,
        });
        record_config_fields!(fields, ui, "ui", ServerUiConfig {
            pane_scrollbars => _,
            pane_gaps => _,
        });
        record_config_fields!(fields, advanced, "advanced", AdvancedConfig {
            scrollback_limit_bytes => _,
        });
        record_config_fields!(fields, experimental, "experimental", ExperimentalConfig {
            reveal_hidden_cursor_for_cjk_ime => _,
            cjk_ime_agents => _,
            cjk_ime_cursor_shape => _,
        });
        fields
    }

    #[test]
    fn config_default_template_keeps_all_settings_comment_only() {
        for (name, template) in [
            ("default-client.toml", DEFAULT_CLIENT_CONFIG),
            ("default-server.toml", DEFAULT_SERVER_CONFIG),
        ] {
            for (index, line) in template.lines().enumerate() {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
                    continue;
                }

                let line_number = index + 1;
                panic!("active setting on {name} line {line_number}: {line}");
            }
        }
    }

    /// The commented `[keys]` settings in the template, uncommented, are
    /// exactly the built-in keymap: every field is listed and every listed
    /// value is the real default.
    #[test]
    fn default_template_lists_every_keybinding_with_its_default() {
        let mut in_keys = false;
        let mut uncommented = String::from("[keys]\n");
        let mut listed = 0;
        for line in DEFAULT_CLIENT_CONFIG.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                in_keys = trimmed == "[keys]";
                continue;
            }
            let Some(setting) = trimmed.strip_prefix("# ") else {
                continue;
            };
            let is_setting = setting
                .split_once(" = \"")
                .is_some_and(|(name, _)| name.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
            if in_keys && is_setting {
                uncommented.push_str(setting);
                uncommented.push('\n');
                listed += 1;
            }
        }
        let config: ClientConfig = toml::from_str(&uncommented).expect("template keys parse");
        assert_eq!(config.keys, KeysConfig::default());
        // The prefix plus every binding in the keybinding table.
        let mut fields = BTreeSet::new();
        record_key_config_fields(&mut fields, KeysConfig::default());
        assert_eq!(listed, fields.len(), "{uncommented}");
    }

    #[test]
    fn built_in_keymap_defaults_are_pinned() {
        let keys = KeysConfig::default();
        assert_eq!(keys.prefix, "ctrl+a");
        for (binding, expected) in [
            (&keys.help, "prefix+?"),
            (&keys.detach, "prefix+q"),
            (&keys.workspace_picker, "prefix+w"),
            (&keys.goto, "prefix+g"),
            (&keys.new_workspace, "prefix+shift+n"),
            (&keys.rename_workspace, "prefix+shift+w"),
            (&keys.close_workspace, "prefix+shift+d"),
            (&keys.previous_workspace, "prefix+p"),
            (&keys.next_workspace, "prefix+n"),
            (&keys.previous_agent, ""),
            (&keys.next_agent, ""),
            (&keys.focus_agent, ""),
            (&keys.switch_workspace, "prefix+1..9"),
            (&keys.rename_pane, "prefix+shift+p"),
            (&keys.clear_pane, ""),
            (&keys.copy_mode, "prefix+["),
            (&keys.focus_pane_left, "prefix+h"),
            (&keys.focus_pane_down, "prefix+j"),
            (&keys.focus_pane_up, "prefix+k"),
            (&keys.focus_pane_right, "prefix+l"),
            (&keys.swap_pane_left, "prefix+shift+h"),
            (&keys.swap_pane_down, "prefix+shift+j"),
            (&keys.swap_pane_up, "prefix+shift+k"),
            (&keys.swap_pane_right, "prefix+shift+l"),
            (&keys.cycle_pane_next, "prefix+tab"),
            (&keys.cycle_pane_previous, "prefix+shift+tab"),
            (&keys.last_pane, ""),
            (&keys.split_vertical, "prefix+v"),
            (&keys.split_horizontal, "prefix+minus"),
            (&keys.close_pane, "prefix+x"),
            (&keys.zoom, "prefix+z"),
            (&keys.resize_mode, "prefix+r"),
            (&keys.resize_pane_left, ""),
            (&keys.resize_pane_down, ""),
            (&keys.resize_pane_up, ""),
            (&keys.resize_pane_right, ""),
            (&keys.equalize_panes, ""),
            (&keys.toggle_sidebar, "prefix+b"),
            (&keys.navigate_back, "esc"),
            (&keys.navigate_up, "up"),
            (&keys.navigate_down, "down"),
            (&keys.navigate_open, "enter"),
        ] {
            assert_eq!(binding, &BindingConfig::one(expected));
        }
    }

    #[test]
    fn a_prefix_shared_with_a_default_navigate_key_names_the_binding_to_set() {
        let config: ClientConfig =
            toml::from_str("[keys]\nprefix = \"esc\"\n").expect("test precondition");
        let validation = config.compute_keybind_validation(|_| false);
        assert!(validation.live.is_none());
        assert!(
            validation.diagnostics.iter().any(|diag| {
                diag.key()
                    .is_some_and(|key| key.to_string().contains("navigate_back"))
                    && diag
                        .related_keys()
                        .iter()
                        .any(|key| key.to_string() == "keys.prefix")
            }),
            "{:?}",
            validation.diagnostics
        );

        let config: ClientConfig =
            toml::from_str("[keys]\nprefix = \"esc\"\nnavigate_back = \"\"\n")
                .expect("test precondition");
        assert!(config.compute_keybind_validation(|_| false).live.is_some());
    }

    #[test]
    fn keybind_parser_returns_only_complete_values() {
        for profile in ["", "[keys]\nprefix = \"f12\"\n"] {
            let config: ClientConfig = toml::from_str(profile).expect("test precondition");
            let validation = config.compute_keybind_validation(|_| false);
            let live = validation
                .live
                .expect("valid bindings produce a complete value");
            assert_eq!(live.keybinds.detach.label(), Some("prefix+q".into()));
        }

        let config: ClientConfig =
            toml::from_str("[keys]\nprefix = \"ctrl+\"\n").expect("test precondition");
        let validation = config.compute_keybind_validation(|_| false);
        assert!(validation.live.is_none());
        assert!(validation.diagnostics.iter().any(|diag| {
            diag.key()
                .is_some_and(|key| key.to_string() == "keys.prefix")
        }));
    }
}
