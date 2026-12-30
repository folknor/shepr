use super::*;
use std::collections::BTreeMap;

const DEFAULTS: &[(&str, &str)] = &[
    ("prefix", ""),
    ("help", ""),
    ("detach", ""),
    ("workspace_picker", ""),
    ("goto", ""),
    ("new_workspace", "ctrl+shift+t"),
    ("rename_workspace", ""),
    ("close_workspace", "ctrl+shift+w"),
    ("previous_workspace", "ctrl+shift+tab"),
    ("next_workspace", "ctrl+tab"),
    ("previous_agent", ""),
    ("next_agent", ""),
    ("split_vertical", "ctrl+shift+d"),
    ("split_horizontal", "ctrl+shift+o"),
    ("close_pane", "ctrl+shift+x"),
    ("rename_pane", ""),
    ("clear_pane", ""),
    ("copy_mode", "ctrl+shift+f"),
    ("zoom", "ctrl+shift+z"),
    ("resize_mode", "ctrl+shift+r"),
    ("resize_pane_left", ""),
    ("resize_pane_down", ""),
    ("resize_pane_up", ""),
    ("resize_pane_right", ""),
    ("equalize_panes", ""),
    ("toggle_sidebar", "ctrl+shift+b"),
    ("focus_pane_left", "ctrl+alt+h"),
    ("focus_pane_down", "ctrl+alt+j"),
    ("focus_pane_up", "ctrl+alt+k"),
    ("focus_pane_right", "ctrl+alt+l"),
    ("swap_pane_left", "ctrl+alt+shift+h"),
    ("swap_pane_down", "ctrl+alt+shift+j"),
    ("swap_pane_up", "ctrl+alt+shift+k"),
    ("swap_pane_right", "ctrl+alt+shift+l"),
    ("cycle_pane_next", ""),
    ("cycle_pane_previous", ""),
    ("last_pane", ""),
    ("switch_workspace", "ctrl+alt+1..9"),
    ("focus_agent", ""),
    ("navigate_back", "esc"),
    ("navigate_up", "up"),
    ("navigate_down", "down"),
    ("navigate_open", "enter"),
    ("commands", "ctrl+shift+p"),
    ("master", "ctrl+shift+m"),
    ("interrupt", ""),
    ("interrupt_master", ""),
    ("interrupt_agent", ""),
    ("master_previous", "ctrl+up"),
    ("master_next", "ctrl+down"),
    ("master_start", "ctrl+home"),
    ("master_end", "ctrl+end"),
    ("picture", "ctrl+shift+s"),
    ("builds", "ctrl+shift+j"),
    ("meters", "ctrl+shift+k"),
    ("copy_meters", ""),
    ("vector_text", ""),
    ("limits", "ctrl+shift+y"),
    ("settings", "ctrl+shift+e"),
    ("reset_layout", "ctrl+shift+l"),
    ("copy", "ctrl+shift+c"),
    ("paste", "ctrl+shift+v"),
    ("speech", "alt"),
    ("speech_master", "alt+shift"),
    ("toggle_speech", ""),
    ("toggle_speech_master", ""),
    ("language", "ctrl+shift+g"),
    ("microphone", "ctrl+shift+i"),
    ("next_machine", "ctrl+shift+n"),
    ("attention", "ctrl+shift+a"),
];

// Null cannot be produced by the window's keystroke converter. It denotes
// no prefix, or (with modifiers) a modifier-only speech gesture.
impl LiveKeybindConfig {
    pub fn window_label(&self, name: &str) -> String {
        let label = match name {
            "prefix" if self.prefix.code != KeyCode::Null => format_key_chord(self.prefix),
            "switch_workspace" => self
                .keybinds
                .switch_workspace
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" / "),
            "focus_agent" => self
                .keybinds
                .focus_agent
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" / "),
            _ => self
                .window
                .get(name)
                .and_then(ActionKeybinds::label)
                .unwrap_or_default(),
        };
        label.replace("prefix+", &format!("{} ", format_key_chord(self.prefix)))
    }

    pub fn indexed_labels(&self, workspace: bool) -> Vec<(usize, String)> {
        let choices = if workspace {
            &self.keybinds.switch_workspace
        } else {
            &self.keybinds.focus_agent
        };
        let prefix = format!("{} ", format_key_chord(self.prefix));
        (FIRST_INDEXED_BINDING_KEY..=LAST_INDEXED_BINDING_KEY)
            .enumerate()
            .filter_map(|(index, key)| {
                let labels = choices
                    .iter()
                    .filter_map(|choice| {
                        let trigger = match choice {
                            IndexedKeybind::Range(range) => range.trigger(key),
                            IndexedKeybind::Key(trigger)
                                if trigger.chord().code == KeyCode::Char(key) =>
                            {
                                *trigger
                            }
                            _ => return None,
                        };
                        Some(trigger.to_string().replace("prefix+", &prefix))
                    })
                    .collect::<Vec<_>>();
                (!labels.is_empty()).then(|| (index, labels.join(" / ")))
            })
            .collect()
    }
    pub fn modifier_speech(&self, shift: bool) -> Option<bool> {
        let modifiers = if shift {
            KeyModifiers::ALT | KeyModifiers::SHIFT
        } else {
            KeyModifiers::ALT
        };
        ["speech", "speech_master"]
            .iter()
            .position(|name| {
                self.window.get(name).is_some_and(|keys| {
                    keys.bindings
                        .iter()
                        .any(|b| b.trigger.chord() == KeyChord::new(KeyCode::Null, modifiers))
                })
            })
            .map(|i| i == 1)
    }
}

impl ClientConfig {
    pub(crate) fn validate_window_keys(
        &self,
        errors: &mut Vec<ConfigDiagnostic>,
    ) -> LiveKeybindConfig {
        let raw = &self.window_keys;
        for (key, value) in raw {
            // The window receives only Control, Shift, Alt and Super from GPUI.
            if value.values().iter().any(|binding| {
                binding
                    .split('+')
                    .any(|part| parse_modifier_token(part.trim()) == Some(KeyModifiers::HYPER))
            }) {
                errors.push(ConfigDiagnostic::validation(
                    ConfigKeyPath::root().key("window_keys").key(key.clone()),
                    "hyper is only available in [keys]",
                ));
            }

            if !DEFAULTS.iter().any(|(name, _)| name == key) {
                errors.push(ConfigDiagnostic::validation(
                    ConfigKeyPath::root().key("window_keys").key(key.clone()),
                    "unknown window shortcut",
                ));
            }
        }
        let prefix = match raw.get("prefix") {
            None => None,
            Some(BindingConfig::One(s)) if s.trim().is_empty() => None,
            Some(BindingConfig::One(s))
                if parse_key_chord(s).is_some_and(|c| !c.canonical().is_unmodified_printable()) =>
            {
                parse_key_chord(s)
            }
            _ => {
                errors.push(ConfigDiagnostic::validation(
                    ConfigKeyPath::from_dotted("window_keys.prefix"),
                    "expected one non-printing prefix shortcut or an empty string",
                ));
                None
            }
        };
        let mut registry = BindingRegistry::new(prefix, BindingSource::User);
        let mut nav = BindingRegistry::new(prefix, BindingSource::User);
        if let Some(p) = prefix {
            registry.reserve_direct(p, "window_keys.prefix", BindingSource::User);
            nav.reserve_direct(p, "window_keys.prefix", BindingSource::User);
        }
        let mut window = BTreeMap::new();
        let mut keys = Keybinds::default();
        for source in [BindingSource::User, BindingSource::Default] {
            for &(name, default) in DEFAULTS {
                if name == "prefix" || raw.contains_key(name) != (source == BindingSource::User) {
                    continue;
                }
                let fallback = BindingConfig::one(default);
                let value = raw.get(name).unwrap_or(&fallback);
                let field = format!("window_keys.{name}");
                if prefix.is_none()
                    && value
                        .values()
                        .iter()
                        .any(|s| s.trim().to_ascii_lowercase().starts_with("prefix+"))
                {
                    errors.push(ConfigDiagnostic::validation(
                        ConfigKeyPath::from_dotted(&field),
                        "set window_keys.prefix before using prefix+",
                    ));
                }
                match name {
                    "switch_workspace" => {
                        keys.switch_workspace = parse_indexed_bindings(
                            "window_keys.switch_workspace",
                            value,
                            &mut registry,
                            errors,
                            source,
                        );
                    }
                    "focus_agent" => {
                        keys.focus_agent = parse_indexed_bindings(
                            "window_keys.focus_agent",
                            value,
                            &mut registry,
                            errors,
                            source,
                        );
                    }
                    _ => {
                        let bindings = if name.starts_with("navigate_") {
                            parse_navigate_bindings(&field, value, &mut nav, errors, source)
                        } else {
                            parse_action_bindings(&field, value, &mut registry, errors, source)
                        };
                        window.insert(name, bindings);
                    }
                }
            }
        }
        crate::keybinding_rows! {
            $ window_fields;
            actions(field=$a)
            navigate(config_field=$n,field=$f)
            =>{
                $(keys.$a=window[stringify!($a)].clone();)*
                $(keys.navigate.$f=window[stringify!($n)].clone();)*
            }
        }
        LiveKeybindConfig {
            prefix: prefix.unwrap_or(KeyChord::new(KeyCode::Null, KeyModifiers::NONE)),
            keybinds: keys,
            window,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn window_defaults_and_overrides() {
        let mut config = ClientConfig::default();
        let mut errors = vec![];
        let keys = config.validate_window_keys(&mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(keys.indexed_labels(true).len(), 9);
        assert_eq!(keys.indexed_labels(true)[1].0, 1);
        assert_eq!(keys.modifier_speech(false), Some(false));
        assert_eq!(keys.modifier_speech(true), Some(true));
        assert_eq!(keys.window_label("master_previous"), "ctrl+up");
        assert_eq!(keys.window_label("master_next"), "ctrl+down");
        assert_eq!(keys.window_label("master_start"), "ctrl+home");
        assert_eq!(keys.window_label("master_end"), "ctrl+end");
        for (name, default) in DEFAULTS {
            assert!(crate::DEFAULT_CLIENT_CONFIG.contains(&format!("# {name} = \"{default}\"\n")));
        }
        config
            .window_keys
            .insert("prefix".into(), BindingConfig::one("ctrl+a"));
        config.window_keys.insert(
            "master".into(),
            BindingConfig::Many(vec!["prefix+m".into(), "f5".into()]),
        );
        config
            .window_keys
            .insert("master_previous".into(), BindingConfig::one("prefix+p"));
        config
            .window_keys
            .insert("master_end".into(), BindingConfig::empty());
        config
            .window_keys
            .insert("speech".into(), BindingConfig::empty());
        let keys = config.validate_window_keys(&mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(keys.window_label("master"), "ctrl+a m / f5");
        assert_eq!(keys.window_label("master_previous"), "ctrl+a p");
        assert_eq!(keys.window_label("master_end"), "");
        assert_eq!(keys.modifier_speech(false), None);
    }
    #[test]
    fn recovery_and_paste_alternatives_are_remappable() {
        let mut config = ClientConfig::default();
        let mut errors = vec![];
        let defaults = config.validate_window_keys(&mut errors);
        assert_eq!(defaults.window_label("reset_layout"), "ctrl+shift+l");
        for (name, chord) in [
            ("prefix", "ctrl+a"),
            ("reset_layout", "prefix+tab"),
            ("master", "shift+insert"),
        ] {
            config
                .window_keys
                .insert(name.into(), BindingConfig::one(chord));
        }
        let keys = config.validate_window_keys(&mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(keys.window_label("reset_layout"), "ctrl+a tab");
        assert_eq!(keys.window_label("master"), "shift+insert");
    }

    #[test]
    fn invalid_window_shortcuts() {
        for (name, key) in [
            ("reset_layout", "hyper+l"),
            ("prefix", "Hyper+a"),
            ("switch_workspace", "hyper+1..9"),
            ("bogus", "f5"),
            ("zoom", "x"),
            ("copy", "ctrl+shift+p"),
            ("picture", "prefix+x"),
            ("master", "ctrl+alt+1"),
            ("speech", "alt+shift"),
        ] {
            let mut config = ClientConfig::default();
            config
                .window_keys
                .insert(name.into(), BindingConfig::one(key));
            let mut errors = vec![];
            config.validate_window_keys(&mut errors);
            assert!(!errors.is_empty(), "{name}");
        }
    }
}
