/// The help-screen group a `keybinding_table!` row is listed under. The table
/// names a variant, so a misspelled group does not compile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelpGroup {
    Global,
    Navigation,
    Workspaces,
    Panes,
}

impl HelpGroup {
    /// The groups in the order the help screen lists them.
    pub const DISPLAY_ORDER: [Self; 4] = [
        Self::Global,
        Self::Navigation,
        Self::Workspaces,
        Self::Panes,
    ];

    /// The heading the help screen shows for the group.
    pub fn title(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Navigation => "navigation",
            Self::Workspaces => "workspaces",
            Self::Panes => "panes",
        }
    }
}

impl std::fmt::Display for HelpGroup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.title())
    }
}

/// Generates code from every row of the keybinding table: the `[keys]` config
/// fields and defaults, the resolved keybinds, the apply step, the action
/// enums, dispatch and the help screen are each one invocation.
///
/// ```text
/// shepr_config::keybinding_rows! {
///     $ define_actions;
///     actions(field = $action_field, variant = $action_variant)
///     indexed(variant = $indexed_variant)
///     => {
///         pub enum Action { $($action_variant,)* $($indexed_variant(usize),)* }
///     }
/// }
/// ```
///
/// The leading `$` is the dollar token the generated macro's pattern is
/// spelled with; the identifier after it names that macro. Each section lists
/// only the columns the body uses, by column name and in the section's column
/// order below, each bound to a metavariable the body repeats over (`$(...)*`,
/// one repetition per row). Sections the body does not use are left out.
/// Metavariable names must differ across sections. The table rows and the
/// column lists live only in this file, so a column change is made here and
/// touches a consumer only where it binds that column.
///
/// The expansion defines the named macro with the body as its transcriber and
/// invokes it, so it works in item and statement position, but not as an
/// expression. The body can read and write the caller's locals and items, but
/// a `let` in it is not visible after it (macro hygiene): a consumer that
/// yields a value returns it from its body or defines a fn the caller calls.
///
/// Rows within a section are in help-screen order for their group. Columns,
/// in order:
/// - `actions`: `field` (config and resolved field), `variant` (action
///   variant), `default`, `window` (window default), `group` (a `HelpGroup` variant name), `label` (help
///   label), `doc`
/// - `indexed`: as `actions`, then `help_after`: the help label of the
///   `actions` row the entry follows in its group (a test in `shepr-termio`
///   checks the label names a row)
/// - `navigate`: `config_field`, `field` (resolved field), `variant`,
///   `default`, `window`, `group`, `label`, `doc`. Rows sharing a help label share one
///   help row, their keys joined.
/// - `local`: window-only `field`, `variant`, `window`. Master is shared even
///   though its window handler is local.
#[macro_export]
macro_rules! keybinding_rows {
    (
        $d:tt $name:ident;
        $(actions($($actions:tt)*))?
        $(indexed($($indexed:tt)*))?
        $(navigate($($navigate:tt)*))?
        $(local($($local:tt)*))?
        => { $($body:tt)* }
    ) => {
        // Each column is (name, the metavariable an unbound column gets,
        // fragment), in the order of `keybinding_table!`'s row tuples.
        $crate::__keybinding_rows! {
            @next [$d $name { $($body)* }] []
            actions [$($($actions)*)?] [
                (field actions_field ident)
                (variant actions_variant ident)
                (default actions_default literal)
                (window actions_window literal)
                (group actions_group ident)
                (label actions_label literal)
                (doc actions_doc literal)
            ]
            indexed [$($($indexed)*)?] [
                (field indexed_field ident)
                (variant indexed_variant ident)
                (default indexed_default literal)
                (window indexed_window literal)
                (group indexed_group ident)
                (label indexed_label literal)
                (doc indexed_doc literal)
                (help_after indexed_help_after literal)
            ]
            navigate [$($($navigate)*)?] [
                (config_field navigate_config_field ident)
                (field navigate_field ident)
                (variant navigate_variant ident)
                (default navigate_default literal)
                (window navigate_window literal)
                (group navigate_group ident)
                (label navigate_label literal)
                (doc navigate_doc literal)
            ]
            local [$($($local)*)?] [
                (field local_field ident)
                (variant local_variant ident)
                (window local_window literal)
            ]
        }
    };
}

/// Builds `keybinding_rows!`'s pattern one column at a time. A column takes
/// the caller's metavariable when the next unclaimed binding names it, and its
/// own unused one otherwise. The caller's names have to be the ones in the
/// pattern: a metavariable spelled inside this crate's expansion is not the
/// same name as one spelled in the caller's body.
///
/// Each step is one nested expansion, and a column costs at most two (the
/// step and its name comparison), so a consumer's expansion is about twice the
/// table's column count deep: a table with more columns than half of rustc's
/// default limit of 128 would need a `recursion_limit` in every consuming
/// crate.
#[doc(hidden)]
#[macro_export]
macro_rules! __keybinding_rows {
    // A column with no binding left to claim it.
    (@col $ctx:tt [$($done:tt)*] $sec:ident [$($pat:tt)*] []
        [($key:ident $hole:ident $frag:ident) $($schema:tt)*] $($rest:tt)*) => {
        $crate::__keybinding_rows! {
            @col $ctx [$($done)*] $sec [$($pat)* [$hole $frag]] [] [$($schema)*] $($rest)*
        }
    };
    // A column and the next binding: the binding claims the column if it
    // names it.
    (@col $ctx:tt [$($done:tt)*] $sec:ident [$($pat:tt)*]
        [$bkey:ident = $bd:tt $bname:ident $(, $($bind:tt)*)?]
        [($key:ident $hole:ident $frag:ident) $($schema:tt)*] $($rest:tt)*) => {
        $crate::__keybinding_column_is! {
            $key $bkey
            {
                $crate::__keybinding_rows! {
                    @col $ctx [$($done)*] $sec [$($pat)* [$bname $frag]]
                    [$($($bind)*)?] [$($schema)*] $($rest)*
                }
            }
            {
                $crate::__keybinding_rows! {
                    @col $ctx [$($done)*] $sec [$($pat)* [$hole $frag]]
                    [$bkey = $bd $bname $(, $($bind)*)?] [$($schema)*] $($rest)*
                }
            }
        }
    };
    // Every column placed and every binding claimed: the section is done.
    (@col $ctx:tt [$($done:tt)*] $sec:ident [$($pat:tt)*] [] [] $($rest:tt)*) => {
        $crate::__keybinding_rows! { @next $ctx [$($done)* $sec [$($pat)*]] $($rest)* }
    };
    (@col $ctx:tt $done:tt $sec:ident $pat:tt [$bkey:ident $($bind:tt)*] [] $($rest:tt)*) => {
        compile_error!(concat!(
            "keybinding_rows!: `",
            stringify!($bkey),
            "` is not a column of `",
            stringify!($sec),
            "`, or is out of the section's column order",
        ));
    };
    (@next $ctx:tt [$($done:tt)*] $sec:ident [$($bind:tt)*] [$($schema:tt)*] $($rest:tt)*) => {
        $crate::__keybinding_rows! {
            @col $ctx [$($done)*] $sec [] [$($bind)*] [$($schema)*] $($rest)*
        }
    };
    // Every section built: define the consumer and feed it the table.
    (@next [$d:tt $name:ident { $($body:tt)* }]
        [$($sec:ident [$([$pn:ident $pf:ident])*])*]) => {
        macro_rules! $name {
            ($($sec { $d(($($d $pn : $pf),*),)* })*) => { $($body)* };
        }
        $crate::keybinding_table!($name);
    };
}

/// Expands to the first braced group when the two column names are the same
/// and to the second otherwise. Every column name in `keybinding_rows!` needs
/// its line; a name without one can never be bound.
#[doc(hidden)]
#[macro_export]
macro_rules! __keybinding_column_is {
    (field field { $($yes:tt)* } $no:tt) => { $($yes)* };
    (config_field config_field { $($yes:tt)* } $no:tt) => { $($yes)* };
    (variant variant { $($yes:tt)* } $no:tt) => { $($yes)* };
    (window window { $($yes:tt)* } $no:tt) => { $($yes)* };
    (default default { $($yes:tt)* } $no:tt) => { $($yes)* };
    (group group { $($yes:tt)* } $no:tt) => { $($yes)* };
    (label label { $($yes:tt)* } $no:tt) => { $($yes)* };
    (doc doc { $($yes:tt)* } $no:tt) => { $($yes)* };
    (help_after help_after { $($yes:tt)* } $no:tt) => { $($yes)* };
    ($column:ident $binding:ident $yes:tt { $($no:tt)* }) => { $($no)* };
}

/// The one list of configurable keybindings, handed whole to `$consumer`.
/// Consumers go through `keybinding_rows!`, which owns the row layout.
#[doc(hidden)]
#[macro_export]
macro_rules! keybinding_table {
    ($consumer:ident) => {
        $consumer! {
            actions {
                (help, Help, "prefix+?", "", Global, "keybinds", "Open keybinding help."),
                (master, Master, "prefix+m", "ctrl+shift+m", Global, "Master", "Open the shared Master conversation."),
                (detach, Detach, "prefix+q", "", Global, "detach", "Detach this client from its server."),
                (workspace_picker, WorkspacePicker, "prefix+w", "", Workspaces, "workspace navigation", "Open the workspace navigation surface."),
                (goto, OpenNavigator, "prefix+g", "", Workspaces, "session navigator", "Open the session navigator."),
                (new_workspace, NewWorkspace, "prefix+shift+n", "ctrl+shift+t", Workspaces, "new workspace", "Create a new workspace."),
                (rename_workspace, RenameWorkspace, "prefix+shift+w", "", Workspaces, "rename workspace", "Rename the selected workspace."),
                (close_workspace, CloseWorkspace, "prefix+shift+d", "ctrl+shift+w", Workspaces, "close workspace", "Close the selected workspace."),
                (previous_workspace, PreviousWorkspace, "prefix+p", "ctrl+shift+tab", Workspaces, "previous workspace", "Select the previous workspace."),
                (next_workspace, NextWorkspace, "prefix+n", "ctrl+tab", Workspaces, "next workspace", "Select the next workspace."),
                (previous_agent, PreviousAgent, "", "", Workspaces, "previous agent", "Focus the previous agent in the sidebar."),
                (next_agent, NextAgent, "", "", Workspaces, "next agent", "Focus the next agent in the sidebar."),
                (split_vertical, SplitVertical, "prefix+v", "ctrl+shift+d", Panes, "split vertical", "Split the focused pane side by side."),
                (split_horizontal, SplitHorizontal, "prefix+minus", "ctrl+shift+o", Panes, "split horizontal", "Split the focused pane into stacked panes."),
                (close_pane, ClosePane, "prefix+x", "ctrl+shift+x", Panes, "close pane", "Close the focused pane."),
                (rename_pane, RenamePane, "prefix+shift+p", "", Panes, "rename pane", "Rename the focused pane."),
                (clear_pane, ClearPane, "", "", Panes, "clear pane", "Clear the focused pane."),
                (copy_mode, CopyMode, "prefix+[", "ctrl+shift+f", Panes, "copy mode", "Enter keyboard copy mode for the focused pane."),
                (zoom, Zoom, "prefix+z", "ctrl+shift+z", Panes, "zoom pane", "Toggle zoom for the focused pane."),
                (resize_mode, EnterResizeMode, "prefix+r", "ctrl+shift+r", Panes, "resize mode", "Enter pane resize mode."),
                (resize_pane_left, ResizePaneLeft, "", "", Panes, "resize pane left", "Resize the focused pane toward the left."),
                (resize_pane_down, ResizePaneDown, "", "", Panes, "resize pane down", "Resize the focused pane downward."),
                (resize_pane_up, ResizePaneUp, "", "", Panes, "resize pane up", "Resize the focused pane upward."),
                (resize_pane_right, ResizePaneRight, "", "", Panes, "resize pane right", "Resize the focused pane toward the right."),
                (equalize_panes, EqualizePanes, "", "", Panes, "equalize panes", "Give every pane of the workspace an equal share of the space."),
                (toggle_sidebar, ToggleSidebar, "prefix+b", "ctrl+shift+b", Panes, "toggle sidebar", "Toggle sidebar collapse."),
                (focus_pane_left, FocusPaneLeft, "prefix+h", "ctrl+alt+h", Panes, "focus pane left", "Focus the pane to the left."),
                (focus_pane_down, FocusPaneDown, "prefix+j", "ctrl+alt+j", Panes, "focus pane down", "Focus the pane below."),
                (focus_pane_up, FocusPaneUp, "prefix+k", "ctrl+alt+k", Panes, "focus pane up", "Focus the pane above."),
                (focus_pane_right, FocusPaneRight, "prefix+l", "ctrl+alt+l", Panes, "focus pane right", "Focus the pane to the right."),
                (swap_pane_left, SwapPaneLeft, "prefix+shift+h", "ctrl+alt+shift+h", Panes, "swap pane left", "Swap the focused pane with the pane to the left."),
                (swap_pane_down, SwapPaneDown, "prefix+shift+j", "ctrl+alt+shift+j", Panes, "swap pane down", "Swap the focused pane with the pane below."),
                (swap_pane_up, SwapPaneUp, "prefix+shift+k", "ctrl+alt+shift+k", Panes, "swap pane up", "Swap the focused pane with the pane above."),
                (swap_pane_right, SwapPaneRight, "prefix+shift+l", "ctrl+alt+shift+l", Panes, "swap pane right", "Swap the focused pane with the pane to the right."),
                (cycle_pane_next, CyclePaneNext, "prefix+tab", "", Panes, "cycle pane next", "Cycle to the next pane."),
                (cycle_pane_previous, CyclePanePrevious, "prefix+shift+tab", "", Panes, "cycle pane previous", "Cycle to the previous pane."),
                (last_pane, LastPane, "", "", Panes, "last pane", "Focus the last focused pane across workspaces."),
            }
            indexed {
                (switch_workspace, SwitchWorkspace, "prefix+1..9", "ctrl+alt+1..9", Workspaces, "switch workspace 1-9", "Switch to a workspace by index from prefix mode.", "next workspace"),
                (focus_agent, FocusAgent, "", "", Workspaces, "focus agent 1-9", "Focus a sidebar agent by index.", "next agent"),
            }
            navigate {
                (navigate_back, back, Back, "esc", "esc", Navigation, "back", "Leave navigate mode."),
                (navigate_up, up, Up, "up", "up", Navigation, "workspaces and agents", "Move the selection up through the agent list, then the workspace list above it."),
                (navigate_down, down, Down, "down", "down", Navigation, "workspaces and agents", "Move the selection down the workspace list, then the agent list below it."),
                (navigate_open, open, Open, "enter", "enter", Navigation, "open selection", "Open the selected workspace, focus the selected agent's pane, or choose a machine's Connect or Restart."),
            }
            local {
                (commands, Commands, "ctrl+shift+p"),
                (interrupt, Interrupt, ""),
                (interrupt_master, InterruptMaster, ""),
                (interrupt_agent, InterruptAgent, ""),
                (master_previous, MasterPrevious, "ctrl+up"),
                (master_next, MasterNext, "ctrl+down"),
                (master_start, MasterStart, "ctrl+home"),
                (master_end, MasterEnd, "ctrl+end"),
                (picture, Picture, "ctrl+shift+s"),
                (builds, Builds, "ctrl+shift+j"),
                (meters, Meters, "ctrl+shift+k"),
                (copy_meters, CopyMeters, ""),
                (vector_text, VectorText, ""),
                (limits, Limits, "ctrl+shift+y"),
                (settings, Settings, "ctrl+shift+e"),
                (reset_layout, ResetLayout, "ctrl+shift+l"),
                (copy, Copy, "ctrl+shift+c"),
                (paste, Paste, "ctrl+shift+v"),
                (speech, Speech, "alt"),
                (speech_master, SpeechMaster, "alt+shift"),
                (toggle_speech, ToggleSpeech, ""),
                (toggle_speech_master, ToggleSpeechMaster, ""),
                (language, Language, "ctrl+shift+g"),
                (microphone, Microphone, "ctrl+shift+i"),
                (next_machine, NextMachine, "ctrl+shift+n"),
                (attention, Attention, "ctrl+shift+a"),
            }
        }
    };
}
