use shepr_config::{ActionKeybinds, HelpGroup, IndexedKeybind, Keybinds};
use shepr_term::key::TerminalKey;

/// One line of the keybinding help screen: the keys that trigger it and what
/// they do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpRow {
    pub keys: String,
    pub label: &'static str,
}

pub type KeybindHelpGroup = (HelpGroup, Vec<HelpRow>);

pub fn keybind_help_text_char(key: &TerminalKey) -> Option<char> {
    crate::copy_mode::copy_mode_key_char(key)
}

fn row(keys: impl Into<String>, label: &'static str) -> HelpRow {
    HelpRow {
        keys: keys.into(),
        label,
    }
}

fn binding_label(bindings: &ActionKeybinds) -> String {
    bindings.label().unwrap_or_else(|| "unset".to_owned())
}

fn indexed_label(bindings: &[IndexedKeybind]) -> String {
    if bindings.is_empty() {
        return "unset".to_owned();
    }
    bindings
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" / ")
}

pub fn keybind_help_groups(
    keybinds: &Keybinds,
    prefix: shepr_term::key::KeyChord,
) -> Vec<KeybindHelpGroup> {
    let mut groups: Vec<KeybindHelpGroup> = HelpGroup::DISPLAY_ORDER
        .into_iter()
        .map(|group| (group, Vec::new()))
        .collect();
    group_rows(&mut groups, HelpGroup::Global)
        .push(row(shepr_config::format_key_chord(prefix), "prefix mode"));

    shepr_config::keybinding_rows! {
        $ build_keybind_help;
        actions(field = $action_field, group = $action_group, label = $action_label)
        indexed(
            field = $indexed_field,
            group = $indexed_group,
            label = $indexed_label,
            help_after = $indexed_help_after
        )
        navigate(field = $navigate_field, group = $navigate_group, label = $navigate_label)
        => {
            $(group_rows(&mut groups, HelpGroup::$action_group)
                .push(row(binding_label(&keybinds.$action_field), $action_label));)*
            $(insert_help_row_after(
                group_rows(&mut groups, HelpGroup::$indexed_group),
                $indexed_help_after,
                row(indexed_label(&keybinds.$indexed_field), $indexed_label),
            );)*
            $(merge_help_row(
                group_rows(&mut groups, HelpGroup::$navigate_group),
                binding_label(&keybinds.navigate.$navigate_field),
                $navigate_label,
            );)*
        }
    }
    groups
}

fn group_rows(groups: &mut Vec<KeybindHelpGroup>, group: HelpGroup) -> &mut Vec<HelpRow> {
    let index = match groups.iter().position(|(name, _)| *name == group) {
        Some(index) => index,
        None => {
            groups.push((group, Vec::new()));
            groups.len() - 1
        }
    };
    &mut groups[index].1
}

/// Places an indexed row right after the row labelled `after`, or last when no
/// such row exists.
///
/// The table's follow-after column stays a label literal: `macro_rules!` cannot
/// resolve an action identifier to its help label across repetitions. A
/// misspelled or renamed target is caught by the test
/// `every_indexed_row_follows_a_row_of_its_group`, which reads the column from
/// the table itself.
fn insert_help_row_after(rows: &mut Vec<HelpRow>, after: &str, help_row: HelpRow) {
    match rows.iter().position(|existing| existing.label == after) {
        Some(index) => rows.insert(index + 1, help_row),
        None => rows.push(help_row),
    }
}

/// Navigate rows that share a help label share one row, keys joined in table
/// order.
fn merge_help_row(rows: &mut Vec<HelpRow>, keys: String, label: &'static str) {
    match rows.iter_mut().find(|existing| existing.label == label) {
        Some(existing) => {
            existing.keys.push_str(" / ");
            existing.keys.push_str(&keys);
        }
        None => rows.push(row(keys, label)),
    }
}

/// The one search over commands and their keys, for both help screens and the
/// window's command menu: every word of `query` has to appear in the label or
/// the keys, in any order and case. An empty query matches everything.
pub fn help_row_matches(label: &str, keys: &str, query: &str) -> bool {
    let haystack = format!("{label} {keys}").to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| haystack.contains(word))
}

pub fn filter_keybind_help_groups(
    groups: Vec<KeybindHelpGroup>,
    query: &str,
) -> Vec<KeybindHelpGroup> {
    groups
        .into_iter()
        .filter_map(|(group, rows)| {
            let rows = rows
                .into_iter()
                .filter(|row| help_row_matches(row.label, &row.keys, query))
                .collect::<Vec<_>>();
            // A group without rows still shows its heading when nothing is searched for.
            (query.is_empty() || !rows.is_empty()).then_some((group, rows))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyModifiers};

    fn groups() -> Vec<KeybindHelpGroup> {
        vec![
            (
                HelpGroup::Workspaces,
                vec![row("w", "workspace navigation"), row("n", "new workspace")],
            ),
            (
                HelpGroup::Panes,
                vec![row("v", "split vertical"), row("x", "close pane")],
            ),
        ]
    }

    /// The help screen as `(group title, [(keys, label)])`, for exact pins.
    fn screen(groups: &[KeybindHelpGroup]) -> Vec<(&'static str, Vec<(String, &'static str)>)> {
        groups
            .iter()
            .map(|(group, rows)| {
                (
                    group.title(),
                    rows.iter()
                        .map(|row| (row.keys.clone(), row.label))
                        .collect(),
                )
            })
            .collect()
    }

    fn default_screen_rows(config: &str) -> Vec<(&'static str, Vec<(String, &'static str)>)> {
        let live = crate::test_config::validated(config)
            .live_keybinds()
            .clone();
        screen(&keybind_help_groups(&live.keybinds, live.prefix))
    }

    #[test]
    fn filter_matches_labels_and_shortcuts_case_insensitively() {
        let filtered = filter_keybind_help_groups(groups(), "WoRk");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].1[0].label, "workspace navigation");

        let filtered = filter_keybind_help_groups(groups(), "x");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].1[0].label, "close pane");
        assert!(filter_keybind_help_groups(groups(), "panes").is_empty());
        assert_eq!(filter_keybind_help_groups(groups(), "").len(), 2);
    }

    #[test]
    fn a_search_combines_words_of_the_label_and_the_keys() {
        assert!(help_row_matches("split right", "F12", "f12  SPLIT"));
        assert!(!help_row_matches("split down", "F12", "right f12"));
        assert!(help_row_matches("split down", "F12", ""));
    }

    #[test]
    fn help_filter_and_copy_mode_agree_on_shifted_ascii_keys() {
        let key = TerminalKey::new(KeyCode::Char('/'), KeyModifiers::SHIFT);

        assert_eq!(keybind_help_text_char(&key), Some('?'));
        assert_eq!(
            keybind_help_text_char(&key),
            crate::copy_mode::copy_mode_key_char(&key)
        );
    }

    /// Pins the whole default help screen, row for row, so a change to the
    /// keybinding table cannot reorder, relabel or drop a row unnoticed.
    #[test]
    fn default_help_screen_rows_are_pinned() {
        let actual = default_screen_rows("");
        let expected: Vec<(&str, Vec<(&str, &str)>)> = vec![
            (
                "global",
                vec![
                    ("ctrl+a", "prefix mode"),
                    ("prefix+?", "keybinds"),
                    ("prefix+m", "Master"),
                    ("prefix+q", "detach"),
                ],
            ),
            (
                "navigation",
                vec![
                    ("esc", "back"),
                    ("up / down", "workspaces and agents"),
                    ("enter", "open selection"),
                ],
            ),
            (
                "workspaces",
                vec![
                    ("prefix+w", "workspace navigation"),
                    ("prefix+g", "session navigator"),
                    ("prefix+shift+n", "new workspace"),
                    ("prefix+shift+w", "rename workspace"),
                    ("prefix+shift+d", "close workspace"),
                    ("prefix+p", "previous workspace"),
                    ("prefix+n", "next workspace"),
                    ("prefix+1..9", "switch workspace 1-9"),
                    ("unset", "previous agent"),
                    ("unset", "next agent"),
                    ("unset", "focus agent 1-9"),
                ],
            ),
            (
                "panes",
                vec![
                    ("prefix+v", "split vertical"),
                    ("prefix+-", "split horizontal"),
                    ("prefix+x", "close pane"),
                    ("prefix+shift+p", "rename pane"),
                    ("unset", "clear pane"),
                    ("prefix+[", "copy mode"),
                    ("prefix+z", "zoom pane"),
                    ("prefix+r", "resize mode"),
                    ("unset", "resize pane left"),
                    ("unset", "resize pane down"),
                    ("unset", "resize pane up"),
                    ("unset", "resize pane right"),
                    ("unset", "equalize panes"),
                    ("prefix+b", "toggle sidebar"),
                    ("prefix+h", "focus pane left"),
                    ("prefix+j", "focus pane down"),
                    ("prefix+k", "focus pane up"),
                    ("prefix+l", "focus pane right"),
                    ("prefix+shift+h", "swap pane left"),
                    ("prefix+shift+j", "swap pane down"),
                    ("prefix+shift+k", "swap pane up"),
                    ("prefix+shift+l", "swap pane right"),
                    ("prefix+tab", "cycle pane next"),
                    ("prefix+shift+tab", "cycle pane previous"),
                    ("unset", "last pane"),
                ],
            ),
        ];
        let expected: Vec<(&str, Vec<(String, &str)>)> = expected
            .into_iter()
            .map(|(group, rows)| {
                (
                    group,
                    rows.into_iter()
                        .map(|(keys, label)| (keys.to_owned(), label))
                        .collect(),
                )
            })
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn help_shows_configured_navigate_keys() {
        let actual = default_screen_rows(
            "[keys]\nnavigate_back = \"q\"\nnavigate_down = \"\"\nnavigate_open = \"o\"\n",
        );
        let navigation = &actual
            .iter()
            .find(|(group, _)| *group == "navigation")
            .expect("navigation group")
            .1;
        let rows: Vec<(&str, &str)> = navigation
            .iter()
            .map(|(keys, label)| (keys.as_str(), *label))
            .collect();
        assert_eq!(
            rows,
            [
                ("q", "back"),
                ("up / unset", "workspaces and agents"),
                ("o", "open selection"),
            ]
        );
    }

    /// A range and single keys configured together read as written, and a
    /// prefix range keeps its prefix and modifiers.
    #[test]
    fn help_lists_ranges_and_single_indexed_keys_as_configured() {
        let actual = default_screen_rows(
            "[keys]\nfocus_agent = [\"prefix+alt+1..9\", \"ctrl+alt+2\"]\nswitch_workspace = \"prefix+shift+1..9\"\n",
        );
        let workspaces = &actual
            .iter()
            .find(|(group, _)| *group == "workspaces")
            .expect("workspaces group")
            .1;
        let rows: Vec<(&str, &str)> = workspaces
            .iter()
            .map(|(keys, label)| (keys.as_str(), *label))
            .collect();
        assert!(
            rows.contains(&("prefix+shift+1..9", "switch workspace 1-9")),
            "{rows:?}"
        );
        assert!(
            rows.contains(&("prefix+alt+1..9 / ctrl+alt+2", "focus agent 1-9")),
            "{rows:?}"
        );
    }

    /// The groups appear in the fixed display order, every group the table
    /// names has rows, and an indexed row sits right after the row it follows.
    #[test]
    fn help_groups_are_all_shown_in_display_order() {
        let live = crate::test_config::validated("").live_keybinds().clone();
        let groups = keybind_help_groups(&live.keybinds, live.prefix);
        let shown: Vec<HelpGroup> = groups.iter().map(|(group, _)| *group).collect();
        assert_eq!(shown, HelpGroup::DISPLAY_ORDER);
        assert!(groups.iter().all(|(_, rows)| !rows.is_empty()));

        let workspaces = &groups
            .iter()
            .find(|(group, _)| *group == HelpGroup::Workspaces)
            .expect("workspaces group")
            .1;
        let position = |label: &str| {
            workspaces
                .iter()
                .position(|row| row.label == label)
                .unwrap_or_else(|| panic!("{label} missing"))
        };
        assert_eq!(
            position("switch workspace 1-9"),
            position("next workspace") + 1
        );
        assert_eq!(position("focus agent 1-9"), position("next agent") + 1);
    }

    /// Every indexed row's follow-after label names a row of its own group,
    /// and the row lands right after it, so a misspelled or renamed target
    /// cannot silently move the row to the end of its group.
    #[test]
    fn every_indexed_row_follows_a_row_of_its_group() {
        shepr_config::keybinding_rows! {
            $ indexed_follow_after;
            indexed(group = $indexed_group, label = $indexed_label, help_after = $indexed_help_after)
            => {
                fn indexed_follows() -> Vec<(HelpGroup, &'static str, &'static str)> {
                    vec![$((HelpGroup::$indexed_group, $indexed_label, $indexed_help_after),)*]
                }
            }
        }
        let follows = indexed_follows();
        assert!(!follows.is_empty());

        let live = crate::test_config::validated("").live_keybinds().clone();
        let groups = keybind_help_groups(&live.keybinds, live.prefix);
        for (group, label, after) in follows {
            let rows = &groups
                .iter()
                .find(|(shown, _)| *shown == group)
                .unwrap_or_else(|| panic!("{group:?} group missing"))
                .1;
            let position = |wanted: &str| rows.iter().position(|row| row.label == wanted);
            let target = position(after)
                .unwrap_or_else(|| panic!("{label:?} follows {after:?}, not a row of {group:?}"));
            assert_eq!(
                position(label),
                Some(target + 1),
                "{label:?} after {after:?}"
            );
        }
    }

    #[test]
    fn help_lists_every_default_pane_binding() {
        let live = crate::test_config::validated("").live_keybinds().clone();
        let groups = keybind_help_groups(&live.keybinds, live.prefix);
        let rows: Vec<_> = groups.iter().flat_map(|(_, rows)| rows).collect();
        for (keys, label) in [
            ("prefix+[", "copy mode"),
            ("prefix+shift+h", "swap pane left"),
            ("prefix+shift+j", "swap pane down"),
            ("prefix+shift+k", "swap pane up"),
            ("prefix+shift+l", "swap pane right"),
        ] {
            assert!(
                rows.iter()
                    .any(|row| row.keys == keys && row.label == label),
                "{label} ({keys}) missing from the help screen"
            );
        }
    }
}
