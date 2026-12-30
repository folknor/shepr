use crate::shell::presentation::text::{display_width, put_right_text, put_text, truncate_end};
use ratatui::buffer::Buffer;
use ratatui::style::{Modifier, Style};

use crate::limits::MACHINE_NAME_INDENT;
use crate::shell::presentation::status::status_glyph;
use crate::shell::sidebar::host_colors::PillLook;
use crate::shell::sidebar::layout::{
    CollapsedSidebarView, CollapsedSlot, ExpandedSidebarView, ExpandedSlot, SidebarInputs,
    endpoint_signal,
};

use crate::shell::master::{MasterState, MasterStatus};
use ratatui::layout::Rect;
use shepr_protocol::AgentStatus;

pub(in crate::shell) fn draw_collapsed(
    buffer: &mut Buffer,
    view: &CollapsedSidebarView,
    inputs: &SidebarInputs<'_>,
) {
    let palette = inputs.palette;
    let single_endpoint = inputs.single_endpoint();
    crate::shell::presentation::text::render_sidebar_background(buffer, view.area, palette);
    draw_master_button(buffer, view.master, true, inputs);
    let workspace_area = view.workspaces.body;
    for slot in &view.workspaces.slots {
        match slot {
            CollapsedSlot::Machine {
                hit,
                endpoint,
                machine_number,
            } => {
                let endpoint = &inputs.endpoints[*endpoint];
                let rect = hit.rect;
                // The strip has no entry rows: navigate mode's selection of a
                // machine's entry highlights the machine's row.
                if inputs.selected.is_some_and(|selected| {
                    selected.is_machine_entry()
                        && selected.location.endpoint == endpoint.endpoint_id
                }) {
                    buffer.set_style(
                        rect,
                        Style::default().bg(crate::shell::sidebar::workspace_selection_background(
                            palette,
                        )),
                    );
                }
                let label = if endpoint.endpoint_id.is_local() {
                    "L".to_owned()
                } else {
                    machine_number.to_string()
                };
                put_text(
                    buffer,
                    rect.x,
                    rect.y,
                    rect.width.saturating_sub(1),
                    &label,
                    Style::default().fg(if endpoint.state.usable() {
                        palette.text
                    } else {
                        palette.overlay0
                    }),
                );
                if !endpoint.endpoint_id.is_local() {
                    // The strip has no room for a machine's entry: the glyph shows
                    // its state, and the row acts as the entry does.
                    let (glyph, color) = endpoint.row_glyph(palette);
                    put_right_text(
                        buffer,
                        rect,
                        rect.y,
                        glyph,
                        inputs.machine_diagnostics.badge_style(
                            endpoint,
                            palette,
                            Style::default().fg(color),
                        ),
                    );
                }
            }
            CollapsedSlot::Workspace {
                hit,
                machine,
                endpoint,
                entry,
            } => {
                let endpoint = &inputs.endpoints[*endpoint];
                let Some(snapshot) = endpoint.listed_snapshot() else {
                    continue;
                };
                let Some(workspace) = snapshot.workspaces.get(*entry) else {
                    continue;
                };
                let rect = hit.rect;
                let active = &endpoint.endpoint_id == inputs.presented;
                let focused = active
                    && snapshot.focused_workspace_id.as_ref() == Some(&workspace.workspace_id);
                let selected = inputs.selected.is_some_and(|target| {
                    target.matches_workspace(&endpoint.endpoint_id, &workspace.workspace_id)
                });
                let selection_background =
                    crate::shell::sidebar::workspace_selection_background(palette);
                if selected {
                    buffer.set_style(rect, Style::default().bg(selection_background));
                } else if focused {
                    buffer.set_style(
                        rect,
                        Style::default().bg(crate::shell::sidebar::workspace_active_background(
                            palette,
                            inputs.selected.is_some(),
                        )),
                    );
                }
                let stale = endpoint.state.stale();
                // A machine's only workspace is the machine's row.
                let (number, status) = match machine {
                    Some(_) if endpoint.endpoint_id.is_local() => {
                        ("L ".to_owned(), endpoint.agents_status())
                    }
                    Some((_, number)) => (format!("{number:<2}"), endpoint.agents_status()),
                    None if single_endpoint => {
                        (format!("{:<2}", entry + 1), Some(workspace.agent_status))
                    }
                    None => (format!(" {}", entry + 1), Some(workspace.agent_status)),
                };
                let number_width = display_width(&number).min(rect.width);
                let dim = if stale {
                    Modifier::DIM
                } else {
                    Modifier::empty()
                };
                put_text(
                    buffer,
                    rect.x,
                    rect.y,
                    number_width,
                    &number,
                    Style::default()
                        .fg(if (focused || machine.is_some()) && !stale {
                            palette.text
                        } else {
                            palette.overlay0
                        })
                        .add_modifier(dim),
                );
                if let Some(status) = status {
                    let glyph = status_glyph(status, palette, stale);
                    put_text(
                        buffer,
                        rect.x.saturating_add(number_width),
                        rect.y,
                        rect.width.saturating_sub(number_width),
                        glyph.text,
                        glyph.style,
                    );
                }
            }
        }
    }
    if let Some(divider_y) = view.divider_y {
        put_text(
            buffer,
            workspace_area.x,
            divider_y,
            workspace_area.width,
            &"─".repeat(workspace_area.width as usize),
            Style::default().fg(palette.surface_dim),
        );
    }
    crate::shell::sidebar::endpoint_agents::draw_collapsed(buffer, &view.agents, inputs);
    put_text(
        buffer,
        view.toggle.x,
        view.toggle.y,
        view.toggle.width,
        "»",
        Style::default().fg(palette.overlay0),
    );
}

pub(in crate::shell) fn draw_expanded(
    buffer: &mut Buffer,
    view: &ExpandedSidebarView,
    inputs: &SidebarInputs<'_>,
) -> Option<(Rect, &'static str)> {
    let config = inputs.config;
    let palette = inputs.palette;
    let single_endpoint = inputs.single_endpoint();
    let workspace_area = view.workspace_area;
    crate::shell::presentation::text::render_sidebar_background(buffer, view.area, palette);
    draw_master_button(buffer, view.master, false, inputs);
    put_text(
        buffer,
        workspace_area.x,
        workspace_area.y + view.master.height,
        workspace_area.width,
        if single_endpoint {
            " workspaces"
        } else {
            " machines"
        },
        Style::default()
            .fg(palette.overlay0)
            .add_modifier(Modifier::BOLD),
    );
    let body = view.workspaces.body;
    for slot in &view.workspaces.slots {
        match slot {
            ExpandedSlot::Machine { hit, endpoint }
            | ExpandedSlot::MachineEntry {
                machine: hit,
                endpoint,
                ..
            } => draw_machine_row(buffer, hit.rect, *endpoint, None, inputs),
            ExpandedSlot::Workspace {
                machine: Some(hit),
                endpoint,
                entry,
                ..
            } => draw_machine_row(buffer, hit.rect, *endpoint, Some(*entry), inputs),
            ExpandedSlot::Workspace {
                hit,
                machine: None,
                nested,
                endpoint,
                entry,
            } => {
                let endpoint = &inputs.endpoints[*endpoint];
                let Some(snapshot) = endpoint.listed_snapshot() else {
                    continue;
                };
                let Some(workspace) = snapshot.workspaces.get(*entry) else {
                    continue;
                };
                let status = workspace.agent_status;
                let tokens =
                    crate::shell::sidebar::workspace_rows(workspace, status, &config.spaces);
                let endpoint_active = &endpoint.endpoint_id == inputs.presented;
                let selected = inputs.selected.is_some_and(|target| {
                    target.matches_workspace(&endpoint.endpoint_id, &workspace.workspace_id)
                });
                // Drag-reordering moves workspaces of the active machine only.
                let dragged = endpoint_active
                    && inputs
                        .dragged_workspace
                        .is_some_and(|id| id == &workspace.workspace_id);
                let stale = endpoint.state.stale();
                crate::shell::sidebar::render_workspace_rows(
                    buffer,
                    *nested,
                    status,
                    &tokens,
                    crate::shell::sidebar::WorkspaceEntryState {
                        focused: endpoint_active
                            && snapshot.focused_workspace_id.as_ref()
                                == Some(&workspace.workspace_id),
                        selected,
                        navigating: inputs.selected.is_some(),
                        dragged,
                        // A stale endpoint's entries (only the local server keeps
                        // its last snapshot listed while it reconnects) lose
                        // their colours along with the rest of their highlight.
                        look: PillLook::for_endpoint(
                            &config.host_hues,
                            inputs.host_pills,
                            &endpoint.endpoint_id,
                        )
                        .filter(|_| !stale),
                    },
                    palette,
                );
                if stale {
                    buffer.set_style(
                        hit.rect,
                        Style::default()
                            .fg(palette.overlay0)
                            .add_modifier(Modifier::DIM),
                    );
                }
            }
        }
    }
    if let Some(track) = view.workspaces.scrollbar {
        crate::shell::view::list::render_list_scrollbar(
            buffer,
            track,
            view.workspaces.scroll,
            palette,
        );
    }

    if let Some(row) = view.drop_indicator {
        put_text(
            buffer,
            body.x,
            row,
            body.width,
            &"─".repeat(body.width as usize),
            Style::default().fg(palette.accent),
        );
        // A drop target marks the row above the workspace it precedes. Above a machine's
        // first workspace, and below the active machine's last one when another machine
        // follows, that row is a machine row: the machine is drawn again over the marker,
        // so its name and status stay readable and the marker fills the rest of the row.
        for slot in &view.workspaces.slots {
            let (hit, endpoint, workspace) = match slot {
                ExpandedSlot::Machine { hit, endpoint }
                | ExpandedSlot::MachineEntry {
                    machine: hit,
                    endpoint,
                    ..
                } => (hit, *endpoint, None),
                ExpandedSlot::Workspace {
                    machine: Some(hit),
                    endpoint,
                    entry,
                    ..
                } => (hit, *endpoint, Some(*entry)),
                ExpandedSlot::Workspace { machine: None, .. } => continue,
            };
            if hit.rect.y == row {
                draw_machine_row(buffer, hit.rect, endpoint, workspace, inputs);
            }
        }
    }

    if let Some(footer) = &view.footer {
        let footer_y = footer.new_workspace.y;
        put_text(
            buffer,
            workspace_area.x,
            footer_y,
            workspace_area.width,
            &footer.label,
            Style::default().fg(palette.overlay0),
        );
        put_right_text(
            buffer,
            workspace_area,
            footer_y,
            "menu",
            Style::default().fg(palette.overlay0),
        );
    }
    let panel = view.agents.as_ref()?;
    crate::shell::sidebar::endpoint_agents::draw_agent_panel(buffer, panel, inputs);
    panel.usage.draw(buffer, inputs)
}

/// Draws the Master button, highlighted while the chat is open: its state, or its shortcut
/// while no machine is configured to run it. The collapsed strip has room for the glyph only.
fn draw_master_button(
    buffer: &mut Buffer,
    rect: Rect,
    collapsed: bool,
    inputs: &SidebarInputs<'_>,
) {
    if rect.is_empty() {
        return;
    }
    let palette = inputs.palette;
    if inputs.master_open {
        buffer.set_style(rect, Style::default().bg(palette.active_row_bg));
    }
    let style = Style::default()
        .fg(palette.accent)
        .add_modifier(Modifier::BOLD);
    let (glyph, state) = match inputs.master {
        MasterStatus::Unconfigured => (None, inputs.config.keybinds.keybinds.master.label()),
        MasterStatus::Offline => (
            Some(status_glyph(AgentStatus::Idle, palette, true)),
            Some("offline".into()),
        ),
        MasterStatus::Unknown => (
            Some(status_glyph(AgentStatus::Idle, palette, true)),
            Some("checking".into()),
        ),
        MasterStatus::Seen(state) => {
            let (status, text) = match state {
                MasterState::Idle => (AgentStatus::Idle, "idle"),
                MasterState::Working => (AgentStatus::Working, "working"),
                MasterState::Blocked => (AgentStatus::Blocked, "approval"),
            };
            (
                Some(status_glyph(status, palette, false)),
                Some(text.into()),
            )
        }
    };
    if collapsed {
        put_text(buffer, rect.x, rect.y, rect.width, "M", style);
        if let Some(glyph) = glyph {
            put_right_text(buffer, rect, rect.y, glyph.text, glyph.style);
        }
        return;
    }
    let label = if let Some(glyph) = glyph {
        let x = rect.x.saturating_add(1);
        put_text(
            buffer,
            x,
            rect.y,
            rect.width.saturating_sub(1),
            glyph.text,
            glyph.style,
        );
        "   Master"
    } else {
        " Master"
    };
    let start = display_width(label) - 6;
    put_text(
        buffer,
        rect.x.saturating_add(start),
        rect.y,
        rect.width.saturating_sub(start),
        "Master",
        style,
    );
    if let Some(state) = state
        && display_width(label) + display_width(&state) < rect.width
    {
        let style = Style::default().fg(palette.overlay0);
        put_right_text(buffer, rect, rect.y, &state, style);
    }
}

/// Draws the expanded sidebar's row for the machine at `endpoint` in `inputs.endpoints`:
/// its agents' most urgent state, its name in its hue, and at the right what to do or
/// know while it is not connected. `workspace` is the index of the machine's only
/// workspace when the row stands for that too, and then takes its highlights.
fn draw_machine_row(
    buffer: &mut Buffer,
    rect: Rect,
    endpoint: usize,
    workspace: Option<usize>,
    inputs: &SidebarInputs<'_>,
) {
    let endpoint = &inputs.endpoints[endpoint];
    let id = &endpoint.endpoint_id;
    let palette = inputs.palette;
    let stale = endpoint.state.stale();
    let workspace_id = workspace
        .and_then(|index| endpoint.listed_snapshot()?.workspaces.get(index))
        .map(|workspace| workspace.workspace_id);
    let selected = inputs.selected.is_some_and(|selected| match &workspace_id {
        Some(workspace_id) => selected.matches_workspace(id, workspace_id),
        None => selected.is_machine_entry() && &selected.location.endpoint == id,
    });
    let focused = workspace_id.is_some() && id == inputs.presented && !stale;
    let look = PillLook::for_endpoint(&inputs.config.host_hues, inputs.host_pills, id)
        .filter(|_| !stale && !selected);
    let background = if selected {
        Some(crate::shell::sidebar::workspace_selection_background(
            palette,
        ))
    } else {
        look.and_then(|look| look.background(focused)).or_else(|| {
            focused.then(|| {
                crate::shell::sidebar::workspace_active_background(
                    palette,
                    inputs.selected.is_some(),
                )
            })
        })
    };
    if let Some(background) = background {
        buffer.set_style(
            rect.intersection(buffer.area),
            Style::default().bg(background),
        );
    }

    let glyph = if inputs.machine_diagnostics.has(id) {
        let (text, color) = endpoint.row_glyph(palette);
        let style = Style::default().fg(color);
        Some((
            text,
            inputs
                .machine_diagnostics
                .badge_style(endpoint, palette, style),
        ))
    } else {
        endpoint.agents_status().map(|status| {
            let glyph = status_glyph(status, palette, stale);
            (glyph.text, glyph.style)
        })
    };
    if let Some((text, style)) = glyph {
        put_text(
            buffer,
            rect.x.saturating_add(1),
            rect.y,
            rect.width.saturating_sub(1),
            text,
            style,
        );
    }

    let signal = endpoint_signal(endpoint, palette);
    let signal_width = signal
        .as_ref()
        .map_or(0, |(text, ..)| display_width(text).saturating_add(1));
    let name_style = match look {
        Some(look) => Style::default()
            .fg(look.accent())
            .add_modifier(Modifier::BOLD),
        None if stale => Style::default().fg(palette.overlay0),
        None => Style::default()
            .fg(palette.text)
            .add_modifier(Modifier::BOLD),
    };
    let indent = MACHINE_NAME_INDENT;
    let name_x = rect.x.saturating_add(indent);
    let name_width = rect.width.saturating_sub(indent);
    let shown_width = name_width.saturating_sub(signal_width);
    put_text(
        buffer,
        name_x,
        rect.y,
        shown_width,
        &truncate_end(inputs.endpoint_label(id), usize::from(shown_width)),
        name_style,
    );
    if let Some((text, color, actionable)) = signal {
        let style = Style::default().fg(color).add_modifier(if actionable {
            Modifier::BOLD
        } else {
            Modifier::empty()
        });
        put_right_text(buffer, rect, rect.y, &text, style);
    }
    if rect.height > 1
        && let Some(hint) = endpoint.machine_entry().and_then(|entry| entry.hint)
    {
        put_text(
            buffer,
            name_x,
            rect.y.saturating_add(1),
            name_width,
            &hint,
            Style::default().fg(palette.overlay0),
        );
    }
}
