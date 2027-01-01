//! Rust-owned popovers stay reachable even when Lua hides the sidebar.
//! The window owns popup gestures and command queries. Shell dialogs keep editors,
//! selection, confirmation and endpoint checks as terminal input.
mod popup;
use crate::{Action, Desktop, input::Owner, terminal};
use gpui::{
    Context, Div, FontWeight, Keystroke, MouseButton, ScrollHandle, div, prelude::*, px, rgb, rgba,
};
use shepr_client::WindowDestination;
use shepr_config::{IndexedAction, WindowKey as W};
use shepr_protocol::ClientKeyKind as Kind;

use shepr_termio::input::KeybindAction;

#[derive(Clone)]
enum Run {
    Local(W),
    Shell(shepr_client::WindowCommand),
    Index(KeybindAction),
    Transcript(W),
    NewSession(Option<(String, usize)>),
    Navigation,
}

impl Run {
    fn allowed_in_master(&self) -> bool {
        use crate::input::commands::{master_command, master_navigation};
        match self {
            Self::Local(name) | Self::Transcript(name) => master_command(*name),
            Self::Shell(command) => master_navigation(command.binding()),
            Self::Index(action) => master_navigation(*action),
            Self::Navigation => false,
            Self::NewSession(_) => true,
        }
    }
}

struct Command {
    label: String,
    keys: String,
    action: Run,
}
impl Command {
    fn list(keys: &shepr_config::WindowBindings, session: Option<(String, usize)>) -> Vec<Self> {
        let mut rows = crate::input::commands::LOCAL
            .iter()
            .map(|&(name, label, _)| Self {
                label: label.into(),
                keys: keys.window_label(name),
                action: Run::Local(name),
            })
            .collect::<Vec<_>>();
        rows.extend(
            crate::input::commands::TRANSCRIPT
                .iter()
                .map(|&(name, label, _)| Self {
                    label: label.into(),
                    keys: keys.window_label(name),
                    action: Run::Transcript(name),
                }),
        );
        rows.extend(
            shepr_client::WindowCommand::list(keys)
                .into_iter()
                .map(|command| Self {
                    label: command.label.into(),
                    keys: command.keys.clone(),
                    action: Run::Shell(command),
                }),
        );
        for indexed in [IndexedAction::SwitchWorkspace, IndexedAction::FocusAgent] {
            for (i, keys) in keys.indexed_labels(indexed) {
                let (verb, action) = match indexed {
                    IndexedAction::SwitchWorkspace => {
                        ("Switch to workspace", KeybindAction::SwitchWorkspace(i))
                    }
                    IndexedAction::FocusAgent => ("Focus agent", KeybindAction::FocusAgent(i)),
                };
                rows.push(Self {
                    label: format!("{verb} {}", i + 1),
                    keys,
                    action: Run::Index(action),
                });
            }
        }
        for (name, label) in [
            (W::Back, "Navigation: back"),
            (W::Up, "Navigation: up"),
            (W::Down, "Navigation: down"),
            (W::Open, "Navigation: open"),
        ] {
            let keys = keys.window_label(name);
            if !keys.is_empty() {
                rows.push(Self {
                    label: label.to_owned(),
                    keys,
                    action: Run::Navigation,
                });
            }
        }
        rows.sort_by_key(|r| r.keys.is_empty());
        rows.push(Self {
            label: "New session".into(),
            keys: String::new(),
            action: Run::NewSession(session),
        });
        rows
    }
}

/// Help is the bound subset of Commands. Its order is fixed for the session,
/// so a row keeps its original index when the shell filters the list.
pub(crate) fn help_rows(keys: &shepr_config::WindowBindings) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    if let Some(prefix) = keys.prefix {
        rows.push(("Prefix".into(), shepr_config::format_key_chord(prefix)));
    }
    rows.extend(
        Command::list(keys, None)
            .into_iter()
            .filter(|command| !command.keys.is_empty())
            .map(|command| (command.label, command.keys)),
    );
    rows
}

#[derive(Default)]
pub(super) struct Menus {
    popup: popup::Popup,
    destination: Option<WindowDestination>,
    commands: Vec<Command>,
    query: String,
    selected: usize,
    scroll: ScrollHandle,
    // A filter can replace the shortcut at the same visible index.
    revealed: Option<(usize, Option<usize>)>,
}

impl Menus {
    pub(super) fn open(&self) -> bool {
        !self.commands.is_empty()
    }

    pub(super) fn insert(&mut self, text: &str) {
        self.query.extend(
            text.chars()
                .filter(|c| !c.is_control())
                .take(crate::limits::COMMAND_QUERY.saturating_sub(self.query.chars().count())),
        );
        self.selected = 0;
    }

    fn matching(&self) -> impl Iterator<Item = (usize, &str, &str)> {
        self.commands
            .iter()
            .enumerate()
            .map(|(i, c)| (i, c.label.as_str(), c.keys.as_str()))
            .filter(|(_, label, keys)| matches_query(label, keys, &self.query))
    }

    fn reveal(&mut self, index: Option<usize>, help_id: Option<usize>) {
        let target = index.map(|i| (i, help_id));
        if self.revealed != target {
            self.revealed = target;
            if let Some(i) = index {
                self.scroll.scroll_to_item(i);
            }
        }
    }
}

fn matches_query(label: &str, keys: &str, query: &str) -> bool {
    let haystack = format!("{label} {keys}").to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| haystack.contains(word))
}

impl crate::Display {
    fn command_destination(&self) -> Option<&WindowDestination> {
        self.destination().filter(|d| self.nav.focused(d))
    }
}

// Opening without focus retains only layout recovery. A later focus change
// covers the whole list, including recovery. A queued click must pass the same
// check. Compare identity once per pass, then use the live binding targets.
#[derive(Clone, Copy)]
enum CommandFocus<'a> {
    Changed,
    Recovery,
    Focused(&'a WindowDestination),
}

impl Menus {
    fn focus<'a>(&self, display: &'a crate::Display) -> CommandFocus<'a> {
        if !self.open() {
            return CommandFocus::Changed;
        }
        let current = display.command_destination();
        if self.destination.as_ref() != current {
            CommandFocus::Changed
        } else if let Some(d) = current {
            CommandFocus::Focused(d)
        } else {
            CommandFocus::Recovery
        }
    }
}

const COMMANDS_UNAVAILABLE: &str = "Commands unavailable. Press Esc to close.";

impl CommandFocus<'_> {
    fn disabled(self, action: &Run) -> Option<&'static str> {
        match (self, action) {
            (Self::Changed, _) => Some(COMMANDS_UNAVAILABLE),
            (Self::Recovery, Run::Local(W::ResetLayout)) => None,
            (Self::Recovery, _) => Some("Pane unavailable"),
            (Self::Focused(d), Run::Shell(shell)) => d.disabled_reason(shell.binding()),
            (Self::Focused(d), Run::Index(binding)) => d.disabled_reason(*binding),
            (Self::Focused(_), _) => None,
        }
    }
}

impl Desktop {
    fn disabled(&self, index: usize, focus: CommandFocus<'_>) -> Option<&'static str> {
        let Some(command) = self.menus.commands.get(index) else {
            return Some("Command unavailable");
        };
        if let Some(reason) = focus.disabled(&command.action) {
            return Some(reason);
        }
        if self.panes_covered() && !command.action.allowed_in_master() {
            return Some("Return to the workspace first");
        }
        match &command.action {
            Run::Local(W::CopyMeters) if self.figures().is_none() => {
                Some("Enable meters and wait for a sample")
            }
            Run::Local(W::Limits) if self.display.accounts.is_empty() => {
                Some("No limits available")
            }
            Run::Local(W::Attention) if self.display.nav.next_blocked().is_none() => {
                Some("No blocked agent")
            }
            Run::Local(W::NextMachine)
                if !self
                    .display
                    .nav
                    .machines
                    .iter()
                    .any(|m| !m.selected && m.target.is_some()) =>
            {
                Some("No other connected machine")
            }
            Run::Local(W::Commands) => Some("Commands is open"),
            Run::Transcript(_) if !self.master.open => Some("Open Master first"),
            Run::Navigation => Some("Available while navigating"),
            _ => None,
        }
    }

    pub(crate) fn open_commands(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(keys) = &self.display.nav.bindings {
            let keys = std::sync::Arc::clone(keys);
            self.close_settings(cx);
            let destination = self.display.command_destination().cloned();
            let mut commands = Command::list(&keys, self.master.session_target());
            if destination.is_none() {
                commands.retain(|c| CommandFocus::Recovery.disabled(&c.action).is_none());
            }
            self.menus = Menus {
                commands,
                destination,
                ..Default::default()
            };
            self.voice.leave_pane();
            self.pressed = None;
            self.marked.clear();
            cx.notify();
        }
    }

    fn run_command(&mut self, index: usize, window: &mut gpui::Window, cx: &mut Context<'_, Self>) {
        if self
            .disabled(index, self.menus.focus(&self.display))
            .is_some()
        {
            return;
        }
        let menu = std::mem::take(&mut self.menus);
        if let Some(action) = menu.commands.get(index).map(|c| c.action.clone()) {
            let Some(destination) = menu.destination else {
                if let Run::Local(name) = action {
                    self.local_command(name, window, cx);
                }
                cx.notify();
                return;
            };
            match action {
                Run::NewSession(target) => {
                    self.show_master(true, cx);
                    self.master.new_session(target);
                }
                Run::Navigation => {}
                Run::Transcript(name) => self.master.navigate_transcript(name.name(), cx),
                Run::Local(name) => self.local_command(name, window, cx),
                Run::Shell(command) => {
                    if command.binding() != KeybindAction::ToggleSidebar {
                        self.show_master(false, cx);
                    }
                    let _result = self
                        .actions
                        .send(Action::Dispatch(command.run(destination)));
                }
                Run::Index(binding) => {
                    self.show_master(false, cx);
                    let _result =
                        self.actions
                            .send(Action::Dispatch(shepr_client::WindowAction::Binding(
                                destination,
                                binding,
                            )));
                }
            }
        }
        self.marked.clear();
        cx.notify();
    }

    pub(super) fn menu_key(
        &mut self,
        owner: Owner,
        k: &Keystroke,
        kind: Kind,
        window: &mut gpui::Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if owner == Owner::Popup {
            self.popup_key(k, kind, cx);
            return true;
        }
        if kind == Kind::Press && owner != Owner::Panel {
            self.menus.popup.anchor = None;
        }
        if owner != Owner::Commands {
            return false;
        }
        let m = k.modifiers;
        if kind == Kind::Release {
            return true;
        }
        let focus = self.menus.focus(&self.display);
        let matching: Vec<_> = self
            .menus
            .matching()
            .map(|(i, _, _)| i)
            .filter(|i| self.disabled(*i, focus).is_none())
            .collect();
        match k.key.as_str() {
            "escape" => self.menus = Menus::default(),
            "enter" | "return" if kind == Kind::Press => {
                if let Some(&index) = matching.get(self.menus.selected) {
                    self.run_command(index, window, cx);
                }
            }
            "up" => self.menus.selected = self.menus.selected.saturating_sub(1),
            "down" => {
                self.menus.selected =
                    (self.menus.selected + 1).min(matching.len().saturating_sub(1));
            }
            "backspace" => {
                self.menus.query.pop();
                self.menus.selected = 0;
            }
            _ if crate::input::paste_shortcut(k, true) => {
                if let Some(text) = cx
                    .read_clipboard(gpui::ClipboardKind::Standard)
                    .and_then(|i| i.text())
                {
                    self.menus.insert(&text);
                }
            }
            _ if !m.control && !m.platform && !m.alt => {
                if let Some(text) = &k.key_char {
                    self.menus.insert(text);
                }
            }
            _ => {}
        }
        self.marked.clear();
        cx.notify();
        true
    }

    pub(super) fn command_launcher(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let accent = self.accent();
        div()
            .id("commands")
            .flex_none()
            .px_2()
            .child("Commands")
            .when_else(
                self.display.nav.bindings.is_some(),
                |d| {
                    d.cursor_pointer()
                        .hover(move |s| s.text_color(rgb(accent)))
                        .on_click(cx.listener(|this, _, _, cx| this.open_commands(cx)))
                        .role(gpui::Role::Button)
                        .aria_label("Commands")
                },
                |d| d.when(self.context_destination().is_none(), |d| d.opacity(0.38)),
            )
    }

    pub(super) fn with_menus(
        &mut self,
        mut root: Div,
        window: &gpui::Window,
        cx: &Context<'_, Self>,
    ) -> Div {
        if self.panes_covered() && !self.menus.open() {
            return root;
        }
        // A reconnect cannot redirect a query or turn the next key into
        // terminal input. Leave dismissal to the user.
        let focus = self.menus.focus(&self.display);
        if self.menus.open() && matches!(focus, CommandFocus::Changed) {
            return root.child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(rgba(0x080e1677))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .p_3()
                            .bg(rgb(self.layout.style.chrome))
                            .font_family(self.settings.body())
                            .text_size(self.settings.ui(16.))
                            .child(COMMANDS_UNAVAILABLE),
                    ),
            );
        }
        let destination = self.display.destination();
        let style = self.layout.style;
        let accent = self.accent();
        let card = || {
            div()
                .font_family(self.settings.body())
                .text_color(rgb(style.text))
                .text_size(px(style.font.into()))
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded_lg()
                .shadow_lg()
                .bg(rgb(style.chrome))
                .border_1()
                .border_color(rgb(style.hover))
                .max_w_full()
        };
        if !self.panes_covered()
            && let Some(destination) = destination
            && let Some((title, body)) = destination.notice.as_deref()
        {
            let dismiss = destination.clone();
            root = root.child(
                card()
                    .absolute()
                    .top_3()
                    .right_3()
                    .w(px(440.))
                    .max_h_full()
                    .occlude()
                    .child(
                        div().flex().justify_between().child(title.clone()).child(
                            div()
                                .id("dismiss-card")
                                .role(gpui::Role::Button)
                                .aria_label("Dismiss")
                                .cursor_pointer()
                                .text_color(rgb(accent))
                                .on_click(cx.listener(move |this, _, _, _| {
                                    let _result =
                                        this.actions.send(Action::Dispatch(dismiss.dismiss()));
                                }))
                                .child("Dismiss"),
                        ),
                    )
                    .child(
                        div()
                            .id("card-body")
                            .overflow_y_scroll()
                            .child(body.clone()),
                    ),
            );
        }
        if !self.menus.open() && destination.is_none_or(|d| d.panel.is_none()) {
            self.menus.revealed = None;
            return root;
        }
        // Popups draw a context menu as native rows.
        if self.context_destination().is_some() {
            return root;
        }
        let model = destination
            .filter(|_| !self.menus.open())
            .and_then(|d| d.panel.as_ref());
        let dialog = model.is_some_and(|p| p.is_dialog());
        let mut panel = card()
            .w(self.settings.ui(if dialog { 340. } else { 560. }))
            .max_h_full()
            .overflow_hidden();
        let mut list = div()
            .id("menu-list")
            .flex()
            .flex_col()
            .min_h_0()
            .max_h(px(320.))
            .overflow_y_scroll()
            .track_scroll(&self.menus.scroll);
        let mut buttons = div().flex().flex_wrap().justify_end().gap_2();
        let heading = |title: String| {
            div()
                .font_weight(FontWeight::BOLD)
                .font_family(self.settings.title())
                .text_size(self.settings.heading(16.))
                .child(title)
        };
        let row = |i: usize, label: String, detail: String, selected: bool| {
            div()
                .id(("choice", i))
                .role(gpui::Role::ListBoxOption)
                .aria_selected(selected)
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .when(selected, |d| {
                    d.bg(rgb(style.selected)).text_color(rgb(accent))
                })
                .child(div().flex_1().min_w_0().truncate().child(label))
                .child(
                    div()
                        .max_w(px(250.))
                        .truncate()
                        .text_color(rgb(style.muted))
                        .child(detail),
                )
        };
        let empty;
        if let (Some(model), Some(destination)) = (model, destination) {
            let help_id = model.selected.and_then(|i| model.rows.get(i)?.help_id());
            self.menus.reveal(model.selected, help_id);
            panel = panel.child(heading(model.title.clone()));
            if !model.body.is_empty() {
                panel = panel.child(
                    div()
                        .id("menu-info")
                        .max_h(px(165.))
                        .overflow_y_scroll()
                        .child(model.body.clone()),
                );
            }
            if let Some((text, cursor)) = &model.editor {
                panel = panel.child(field(
                    &self.settings,
                    window,
                    text,
                    *cursor,
                    &self.marked,
                    accent,
                ));
            }
            for (i, choice) in model.rows.iter().enumerate() {
                let destination = destination.clone();
                let item = choice.clone();
                list = list.child(
                    row(
                        item.help_id().unwrap_or(i),
                        item.label.clone(),
                        item.detail.clone(),
                        (help_id.is_some() || item.disabled_reason.is_none())
                            && model.selected == Some(i),
                    )
                    .aria_label(item.accessible_name())
                    .aria_disabled(item.disabled_reason.is_some())
                    .when(item.disabled_reason.is_none(), |d| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(rgb(style.hover)))
                            .on_click(cx.listener(move |this, _, _, _| {
                                let _result = this
                                    .actions
                                    .send(Action::Dispatch(item.press(destination.clone())));
                            }))
                    }),
                );
            }
            empty = model.rows.is_empty() && model.selected.is_some();
            for (i, button) in model.buttons.iter().enumerate() {
                let item = button.clone();
                let destination = destination.clone();
                buttons = buttons.child(
                    div()
                        .id(("button", i))
                        .role(gpui::Role::Button)
                        .aria_label(button.label.clone())
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(style.selected))
                        .when(i > 0, |d| d.text_color(rgb(accent)))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(style.hover)))
                        .on_click(cx.listener(move |this, _, _, _| {
                            let _result = this
                                .actions
                                .send(Action::Dispatch(item.press(destination.clone())));
                        }))
                        .child(button.label.clone()),
                );
            }
        } else {
            let enabled: Vec<_> = self
                .menus
                .matching()
                .enumerate()
                .filter_map(|(row, (i, _, _))| self.disabled(i, focus).is_none().then_some(row))
                .collect();
            self.menus.selected = self.menus.selected.min(enabled.len().saturating_sub(1));
            let selected = enabled.get(self.menus.selected).copied();
            self.menus.reveal(selected, None);
            panel = panel.child(heading("Commands".into())).child(field(
                &self.settings,
                window,
                &self.menus.query,
                shepr_term::width::text_width(&self.menus.query)
                    .try_into()
                    .unwrap_or_default(),
                &self.marked,
                accent,
            ));
            let mut count = 0;
            for (index, label, keys) in self.menus.matching() {
                let item = row(index, label.into(), keys.into(), selected == Some(count))
                    .aria_label(label.to_owned());
                list = list.child(if let Some(reason) = self.disabled(index, focus) {
                    item.aria_disabled(true)
                        .opacity(0.38)
                        .tooltip(move |_, cx| {
                            cx.new(|_| crate::sidebar::Hint(reason.into())).into()
                        })
                } else {
                    item.cursor_pointer()
                        .hover(|s| s.bg(rgb(style.hover)))
                        .on_click(cx.listener(move |this, _, w, cx| this.run_command(index, w, cx)))
                });
                count += 1;
            }
            empty = count == 0;
            buttons = buttons
                .text_color(rgb(style.muted))
                .child("Type to filter    Up / Down    Enter to run    Esc to close");
        }
        if empty {
            list = list.child("No matches");
        }
        panel = panel.child(list).child(buttons);
        let cancel = model
            .and_then(|p| p.buttons.first())
            .zip(destination)
            .map(|(button, d)| (button.clone(), d.clone()));
        let overlay = div()
            .absolute()
            .inset_0()
            .occlude()
            .on_any_mouse_down(cx.listener(move |this, _, _, cx| {
                if let Some((button, destination)) = &cancel {
                    let _result = this
                        .actions
                        .send(Action::Dispatch(button.press(destination.clone())));
                } else {
                    this.menus = Menus::default();
                    cx.notify();
                }
                cx.stop_propagation();
            }));
        let panel = panel.on_any_mouse_down(|_, _, cx| cx.stop_propagation());
        if dialog && let Some(at) = self.menus.popup.anchor {
            root.child(overlay.child(gpui::anchored().position(at).child(panel)))
        } else {
            root.child(
                overlay
                    .bg(rgba(0x080e1677))
                    .p_3()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(panel),
            )
        }
    }
}

fn field(
    settings: &crate::settings::Settings,
    window: &gpui::Window,
    text: &str,
    cursor: u16,
    marked: &str,
    accent: u32,
) -> Div {
    let mut prefix = text;
    let mut columns = 0;
    for (i, c) in text.char_indices() {
        columns += shepr_term::width::text_width(c.encode_utf8(&mut [0; 4]));
        if columns > usize::from(cursor) {
            prefix = &text[..i];
            break;
        }
    }
    div()
        .relative()
        .flex_none()
        .p_2()
        .bg(rgb(terminal::BACKGROUND))
        .rounded_md()
        .text_size(settings.ui(15.))
        .line_height(settings.ui(22.))
        .overflow_hidden()
        .child(text.to_owned())
        .child(
            div()
                .absolute()
                .top(px(8.))
                .left(px(8.) + settings.measure(window, prefix, 15.))
                .h(settings.ui(20.))
                .border_l_2()
                .border_color(rgb(accent))
                .bg(rgb(terminal::BACKGROUND))
                .child(marked.to_owned()),
        )
}

/// Hide a whole navigation rail (including its pinned header and footer).
/// Groups containing the panes keep their structure and flexible shares.
pub(super) fn compact_layout(layout: &shepr_layout::Layout) -> shepr_layout::Layout {
    use shepr_layout::{Content, Node, Widget};
    fn prune(node: &mut Node) -> bool {
        match &mut node.content {
            Content::Widget(w) => matches!(
                w,
                Widget::Panes | Widget::Tabs | Widget::Status | Widget::Notices
            ),
            Content::Group { children, .. } => {
                children.retain_mut(prune);
                !children.is_empty()
            }
        }
    }
    let mut compact = layout.clone();
    prune(&mut compact.root);
    compact
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_needs_a_visible_master_entry() {
        use shepr_layout::{Axis, Content, Layout, Node, Size, Widget};
        let mut layout = Layout {
            style: Default::default(),
            root: Node {
                size: Size::Weight(1),
                content: Content::Group {
                    axis: Axis::Row,
                    gap: 0,
                    children: vec![
                        Node {
                            size: Size::Pixels(120),
                            content: Content::Widget(Widget::Master),
                        },
                        Node {
                            size: Size::Weight(1),
                            content: Content::Widget(Widget::Panes),
                        },
                    ],
                },
            },
        };
        let visible = |tree: &Layout, width| {
            crate::Plan::new(tree, gpui::size(px(width), px(400.)), false, false)
                .has_usable_master()
        };
        assert!(visible(&layout, 600.));
        assert!(!visible(&compact_layout(&layout), 600.));
        assert!(!visible(&layout, 200.));
        layout.root.content = Content::Widget(Widget::Panes);
        assert!(!visible(&layout, 600.));
    }

    #[test]
    fn collapse_reclaims_the_rail_without_changing_the_layout() {
        use shepr_layout::{Axis, Content, Layout, Node, Size, Widget};
        let widget = |w| Node {
            size: Size::Weight(1),
            content: Content::Widget(w),
        };
        let layout = Layout {
            style: Default::default(),
            root: Node {
                size: Size::Weight(1),
                content: Content::Group {
                    axis: Axis::Row,
                    gap: 6,
                    children: vec![widget(Widget::Sidebar), widget(Widget::Panes)],
                },
            },
        };
        let viewport = gpui::size(px(706.), px(600.));
        let width = |l: &Layout| crate::Plan::new(l, viewport, true, true).panes.size.width;
        assert_eq!(width(&compact_layout(&layout)), viewport.width);
        assert_eq!(width(&layout), px(350.));
    }

    #[test]
    fn help_uses_bound_commands_including_holds_and_expanded_prefixes() {
        let root = std::path::Path::new("/nonexistent/shepr-test-config");
        let paths = shepr_paths::AppPaths::rooted_at(root, Some(root), None).expect("paths");
        let mut config = shepr_config::ClientConfig::default();
        for (name, keys) in [
            ("prefix", "ctrl+a"),
            ("toggle_speech", "prefix+s"),
            ("microphone", ""),
            ("focus_agent", "prefix+2"),
        ] {
            config
                .window_keys
                .insert(name.into(), shepr_config::BindingConfig::one(keys));
        }
        let config = shepr_config::ValidatedClientConfig::validate(&config, None, paths)
            .expect("window shortcuts");
        let rows = help_rows(&config.window_keys);
        for (label, keys) in [
            ("Prefix", "ctrl+a"),
            ("Speak here (hold or double tap)", "alt"),
            ("Speak to Master (hold or double tap)", "alt+shift"),
            ("Toggle hands-free speech", "ctrl+a s"),
            ("Focus agent 2", "ctrl+a 2"),
            ("Navigation: open", "enter"),
        ] {
            assert!(
                rows.iter().any(|(name, key)| name == label && key == keys),
                "{label}"
            );
        }
        assert!(rows.iter().all(|(label, keys)| {
            !keys.is_empty()
                && label != "Choose microphone"
                && label != "Toggle hands-free Master speech"
        }));
    }

    #[test]
    fn master_and_recovery_only_allow_reviewed_commands() {
        let root = std::path::Path::new("/nonexistent/shepr-test-config");
        let paths = shepr_paths::AppPaths::rooted_at(root, Some(root), None).expect("paths");
        let config = shepr_config::ValidatedClientConfig::validate(
            &shepr_config::ClientConfig::default(),
            None,
            paths,
        )
        .expect("defaults");
        for command in Command::list(&config.window_keys, None) {
            let expected = matches!(
                command.label.as_str(),
                "New session"
                    | "Commands and shortcuts"
                    | "Interrupt what is working"
                    | "Interrupt Master"
                    | "Interrupt the focused agent"
                    | "Toggle Master"
                    | "Next connected machine"
                    | "Next blocked agent"
                    | "Copy selection"
                    | "Paste clipboard"
                    | "Save window picture"
                    | "Toggle build queue"
                    | "Toggle performance meters"
                    | "Copy performance figures"
                    | "Toggle vector text"
                    | "Account limits"
                    | "Open settings"
                    | "Restore default layout"
                    | "Speak here (hold or double tap)"
                    | "Speak to Master (hold or double tap)"
                    | "Toggle hands-free speech"
                    | "Toggle hands-free Master speech"
                    | "Switch dictation language"
                    | "Choose microphone"
                    | "Previous Master question"
                    | "Next Master question"
                    | "Start of Master transcript"
                    | "Latest Master message"
                    | "toggle sidebar"
                    | "previous workspace"
                    | "next workspace"
            ) || command.label.starts_with("Switch to workspace ");
            assert!(CommandFocus::Changed.disabled(&command.action).is_some());
            assert_eq!(
                CommandFocus::Recovery.disabled(&command.action).is_none(),
                command.label == "Restore default layout"
            );
            assert_eq!(
                command.action.allowed_in_master(),
                expected,
                "{}",
                command.label
            );
        }
        assert!(!Run::Index(KeybindAction::FocusAgent(0)).allowed_in_master());
        assert!(!Run::Local(W::Detach).allowed_in_master());
        assert!(!Run::Transcript(W::Detach).allowed_in_master());
    }

    #[test]
    fn query_combines_shortcut_and_command_words() {
        assert!(matches_query("split right", "F12", "f12  SPLIT"));
        assert!(!matches_query("split down", "F12", "right f12"));
        let mut menu = Menus::default();
        menu.insert("s\np\tlit");
        assert_eq!(menu.query, "split");
        menu.insert(&"a".repeat(crate::limits::COMMAND_QUERY));
        assert_eq!(menu.query.chars().count(), crate::limits::COMMAND_QUERY);
    }
}
