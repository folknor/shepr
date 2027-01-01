//! Navigation is an owned projection of the same ordered rows as the TUI.
//! Only the worker reads the live session. Clicks carry the displayed generation.
use crate::{
    Action, Desktop,
    chrome::{EDGE, INSET, Icon, PAD, icon_button, section},
    terminal,
};
use gpui::{Div, FontWeight, div, prelude::*, px, rgb};
use shepr_client::{
    ClientEndpointId, LocationTarget, MachineState, WindowAction, WindowSession, WindowTarget,
};
use shepr_layout::{Style, Widget};
use shepr_protocol::{AgentStatus, PublicPaneId, WorkspaceId};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Navigation {
    pub bindings: Option<std::sync::Arc<shepr_config::WindowBindings>>,
    pub machines: Vec<Machine>,
    agents: Vec<Agent>,
}

pub(crate) struct Machine {
    pub target: Option<WindowTarget>,
    focused: Option<PublicPaneId>,
    panes: Vec<PublicPaneId>,
    pub selected: bool,
    id: ClientEndpointId,
    state: Option<MachineState>,
    hint: String,
    preview: Option<LocationTarget>,
    pub label: String,
    pub spaces: Vec<Space>,
    /// Colours of its entries. None while it is unreachable.
    colors: Option<shepr_term::host_tint::HostPillColors>,
    /// The most urgent state among its agents, None without any.
    agents: Option<AgentStatus>,
    pub builds: shepr_protocol::builds::Builds,
}

impl Machine {
    pub(crate) fn online(&self) -> bool {
        self.target.is_some()
    }

    /// Its hue as text and as the ground of a row. None while it is unreachable.
    pub(crate) fn hue(&self) -> Option<(gpui::Rgba, gpui::Rgba)> {
        self.colors.map(|c| (packed(c.accent), packed(c.tint)))
    }

    /// Its row stands for its only workspace too. Workspace rows need several.
    fn condensed(&self) -> bool {
        self.spaces.len() < 2
    }

    /// Whether keyboard navigation is on the row of `id`.
    fn previewed(&self, id: LocationTarget) -> bool {
        self.preview == Some(id)
            || id == LocationTarget::Machine
                && self.condensed()
                && matches!(self.preview, Some(LocationTarget::Workspace(_)))
    }
}

pub(crate) struct Space {
    pub id: WorkspaceId,
    pub name: String,
    pub directory: Option<String>,
    pub agent: Option<&'static str>,
    pub focused: bool,
    pub state: Option<AgentStatus>,
    detail: String,
}

impl Space {
    /// What its row leaves out: branch, commits ahead and behind, zoom, and the
    /// directory of a repeated name.
    fn hint(&self) -> String {
        [
            self.name.as_str(),
            self.detail.trim(),
            self.directory.as_deref().unwrap_or_default(),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("  ")
    }
}

struct Agent {
    snapshot: shepr_protocol::ClientShellAgent,
    machine: usize,
    pane: PublicPaneId,
    /// What the entry shows: folder, then the agent at the right, then the
    /// terminal title.
    heading: String,
    kind: String,
    title: Option<String>,
    /// The fuller description in the tooltip and the accessible name.
    name: String,
    detail: String,
    state: AgentStatus,
    focused: bool,
    stale: bool,
}

// Keep the public ID first even when the distinguishing path would clip.
// Skip common trailing components (often the project name itself).
fn collision_names(rows: &[shepr_protocol::ClientShellWorkspace]) -> HashMap<WorkspaceId, String> {
    let mut groups = HashMap::<_, Vec<_>>::new();
    for row in rows {
        groups.entry(&row.label).or_default().push(row);
    }
    let mut names = HashMap::new();
    for group in groups.values().filter(|g| g.len() > 1) {
        for row in group {
            // Skip the suffix shared with this row's closest neighbour.
            let skip = group
                .iter()
                .filter(|w| w.directory != row.directory)
                .map(|w| {
                    row.directory
                        .rsplit('/')
                        .zip(w.directory.rsplit('/'))
                        .take_while(|(a, b)| a == b)
                        .count()
                })
                .max();
            let mut name = format!("{} {}", row.workspace_id, row.label);
            if let Some(n) = skip
                && let Some(part) = row
                    .directory
                    .rsplit('/')
                    .nth(n)
                    .filter(|part| !part.is_empty())
            {
                name.push_str(&format!(" / {part}"));
            }
            names.insert(row.workspace_id, name);
        }
    }
    names
}

impl Navigation {
    pub(crate) fn next_blocked(&self) -> Option<WindowAction> {
        let current = self
            .agents
            .iter()
            .position(|a| a.focused && self.machines[a.machine].selected);
        self.agents
            .iter()
            .cycle()
            .skip(current.map_or(0, |i| i + 1))
            .take(self.agents.len())
            .filter(|a| !a.stale && a.state == AgentStatus::Blocked)
            .find_map(|a| {
                self.machines[a.machine]
                    .target
                    .clone()
                    .map(|t| WindowAction::Navigate(t, LocationTarget::Pane(a.pane)))
            })
    }

    pub(crate) fn master_target(&self) -> Option<(WindowTarget, bool)> {
        let machine = self.machines.iter().find(|m| {
            m.label
                .eq_ignore_ascii_case(shepr_api::schema::master::HOST)
        })?;
        Some((
            machine.target.clone()?,
            machine.id == ClientEndpointId::Local,
        ))
    }

    pub(crate) fn name_route(
        &self,
        pane: Option<&shepr_client::WindowDestination>,
    ) -> Option<(WindowTarget, shepr_protocol::names::Context)> {
        use shepr_protocol::names::Context;
        let Some(d) = pane else {
            return Some((self.master_target()?.0, Context::Host));
        };
        self.machines.iter().find_map(|m| {
            let t = m.target.as_ref()?;
            if !d.reached(t, m.focused) {
                return None;
            }
            Some((t.clone(), Context::Pane(m.focused?)))
        })
    }

    pub(crate) fn working_agent(
        &self,
        d: &shepr_client::WindowDestination,
    ) -> Option<(WindowTarget, shepr_protocol::ClientShellAgent)> {
        if !self.focused(d) {
            return None;
        }
        let a = self.agents.iter().find(|a| {
            !a.stale
                && a.state == AgentStatus::Working
                && self.machines[a.machine]
                    .target
                    .as_ref()
                    .is_some_and(|t| d.reached(t, Some(a.pane)))
        })?;
        Some((self.machines[a.machine].target.clone()?, a.snapshot.clone()))
    }

    /// Presented Idle includes Unknown. This hint cannot establish a live
    /// prompt, a foreground match or even an idle owner.
    pub(crate) fn dictation_intent(
        &self,
        d: &shepr_client::WindowDestination,
    ) -> shepr_protocol::DictationIntent {
        use shepr_protocol::DictationIntent;
        if self.agents.iter().any(|a| {
            a.snapshot.agent.supports_dictation_enter()
                && !a.stale
                && a.state != AgentStatus::Blocked
                && self.machines[a.machine]
                    .target
                    .as_ref()
                    .is_some_and(|t| d.reached(t, Some(a.pane)))
        }) {
            DictationIntent::CheckForEnter
        } else {
            DictationIntent::PasteOnly
        }
    }

    pub(super) fn focused(&self, destination: &shepr_client::WindowDestination) -> bool {
        self.machines.iter().any(|m| {
            m.selected
                && m.preview.is_none()
                && m.target
                    .as_ref()
                    .is_some_and(|target| destination.reached(target, m.focused))
        })
    }

    pub(super) fn status(&self, status: &str) -> String {
        if !status.is_empty() {
            return status.to_owned();
        }
        self.machines
            .iter()
            .find(|m| m.selected)
            .map_or_else(String::new, |m| {
                format!(
                    "{}   {} workspaces   {} agents across all hosts",
                    m.label,
                    m.spaces.len(),
                    self.agents.len()
                )
            })
    }

    pub(super) fn reveal(&self, widget: Widget) -> Option<usize> {
        let mut index = 0;
        let mut focused = None;
        for m in &self.machines {
            if matches!(widget, Widget::Sidebar | Widget::Machines) {
                if m.previewed(LocationTarget::Machine) {
                    return Some(index);
                }
                if m.selected {
                    focused = Some(index);
                }
                index += 1;
            }
            if widget == Widget::Workspaces || widget == Widget::Sidebar && !m.condensed() {
                for w in &m.spaces {
                    if m.preview == Some(LocationTarget::Workspace(w.id)) {
                        return Some(index);
                    }
                    if m.selected && w.focused {
                        focused = Some(index);
                    }
                    index += 1;
                }
            }
        }
        if matches!(widget, Widget::Sidebar | Widget::Agents) {
            let position = |wanted: &dyn Fn(&Agent) -> bool| {
                let at = self.agents.iter().position(wanted)?;
                Some(index + 1 + at)
            };
            return position(&|a| {
                self.machines[a.machine].preview == Some(LocationTarget::Pane(a.pane))
            })
            .or_else(|| position(&|a| a.focused && self.machines[a.machine].selected))
            .or(focused);
        }
        focused
    }

    pub(super) fn disconnected(
        bindings: Option<std::sync::Arc<shepr_config::WindowBindings>>,
    ) -> Self {
        Self {
            bindings,
            ..Self::default()
        }
    }

    pub(super) fn read(session: &WindowSession) -> Self {
        let mut nav = Self::disconnected(Some(session.bindings()));
        let mut agents = HashMap::new();
        let presented = session.view().presented;
        for endpoint in session.endpoints() {
            let mut machine = Machine {
                label: endpoint.label.to_owned(),
                id: endpoint.id.clone(),
                state: endpoint.machine,
                hint: endpoint
                    .diagnostic
                    .filter(|_| endpoint.target.is_none())
                    .unwrap_or_default()
                    .to_owned(),
                preview: endpoint.preview,
                selected: endpoint.id == presented,
                colors: endpoint.colors.filter(|_| endpoint.target.is_some()),
                agents: endpoint.agents,
                builds: endpoint
                    .snapshot
                    .map_or_else(Default::default, |s| s.builds.clone()),
                target: endpoint.target,
                focused: endpoint.snapshot.and_then(|s| s.focused_pane_id),
                panes: vec![],
                spaces: vec![],
            };
            if let Some(snapshot) = endpoint.snapshot {
                let panes: HashMap<_, _> = snapshot.panes.iter().map(|p| (p.pane_id, p)).collect();
                machine.panes.extend(panes.keys().copied());
                let mut names = HashMap::new();
                let mut collisions = collision_names(&snapshot.workspaces);
                for w in &snapshot.workspaces {
                    names.insert(w.workspace_id, machine.spaces.len());
                    let mut detail = w.branch.clone().unwrap_or_default();
                    if let Some((ahead, behind)) = w.git_ahead_behind {
                        if ahead > 0 {
                            detail.push_str(&format!("  +{ahead}"));
                        }
                        if behind > 0 {
                            detail.push_str(&format!("  -{behind}"));
                        }
                    }
                    if w.zoomed {
                        detail.push_str("  Zoom");
                    }
                    machine.spaces.push(Space {
                        id: w.workspace_id,
                        directory: collisions
                            .contains_key(&w.workspace_id)
                            .then(|| w.directory.clone()),
                        name: collisions
                            .remove(&w.workspace_id)
                            .unwrap_or_else(|| w.label.clone()),
                        focused: snapshot.focused_workspace_id == Some(w.workspace_id),
                        agent: None,
                        state: None,
                        detail,
                    });
                }
                for a in &snapshot.agents {
                    let Some(&index) = names.get(a.pane_id.workspace_id()) else {
                        continue;
                    };
                    let space = &mut machine.spaces[index];
                    space.state = Some(snapshot.workspaces[index].agent_status);
                    if space.directory.is_some() {
                        let label = a.agent.label();
                        space.agent = Some(match space.agent {
                            Some(previous) if previous != label => "Mixed",
                            _ => label,
                        });
                    }
                    agents.insert(
                        (endpoint.id, a.pane_id),
                        (
                            nav.machines.len(),
                            a,
                            index,
                            endpoint.hue_shared,
                            panes
                                .get(&a.pane_id)
                                .and_then(|p| p.display_label())
                                .filter(|label| *label != snapshot.workspaces[index].label),
                        ),
                    );
                }
            }
            nav.machines.push(machine);
        }
        for row in session.agents() {
            let Some((machine, a, workspace, hue_shared, pane)) =
                agents.remove(&(row.endpoint, row.pane))
            else {
                continue;
            };
            let space = &nav.machines[machine].spaces[workspace];
            let mut detail = format!("{} / {}", nav.machines[machine].label, space.name);
            let title = a.terminal_title_stripped.clone().filter(|s| !s.is_empty());
            if let Some(title) = &title {
                detail.push_str(&format!(" / {title}"));
            }
            let folder = row.folder.unwrap_or(&space.name);
            let mut kind = a.agent.label().to_owned();
            if hue_shared {
                kind.push_str(&format!(" · {}", nav.machines[machine].label));
            }
            let mut name = a.agent.label().to_owned();
            if let Some(label) = pane {
                name.push_str(&format!("  {label}"));
            }
            nav.agents.push(Agent {
                snapshot: a.clone(),
                machine,
                pane: row.pane,
                heading: folder.to_owned(),
                kind,
                title,
                name,
                detail,
                state: row.status,
                focused: row.focused,
                stale: row.stale,
            });
        }
        nav
    }
}

pub(crate) struct Hint(pub String);

impl Render for Hint {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<'_, Self>,
    ) -> impl IntoElement {
        let root = window.root::<crate::voice::Root>().flatten();
        let settings = root.as_ref().map(|root| &root.read(cx).0.read(cx).settings);
        div()
            .when_some(settings, |d, s| {
                d.font_family(s.body()).text_size(s.ui(13.))
            })
            .p_2()
            .max_w(px(380.))
            .rounded_md()
            .bg(rgb(0x304353))
            .text_color(rgb(terminal::FOREGROUND))
            .child(self.0.clone())
    }
}

pub(crate) fn muted(style: Style) -> Div {
    div()
        .text_size(px(style.small.into()))
        .text_color(rgb(style.muted))
}
pub(crate) fn line() -> Div {
    div().flex().items_center().gap(px(8.)).w_full()
}
pub(crate) fn title(name: String) -> Div {
    div().flex_1().min_w_0().truncate().child(name)
}
pub(crate) fn dot(style: Style, state: AgentStatus) -> Div {
    let color = match state {
        // No hue: each of those stands for a machine or a call for attention.
        AgentStatus::Idle => style.muted,
        AgentStatus::Working => style.working,
        AgentStatus::Blocked => style.blocked,
    };
    div()
        .flex_none()
        .size(px(8.))
        .rounded_full()
        .border_1()
        .border_color(rgb(color))
        .when(state != AgentStatus::Idle, |d| d.bg(rgb(color)))
}

/// The state dot of a row, or the room it would take.
fn dot_column(style: Style, state: Option<AgentStatus>) -> Div {
    state.map_or_else(|| div().flex_none().size(px(8.)), |state| dot(style, state))
}

pub(crate) fn packed(color: shepr_term::RgbColor) -> gpui::Rgba {
    rgb(u32::from_be_bytes([0, color.r, color.g, color.b]))
}

impl Desktop {
    pub(super) fn accent(&self) -> u32 {
        if let Some(color) = self.layout.style.accent {
            return color;
        }
        self.display
            .chrome_surface()
            .map_or(0x80b8ff, |s| terminal::color(s.accent, 0x80b8ff))
    }

    pub(super) fn workspace_menu(
        &mut self,
        target: WindowTarget,
        id: WorkspaceId,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        self.show_master(false, cx);
        let _result = self
            .actions
            .send(Action::Dispatch(WindowAction::WorkspaceMenu(target, id)));
    }

    fn row(
        &self,
        cx: &gpui::Context<'_, Self>,
        m: &Machine,
        id: LocationTarget,
        focused: bool,
        (label, body): (String, Div),
        hint: String,
    ) -> gpui::Stateful<Div> {
        let sender = self.actions.clone();
        let context = m.target.clone();
        let target = m.target.clone();
        let endpoint = m.id.clone();
        let action = m
            .state
            .and_then(MachineState::action)
            .filter(|_| id == LocationTarget::Machine);
        let (plain, selected, hover) = match m.colors {
            Some(colors) => (
                Some(packed(colors.tint)),
                packed(colors.tint_focused),
                packed(colors.tint_focused),
            ),
            None => (
                None,
                rgb(self.layout.style.selected),
                rgb(self.layout.style.hover),
            ),
        };
        div()
            .id(gpui::SharedString::from(format!("{}-{id:?}", m.label)))
            .role(gpui::Role::ListBoxOption)
            .aria_label(label)
            .aria_selected(m.selected && (focused || id == LocationTarget::Machine))
            .aria_disabled(target.is_none() && action.is_none())
            .on_mouse_down(gpui::MouseButton::Right, {
                let endpoint = endpoint.clone();
                let state = m.state;
                let selected = m.selected;
                cx.listener(move |this, _, _, cx| {
                    this.sidebar_menu(endpoint.clone(), context.clone(), id, state, selected, cx);
                })
            })
            .when(!self.popup_open() && !hint.is_empty(), |d| {
                d.tooltip(move |_, cx| cx.new(|_| Hint(hint.clone())).into())
            })
            .flex_none()
            .px(px(PAD))
            .py(px(self.layout.style.padding.into()))
            .rounded_md()
            .when_some(plain, Styled::bg)
            .when(focused && m.selected, |d| d.bg(selected))
            .when(
                focused && m.selected && matches!(id, LocationTarget::Pane(_)),
                |d| {
                    let mark = m.colors.map_or(rgb(self.accent()), |c| packed(c.accent));
                    d.relative().child(
                        div()
                            .absolute()
                            .left(px(3.))
                            .top(px(9.))
                            .bottom(px(9.))
                            .w(px(2.))
                            .rounded_full()
                            .bg(mark),
                    )
                },
            )
            .when(m.previewed(id), |d| {
                d.border_1().border_color(rgb(self.accent()))
            })
            .when(target.is_some() || action.is_some(), |d| {
                d.cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.close_settings(cx);
                            if this.master.open
                                && let (Some(t), LocationTarget::Pane(pane)) = (&target, id)
                            {
                                let navigation = this.master.navigate();
                                let deadline =
                                    std::time::Instant::now() + crate::limits::OPEN_PANE_TIMEOUT;
                                this.open_chat_pane(navigation, t.clone(), pane, deadline, cx);
                                return;
                            }
                            this.show_master(false, cx);
                            if let Some(action) = action {
                                let _result =
                                    sender.send(Action::Machine(endpoint.clone(), action));
                            } else if let Some(target) = target.clone() {
                                let _result = sender
                                    .send(Action::Dispatch(WindowAction::Navigate(target, id)));
                            }
                        }),
                    )
            })
            .child(body)
    }

    pub(super) fn sidebar(
        &self,
        cx: &gpui::Context<'_, Self>,
        widget: Widget,
        scroll: &gpui::ScrollHandle,
    ) -> impl IntoElement {
        let style = self.layout.style;
        let nav = &self.display.nav;
        let mut list = div()
            .id(gpui::SharedString::from(format!("{widget:?}")))
            .size_full()
            .overflow_y_scroll()
            .track_scroll(scroll)
            .flex()
            .flex_col()
            .p(px(INSET))
            .gap(px(style.spacing.into()))
            .text_size(px(style.font.into()))
            .line_height(px(f32::from(style.font.max(style.small)) + 4.));
        for m in &nav.machines {
            if matches!(widget, Widget::Sidebar | Widget::Machines) {
                let word = match m.state {
                    Some(state) => Some(state.short_label()),
                    None => m.target.is_none().then_some("Offline"),
                };
                let header = line()
                    .font_weight(FontWeight::MEDIUM)
                    .map(|d| match m.colors {
                        Some(colors) => d.text_color(packed(colors.accent)),
                        None => d.text_color(rgb(style.muted)),
                    })
                    .child(dot_column(style, m.agents))
                    .child(title(m.label.clone()))
                    .when_some(word, |d, word| {
                        d.child(
                            muted(style)
                                .flex_none()
                                .when(m.state.and_then(MachineState::action).is_some(), |d| {
                                    d.text_color(rgb(0x78d5bd))
                                })
                                .child(word),
                        )
                    })
                    .children(self.add_button(m, cx));
                let state = word.or(m.agents.map(|s| s.label())).unwrap_or_default();
                let hint = match m.spaces.as_slice() {
                    [w] if m.hint.is_empty() => w.hint(),
                    _ => m.hint.clone(),
                };
                list = list.child(self.row(
                    cx,
                    m,
                    LocationTarget::Machine,
                    m.condensed() || widget == Widget::Machines,
                    (format!("{} {state}", m.label).trim_end().to_owned(), header),
                    hint,
                ));
            }
            if widget != Widget::Workspaces && (widget != Widget::Sidebar || m.condensed()) {
                continue;
            }
            for w in &m.spaces {
                let label = if widget == Widget::Workspaces && w.directory.is_some() {
                    format!("{} / {}", w.name, m.label)
                } else if widget == Widget::Workspaces {
                    format!("{} / {}", m.label, w.name)
                } else {
                    w.name.clone()
                };
                let body = line()
                    .when(widget == Widget::Sidebar, |d| d.pl(px(16.)))
                    .when_some(m.colors, |d, c| d.text_color(packed(c.text)))
                    .child(dot_column(style, w.state))
                    .child(title(label.clone()))
                    .when_some(m.target.as_ref(), |d, target| {
                        d.child(self.close_button(target, w.id, cx))
                    });
                let state = w.state.map_or("", |s| s.label());
                let row = self.row(
                    cx,
                    m,
                    LocationTarget::Workspace(w.id),
                    w.focused,
                    (format!("{label} {state}").trim_end().to_owned(), body),
                    w.hint(),
                );
                list = list.child(match &m.target {
                    Some(target) => self.reorderable(row, target, w, cx),
                    None => row,
                });
            }
        }
        if !matches!(widget, Widget::Sidebar | Widget::Agents) {
            return list;
        }
        list = list.child(section(style, "Agents", Some(nav.agents.len().to_string())));
        // Say what an agent is only where it tells some apart.
        let mixed = nav
            .agents
            .windows(2)
            .any(|pair| pair[0].kind != pair[1].kind);
        for a in &nav.agents {
            let machine = &nav.machines[a.machine];
            let second = |d: Div| {
                if a.state == AgentStatus::Blocked && !a.stale {
                    return d.text_color(rgb(style.blocked));
                }
                let lit = a.focused && machine.selected;
                d.when_some(machine.colors, |d, c| {
                    d.text_color(if lit {
                        packed(c.text).opacity(0.78)
                    } else {
                        packed(c.dim)
                    })
                })
            };
            let state = if a.stale { "Offline" } else { a.state.label() };
            let heading = line()
                .when_some(machine.colors, |d, c| d.text_color(packed(c.text)))
                .child(dot(style, a.state))
                .child(title(a.heading.clone()))
                .when(a.stale || mixed, |d| {
                    d.child(
                        muted(style)
                            .when_some(machine.colors, |d, c| d.text_color(packed(c.dim)))
                            .flex_none()
                            .child(if a.stale { state } else { &a.kind }.to_owned()),
                    )
                });
            // A title that only repeats the dot or the kind says nothing.
            let told = [state, a.snapshot.agent.label()];
            let title = a.title.clone().filter(|t| {
                !told
                    .iter()
                    .any(|known| known.eq_ignore_ascii_case(t.trim()))
            });
            // Every entry is two lines high, with or without a title.
            let height = 2. * (f32::from(style.font.max(style.small)) + 4.);
            let body = div()
                .flex()
                .flex_col()
                .justify_center()
                .when(title.is_none(), |d| d.min_h(px(height)))
                .child(heading);
            let body = body.when_some(title, |d, text| {
                // Under the heading's text, past the dot and its gap.
                d.child(
                    line().pl(px(16.)).child(
                        second(muted(style))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(text),
                    ),
                )
            });
            list = list.child(self.row(
                cx,
                machine,
                LocationTarget::Pane(a.pane),
                a.focused,
                (format!("{} {state} {}", a.name, a.detail), body),
                format!("{}  {state}\n{}", a.name, a.detail),
            ));
        }
        list.children(self.run_rows(style, cx))
    }
}

impl Desktop {
    /// The foot of the sidebar: what opens over or beside the panes. A button
    /// stays lit while its panel is open.
    pub(super) fn tools(&self, cx: &gpui::Context<'_, Self>) -> Div {
        let style = self.layout.style;
        let button = |icon, name, action, lit| {
            icon_button(
                &self.settings,
                style,
                icon,
                name,
                &self.shortcut_label(action),
                lit,
            )
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .mx(px(INSET))
            .py(px(6.))
            .border_t_1()
            .border_color(rgb(EDGE))
            .child(
                muted(style)
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .pl(px(PAD))
                    .children(self.speech_hint()),
            )
            .child(
                button(
                    Icon::Commands,
                    "Commands",
                    shepr_config::WindowKey::Commands,
                    self.menus.open(),
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_commands(cx))),
            )
            .child(
                button(
                    Icon::Builds,
                    "Builds",
                    shepr_config::WindowKey::Builds,
                    self.builds.open && !self.settings.open,
                )
                .on_click(cx.listener(|this, _, _, cx| this.toggle_builds(cx))),
            )
            .child(
                button(
                    Icon::Settings,
                    "Settings",
                    shepr_config::WindowKey::Settings,
                    self.settings.open,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    if this.settings.open {
                        this.close_settings(cx);
                    } else {
                        this.open_settings(cx);
                    }
                })),
            )
    }

    /// A workspace is added to the machine in view, on the row that names it.
    fn add_button(&self, m: &Machine, cx: &gpui::Context<'_, Self>) -> Option<impl IntoElement> {
        let target = m.target.clone().filter(|_| m.selected)?;
        let style = self.layout.style;
        Some(
            div()
                .id("add-workspace")
                .role(gpui::Role::Button)
                .aria_label("+")
                .flex_none()
                .rounded_sm()
                .hover(|d| d.bg(rgb(style.hover)))
                .tooltip(|_, cx| cx.new(|_| Hint("New workspace".into())).into())
                // The row itself acts on the press.
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.add_workspace(&target, cx);
                }))
                .child(Icon::Plus.draw(px(16.), style.muted)),
        )
    }

    fn close_button(
        &self,
        target: &WindowTarget,
        id: WorkspaceId,
        cx: &gpui::Context<'_, Self>,
    ) -> impl IntoElement {
        let style = self.layout.style;
        let target = target.clone();
        div()
            .id(("close-workspace", id.number()))
            .role(gpui::Role::Button)
            .aria_label("Close workspace")
            .flex_none()
            .rounded_sm()
            .invisible()
            .group_hover(WORKSPACE, Styled::visible)
            .hover(|d| d.bg(rgb(style.hover)))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.show_master(false, cx);
                let action = WindowAction::CloseWorkspace(target.clone(), id);
                let _result = this.actions.send(Action::Dispatch(action));
            }))
            .child(Icon::Close.draw(px(16.), style.muted))
    }
}

/// The hover group of a workspace row and its close button.
pub(crate) const WORKSPACE: &str = "workspace-row";

pub(super) struct Opening {
    navigation: u64,
    target: WindowTarget,
    pane: PublicPaneId,
    dispatched: bool,
    pub(super) failed: bool,
    deadline: std::time::Instant,
    _timer: gpui::Task<()>,
}

#[derive(Debug, Eq, PartialEq)]
enum Arrival {
    Removed,
    Waiting,
    Ready,
}

fn arrival(present: bool, focused: bool, paired: bool) -> Arrival {
    if !present {
        Arrival::Removed
    } else if focused && paired {
        Arrival::Ready
    } else {
        Arrival::Waiting
    }
}

impl Desktop {
    pub(crate) fn open_chat_pane(
        &mut self,
        navigation: u64,
        target: WindowTarget,
        pane: PublicPaneId,
        deadline: std::time::Instant,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        self.opening = Some(Opening {
            navigation,
            target,
            pane,
            dispatched: false,
            failed: false,
            deadline,
            _timer: cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(deadline.saturating_duration_since(std::time::Instant::now()))
                    .await;
                let _result = this.update(cx, |this, cx| {
                    if let Some(opening) = &mut this.opening
                        && opening.navigation == navigation
                    {
                        opening.failed = true;
                        cx.notify();
                    }
                });
            }),
        });
        cx.notify();
    }

    pub(super) fn check_chat_pane(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<'_, Self>,
    ) -> Option<String> {
        let opening = self.opening.as_mut()?;
        if !self.master.current_navigation(opening.navigation) {
            self.opening = None;
            return None;
        }
        opening.failed |= std::time::Instant::now() >= opening.deadline;
        let pane = opening.pane;
        let machine = self
            .display
            .nav
            .machines
            .iter()
            .find(|m| m.target.as_ref() == Some(&opening.target));
        // Drive can see a new pane before the window's next snapshot.
        // Wait on this connection under the same deadline, then send once.
        let present = machine.is_some_and(|m| m.panes.contains(&pane));
        if !opening.dispatched && !opening.failed && machine.is_some() {
            if !present {
                return Some(format!("Opening {pane}..."));
            }
            let action = WindowAction::Navigate(opening.target.clone(), LocationTarget::Pane(pane));
            opening.failed = self.actions.send(Action::Dispatch(action)).is_err();
            opening.dispatched = true;
        }
        let state = arrival(
            present,
            machine.is_some_and(|m| m.selected && m.focused == Some(pane) && m.preview.is_none()),
            self.display
                .surface
                .as_ref()
                .is_some_and(|s| s.destination.reached(&opening.target, Some(pane))),
        );
        opening.failed |= state == Arrival::Removed;
        if opening.failed {
            return Some(format!(
                "Could not reach {pane}. Check the connection and try again."
            ));
        }
        if state == Arrival::Ready && self.display.dialog.is_none() {
            // GPUI may draw synchronously to route an incoming key, without
            // presenting that draw. Keep Master in charge of that key. Only
            // hand off at a frame boundary, after checking the pair again.
            let navigation = opening.navigation;
            cx.on_next_frame(window, move |this, _, cx| {
                if this.master.current_navigation(navigation)
                    && this.display.dialog.is_none()
                    && let Some(opening) = &this.opening
                    && !opening.failed
                    && std::time::Instant::now() < opening.deadline
                    && let Some(s) = &this.display.surface
                    && s.destination.reached(&opening.target, Some(pane))
                    && this.display.nav.focused(&s.destination)
                {
                    this.opening = None;
                    this.show_master(false, cx);
                }
            });
        }
        Some(format!("Opening {pane}..."))
    }
}

#[cfg(test)]
mod navigation_tests {
    use super::*;
    #[test]
    fn collisions_use_stored_directories_and_public_ids_in_any_order() {
        let mut rows = ["/a/src/app", "/b/src/app", "/a/src/app", "/other"]
            .into_iter()
            .enumerate()
            .map(|(i, path)| shepr_protocol::ClientShellWorkspace {
                workspace_id: WorkspaceId::from_number(i + 1).expect("positive"),
                label: if i == 3 { "unique" } else { "app" }.into(),
                directory: path.into(),
                new_workspace_cwd: None,
                branch: None,
                git_ahead_behind: None,
                agent_status: AgentStatus::Idle,
                zoomed: false,
            })
            .collect::<Vec<_>>();
        let names = collision_names(&rows);
        assert_eq!(names.len(), 3);
        assert_eq!(names[&rows[0].workspace_id], "w1 app / a");
        assert_eq!(names[&rows[1].workspace_id], "w2 app / b");
        let mut nested = rows.clone();
        for (row, path) in nested.iter_mut().zip(["/a/x/app", "/b/x/app", "/c/y/app"]) {
            row.directory = path.into();
        }
        let clues = collision_names(&nested);
        assert_eq!(clues[&rows[0].workspace_id], "w1 app / a");
        assert_eq!(clues[&rows[1].workspace_id], "w2 app / b");
        assert_eq!(clues[&rows[2].workspace_id], "w3 app / y");
        rows[0].agent_status = AgentStatus::Working;
        rows[0].branch = Some("new".into());
        rows.reverse();
        assert_eq!(names, collision_names(&rows));
        rows.remove(2);
        assert_eq!(collision_names(&rows)[&WorkspaceId::FIRST], "w1 app");
    }

    #[test]
    fn delayed_activation_and_removed_panes_keep_chat() {
        assert_eq!(arrival(true, false, false), Arrival::Waiting);
        assert_eq!(arrival(true, true, false), Arrival::Waiting);
        assert_eq!(arrival(true, false, true), Arrival::Waiting);
        assert_eq!(arrival(true, true, true), Arrival::Ready);
        assert_eq!(arrival(false, true, true), Arrival::Removed);
    }
}
