//! The TOML boundary and persisted voice phrases use the same action names.
//! Shared actions resolve straight into the shell fields. Local alternatives
//! keep their order, including modifier holds interleaved with ordinary keys.
use super::*;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechDestination {
    Here,
    Master,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Gesture {
    Alt,
    AltShift,
}

impl Gesture {
    fn label(self) -> &'static str {
        match self {
            Self::Alt => "alt",
            Self::AltShift => "alt+shift",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Hold {
    gesture: Gesture,
    destination: SpeechDestination,
    position: usize,
}

crate::keybinding_rows! {
    $ window_fields;
    actions(field = $a, variant = $av, window = $aw)
    indexed(field = $i, variant = $iv, window = $iw)
    navigate(config_field = $n, field = $f, variant = $nv, window = $nw)
    local(field = $l, variant = $lv, window = $lw)
    => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum WindowKey {
            $($av,)*
            $($nv,)*
            $($lv,)*
        }

        impl WindowKey {
            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$av => stringify!($a),)*
                    $(Self::$nv => stringify!($n),)*
                    $(Self::$lv => stringify!($l),)*
                }
            }
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum IndexedAction {
            $($iv,)*
        }

        const WINDOW_DEFAULTS: &[(&str, &str)] = &[
            ("prefix", ""),
            $((stringify!($a), $aw),)*
            $((stringify!($i), $iw),)*
            $((stringify!($n), $nw),)*
            $((stringify!($l), $lw),)*
        ];

        #[derive(Debug, Clone, Default, PartialEq, Eq)]
        struct Local {
            $($l: ActionKeybinds,)*
        }

        impl WindowBindings {
            pub fn binding(&self, action: WindowKey) -> &ActionKeybinds {
                match action {
                    $(WindowKey::$av => &self.keybinds.$a,)*
                    $(WindowKey::$nv => &self.keybinds.navigate.$f,)*
                    $(WindowKey::$lv => &self.local.$l,)*
                }
            }

            fn indexed(&self, action: IndexedAction) -> &[IndexedKeybind] {
                match action {
                    $(IndexedAction::$iv => &self.keybinds.$i,)*
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowBindings {
    pub prefix: Option<KeyChord>,
    pub keybinds: Arc<Keybinds>,
    local: Local,
    holds: Vec<Hold>,
}

impl WindowKey {
    fn speech(self) -> Option<SpeechDestination> {
        match self {
            Self::Speech => Some(SpeechDestination::Here),
            Self::SpeechMaster => Some(SpeechDestination::Master),
            _ => None,
        }
    }
}

impl WindowBindings {
    /// The shared terminal shell still takes a mandatory chord. Only that
    /// adapter uses Null, which GPUI cannot produce, for a missing prefix.
    pub fn shell(&self) -> LiveKeybindConfig {
        LiveKeybindConfig {
            prefix: self
                .prefix
                .unwrap_or(KeyChord::new(KeyCode::Null, KeyModifiers::NONE)),
            keybinds: Arc::clone(&self.keybinds),
        }
    }

    pub fn expand(prefix: Option<KeyChord>, label: String) -> String {
        match prefix {
            Some(prefix) => label.replace("prefix+", &format!("{} ", format_key_chord(prefix))),
            None => label,
        }
    }

    pub fn window_label(&self, action: WindowKey) -> String {
        let mut labels = self.binding(action).labels();
        if let Some(destination) = action.speech() {
            for hold in self.holds.iter().filter(|h| h.destination == destination) {
                labels.insert(hold.position, hold.gesture.label().into());
            }
        }
        Self::expand(self.prefix, labels.join(" / "))
    }

    pub fn indexed_labels(&self, action: IndexedAction) -> Vec<(usize, String)> {
        let choices = self.indexed(action);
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
                        Some(Self::expand(self.prefix, trigger.to_string()))
                    })
                    .collect::<Vec<_>>();
                (!labels.is_empty()).then(|| (index, labels.join(" / ")))
            })
            .collect()
    }

    pub fn modifier_speech(&self, shift: bool) -> Option<SpeechDestination> {
        let gesture = if shift {
            Gesture::AltShift
        } else {
            Gesture::Alt
        };
        self.holds
            .iter()
            .find(|h| h.gesture == gesture)
            .map(|h| h.destination)
    }
}

#[derive(Default)]
struct Speech {
    holds: Vec<Hold>,
    gestures: std::collections::HashMap<Gesture, RegisteredBinding>,
}

impl Speech {
    // Count accepted alternatives only. On insertion every preceding chord
    // and hold for this destination already has a label.
    fn parse(
        &mut self,
        action: WindowKey,
        field: &str,
        value: &BindingConfig,
        registry: &mut BindingRegistry,
        errors: &mut Vec<ConfigDiagnostic>,
        source: BindingSource,
    ) -> ActionKeybinds {
        let Some(destination) = action.speech() else {
            return parse_action_bindings(field, value, registry, errors, source);
        };
        let mut bindings = Vec::new();
        let mut position = 0;
        for raw in value.values() {
            let gesture = match raw.trim().to_ascii_lowercase().as_str() {
                "" => continue,
                "alt" => Gesture::Alt,
                "alt+shift" | "shift+alt" => Gesture::AltShift,
                _ => {
                    if let Some(binding) =
                        parse_action_binding(field, raw, registry, errors, source)
                    {
                        bindings.push(binding);
                        position += 1;
                    }
                    continue;
                }
            };
            let label = gesture.label();
            if let Some(first) = self.gestures.get(&gesture) {
                errors.push(keybinding_conflict_diagnostic(label, field, first, source));
                continue;
            }
            self.gestures.insert(
                gesture,
                RegisteredBinding {
                    field: field.to_owned(),
                    key: Some(ConfigKeyPath::from_dotted(field)),
                    source,
                },
            );
            self.holds.push(Hold {
                gesture,
                destination,
                position,
            });
            position += 1;
        }
        ActionKeybinds { bindings }
    }
}

impl ClientConfig {
    pub(crate) fn validate_window_keys(
        &self,
        errors: &mut Vec<ConfigDiagnostic>,
    ) -> WindowBindings {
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

            if !WINDOW_DEFAULTS.iter().any(|(name, _)| name == key) {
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
        let mut keys = Keybinds::default();
        let mut local = Local::default();
        let mut speech = Speech::default();
        for source in [BindingSource::User, BindingSource::Default] {
            macro_rules! apply {
                ($target:expr, $field:ident, $default:literal, $parser:path, $registry:expr $(, $arg:expr)*) => {
                    if raw.contains_key(stringify!($field)) == (source == BindingSource::User) {
                        let fallback = BindingConfig::one($default);
                        let value = raw.get(stringify!($field)).unwrap_or(&fallback);
                        let field = concat!("window_keys.", stringify!($field));
                        if prefix.is_none() && value.values().iter().any(|s| {
                            s.trim().to_ascii_lowercase().starts_with(PREFIX_MARKER)
                        }) {
                            errors.push(ConfigDiagnostic::validation(
                                ConfigKeyPath::from_dotted(field),
                                "set window_keys.prefix before using prefix+",
                            ));
                        }
                        $target = $parser($($arg,)* field, value, $registry, errors, source);
                    }
                };
            }
            crate::keybinding_rows! {
                $ resolve_window;
                actions(field = $a, window = $aw)
                indexed(field = $i, window = $iw)
                navigate(config_field = $n, field = $f, window = $nw)
                local(field = $l, variant = $lv, window = $lw)
                => {
                    $(apply!(keys.$a, $a, $aw, parse_action_bindings, &mut registry);)*
                    $(apply!(keys.$i, $i, $iw, parse_indexed_bindings, &mut registry);)*
                    $(apply!(keys.navigate.$f, $n, $nw, parse_navigate_bindings, &mut nav);)*
                    $(
                        apply!(local.$l, $l, $lw, Speech::parse, &mut registry,
                            &mut speech, WindowKey::$lv);
                    )*
                }
            }
        }
        WindowBindings {
            prefix,
            keybinds: keys.into(),
            local,
            holds: speech.holds,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    // Compare raw tables before serde or validation can supply a missing key.
    #[test]
    fn documented_key_tables_are_complete() {
        let guide = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/config.md"),
        )
        .expect("read client manual");
        let tui: &[(&str, &str)];
        crate::keybinding_rows! {
            $ tui_defaults;
            actions(field = $a, default = $ad)
            indexed(field = $i, default = $id)
            navigate(config_field = $n, default = $nd)
            => {
                tui = &[
                    ("prefix", "ctrl+a"),
                    $((stringify!($a), $ad),)*
                    $((stringify!($i), $id),)*
                    $((stringify!($n), $nd),)*
                ];
            }
        }
        for (section, defaults) in [("[keys]", tui), ("[window_keys]", WINDOW_DEFAULTS)] {
            let expected: BTreeMap<_, _> = defaults.iter().copied().collect();
            let template = crate::DEFAULT_CLIENT_CONFIG
                .lines()
                .skip_while(|line| *line != section)
                .skip(1)
                .take_while(|line| !line.starts_with('['))
                .filter_map(|line| line.strip_prefix("# "))
                .filter(|line| {
                    line.split_once(" = ")
                        .is_some_and(|(name, _)| !name.contains(' '))
                })
                .collect::<Vec<_>>()
                .join("\n");
            let written: BTreeMap<String, String> = toml::from_str(&template).expect("template");
            let compare = |values: &BTreeMap<String, String>| {
                let actual: BTreeMap<_, _> = values
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect();
                assert_eq!(actual, expected, "{section}");
            };
            compare(&written);

            let heading = format!("## {section}");
            let mut manual = BTreeMap::new();
            for row in guide
                .lines()
                .skip_while(|line| *line != heading.as_str())
                .skip(1)
                .take_while(|line| !line.starts_with("## "))
                .filter(|line| line.starts_with("| `"))
            {
                let mut cells = row.split('|').skip(1);
                let names = cells.next().expect("names").split(',');
                let values = cells.next().expect("defaults").trim();
                let mut bindings = values.split(',');
                for name in names {
                    let name = name.trim().trim_matches('`');
                    let value = if values.eq_ignore_ascii_case("unbound") {
                        String::new()
                    } else {
                        let shown = bindings.next().expect("one default per key").trim();
                        // The window table prints keycaps. TUI code spans are
                        // literal config where an uppercase letter adds Shift.
                        if section == "[window_keys]" {
                            shown.to_ascii_lowercase()
                        } else {
                            shown.trim_matches('`').to_owned()
                        }
                    };
                    assert!(manual.insert(name.to_owned(), value).is_none(), "{row}");
                }
                assert!(
                    values.eq_ignore_ascii_case("unbound") || bindings.next().is_none(),
                    "{row}"
                );
            }
            compare(&manual);
        }
    }

    #[test]
    fn holds_keep_their_place_and_destination_among_chords() {
        let config: ClientConfig = toml::from_str(
            r#"
            [window_keys]
            prefix = "ctrl+a"
            speech = ["f5", "shift+alt", "prefix+s"]
            speech_master = "Alt"
            focus_agent = ["prefix+2", "alt+2"]
            navigate_open = "f5"
        "#,
        )
        .expect("shortcuts");
        let mut errors = Vec::new();
        let keys = config.validate_window_keys(&mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(keys.modifier_speech(false), Some(SpeechDestination::Master));
        assert_eq!(keys.modifier_speech(true), Some(SpeechDestination::Here));
        assert_eq!(
            keys.window_label(WindowKey::Speech),
            "f5 / alt+shift / ctrl+a s"
        );
        assert_eq!(keys.window_label(WindowKey::Open), "f5");
        assert_eq!(
            keys.indexed_labels(IndexedAction::FocusAgent),
            [(1, "ctrl+a 2 / alt+2".to_owned())]
        );
        assert!(Arc::ptr_eq(&keys.keybinds, &keys.shell().keybinds));
    }

    #[test]
    fn window_defaults_and_overrides() {
        let mut config = ClientConfig::default();
        let mut errors = vec![];
        let keys = config.validate_window_keys(&mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(keys.prefix, None);
        assert_eq!(keys.indexed_labels(IndexedAction::SwitchWorkspace).len(), 9);
        assert_eq!(keys.indexed_labels(IndexedAction::SwitchWorkspace)[1].0, 1);
        assert_eq!(keys.modifier_speech(false), Some(SpeechDestination::Here));
        assert_eq!(keys.modifier_speech(true), Some(SpeechDestination::Master));
        assert_eq!(keys.window_label(WindowKey::MasterPrevious), "ctrl+up");
        assert_eq!(keys.window_label(WindowKey::MasterNext), "ctrl+down");
        assert_eq!(keys.window_label(WindowKey::MasterStart), "ctrl+home");
        assert_eq!(keys.window_label(WindowKey::MasterEnd), "ctrl+end");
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
        assert_eq!(keys.window_label(WindowKey::Master), "ctrl+a m / f5");
        assert_eq!(keys.window_label(WindowKey::MasterPrevious), "ctrl+a p");
        assert_eq!(keys.window_label(WindowKey::MasterEnd), "");
        assert_eq!(keys.modifier_speech(false), None);
    }
    #[test]
    fn recovery_and_paste_alternatives_are_remappable() {
        let mut config = ClientConfig::default();
        let mut errors = vec![];
        let defaults = config.validate_window_keys(&mut errors);
        assert_eq!(
            defaults.window_label(WindowKey::ResetLayout),
            "ctrl+shift+l"
        );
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
        assert_eq!(keys.window_label(WindowKey::ResetLayout), "ctrl+a tab");
        assert_eq!(keys.window_label(WindowKey::Master), "shift+insert");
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
