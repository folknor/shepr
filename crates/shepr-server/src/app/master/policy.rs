//! Freeze a direct order before inspecting any tool data. Only the server
//! supplies the offer and directory. A later model call cannot opt back in.
use shepr_api::schema::master::{Action, Event, LayoutTool};

fn fault(message: &str) -> Event {
    Event::Fault {
        message: message.into(),
    }
}

pub(super) fn accepted(action: &Action, event: &Event) -> bool {
    let (
        Action::Wait {
            machine,
            pane_id,
            submission,
        },
        Event::Report { output, .. },
    ) = (action, event)
    else {
        return false;
    };
    output["machine"] == *machine
        && output["pane_id"] == pane_id.to_string()
        && output["submission"] == *submission
        && output["outcome"] == "accepted"
        && output.get("error").is_none()
}

// Recognize a complete command independently of the model. One line is
// one order, or an explicit count with a shared task. Never search a
// discussion, quotation or project report for a command substring.
fn explicit(line: &str) -> Option<(usize, Action)> {
    let (head, text) = [", tell it ", ": ", " to "]
        .into_iter()
        .filter_map(|delimiter| line.split_once(delimiter))
        .min_by_key(|(head, _)| head.len())?;
    if text.trim().is_empty() {
        return None;
    }
    let mut parts: Vec<_> = head.split_whitespace().collect();
    let mut agent = shepr_api::schema::DriveAgent::Claude;
    if let ["start", choice, ..] = parts.as_slice() {
        if choice.eq_ignore_ascii_case("codex") {
            agent = shepr_api::schema::DriveAgent::Codex;
            parts.remove(1);
        } else if choice.eq_ignore_ascii_case("claude") {
            parts.remove(1);
        }
    }
    let (count, project, machine) = match parts.as_slice() {
        ["tell", machine, pane] => {
            return Some((
                1,
                Action::Prompt {
                    machine: (*machine).into(),
                    pane_id: pane.parse().ok()?,
                    text: text.into(),
                    directory: String::new(),
                    offer: String::new(),
                },
            ));
        }
        ["start", project, "on", machine]
        | ["start", "an", "agent", "in", project, "on", machine]
        | ["fire", "up", "an", "agent", "in", project, "on", machine] => (1, project, machine),
        ["start", n, "agents", "on", machine, "in", project]
        | ["start", n, "agents", "in", project, "on", machine] => (
            match *n {
                "two" => 2,
                "three" => 3,
                "four" => 4,
                "five" => 5,
                "six" => 6,
                n => n.parse().ok()?,
            },
            project,
            machine,
        ),
        _ => return None,
    };
    Some((
        count,
        Action::Start {
            agent,
            machine: (*machine).into(),
            project: (*project).into(),
            text: text.into(),
        },
    ))
}

fn command_at(order: &str, index: usize) -> Option<Action> {
    let mut total = 0;
    let mut selected = None;
    for line in order.trim().lines() {
        let (count, expected) = explicit(line.trim())?;
        if count == 0 || count > crate::limits::MASTER_STEPS - total {
            return None;
        }
        if (total..total + count).contains(&index) {
            selected = Some(expected);
        }
        total += count;
    }
    selected
}

fn routine(order: &str, index: usize, action: &Action) -> bool {
    let matched = match (command_at(order, index), action) {
        (
            Some(Action::Prompt {
                machine: m,
                pane_id: p,
                text: t,
                ..
            }),
            Action::Prompt {
                machine,
                pane_id,
                text,
                ..
            },
        ) => &m == machine && p == *pane_id && &t == text,
        (Some(expected), _) => &expected == action,
        _ => false,
    };
    let lower = order.to_lowercase();
    let risks = "delete deleting remove wipe erase drop destroy rm reset discard overwrite clean purge
        push pushing forcepush publish publishing release deploy deploying upload post email transfer
        pay buy sudo uninstall truncate revoke migrate merge mail tweet broadcast share production
        slett slette fjern publiser rull ikke not never dont send";
    matched
        && !lower.contains("don't")
        && !lower
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| risks.split_whitespace().any(|risk| risk == w))
}

fn invoke(action: Action, ask: bool) -> Event {
    if ask {
        Event::Approval { action }
    } else {
        Event::Running { action }
    }
}

pub(super) fn check(
    event: Event,
    context: &[Event],
    strict: bool,
    pending: &mut Option<Event>,
    batch: bool,
) -> Event {
    let (mut action, mut ask) = match event {
        Event::Approval { action } => (action, true),
        Event::Running { action } => (action, strict),
        _ => return event,
    };
    // Layout has its own admission. Neither drive approval nor a drive
    // result can grant an edit. Only one change may spend the undo slot.
    if let Action::Layout { tool } = &action {
        return match layout_order(tool, context) {
            Ok(()) => Event::Running { action },
            Err(reason) => fault(reason),
        };
    }
    if context
        .iter()
        .rev()
        .take_while(|e| !matches!(e, Event::Owner { .. }))
        .any(|e| {
            matches!(
                e,
                Event::Running {
                    action: Action::Layout { .. }
                }
            )
        })
    {
        return fault("Give a separate drive order after layout work.");
    }
    if let Some(Event::Report { output, .. }) = context.last()
        && (output.get("error").is_some()
            || output["outcome"] == "failed"
            || output["machines"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|row| row["outcome"] == "failed")))
    {
        return fault("Drive reported a failure. Review the report before continuing.");
    }
    let current = context
        .iter()
        .rev()
        .take_while(|e| !matches!(e, Event::Owner { .. }));
    if !(batch && matches!(action, Action::Start { .. }))
        && matches!(
            action,
            Action::Start { .. } | Action::Prompt { .. } | Action::Project { .. }
        )
        && current
            .clone()
            .any(|prior| matches!(prior, Event::Running { action: earlier } if earlier == &action))
    {
        return fault("Already attempted. Review the result before giving new orders.");
    }
    let Some(Event::Owner { text: order }) = context
        .iter()
        .rev()
        .find(|e| matches!(e, Event::Owner { .. }))
    else {
        return fault("Order outside recent history. Give a new order.");
    };
    let index = current
        .clone()
        .filter(|e| {
            matches!(
                e,
                Event::Running {
                    action: Action::Start { .. } | Action::Prompt { .. }
                }
            )
        })
        .count();
    if let Action::Start { agent, .. } = &action {
        // A named agent is part of the target. Do not offer a different
        // agent for approval when the owner supplied a precise command.
        let expected = command_at(order, index);
        if matches!(expected, Some(Action::Start {agent: choice,..}) if choice!=*agent)
            || (*agent == shepr_api::schema::DriveAgent::Codex
                && !order
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|w| w.eq_ignore_ascii_case("codex")))
        {
            return fault("Agent choice does not match the order. Specify Claude or Codex.");
        }
    }
    let preflight = match &mut action {
        Action::Start {
            machine, project, ..
        } => {
            let mut local = None;
            let mut preview = None;
            for e in current {
                let Event::Report { output, .. } = e else {
                    continue;
                };
                if output["machine"] == *machine && output["project"] == *project {
                    preview = preview.or_else(|| output["outcome"].as_str());
                }
                let row = output["machines"]
                    .as_array()
                    .and_then(|rows| rows.iter().find(|row| row["machine"] == *machine))
                    .unwrap_or(output);
                if row["machine"] == *machine && row["workspaces"].is_array() {
                    local = local.or_else(|| row["local"].as_bool());
                }
            }
            match (local, preview) {
                (None, _) => Some(Action::List {
                    machine: Some(machine.clone()),
                }),
                (Some(false), None) => Some(Action::Project {
                    machine: machine.clone(),
                    project: project.clone(),
                }),
                (Some(true), _) | (_, Some("quiet")) => None,
                _ => return fault("Remote project check was not quiet. Review the report."),
            }
        }
        Action::Prompt {
            machine,
            pane_id,
            offer,
            directory,
            ..
        } => {
            let read = current.clone().find_map(|e| match e {
                Event::Report { output, .. }
                    if output["machine"] == *machine
                        && output["pane_id"] == pane_id.to_string() =>
                {
                    Some(output)
                }
                _ => None,
            });
            if let Some(row) = read {
                let (Some(token), Some(path)) = (row["offer"].as_str(), row["directory"].as_str())
                else {
                    return fault("No live follow-up offer. Check the pane.");
                };
                *offer = token.into();
                *directory = path.into();
                ask |= !context.iter().any(|e| matches!(e, Event::Report { started: Some(link), .. }
                    if link.machine == *machine && link.pane_id == *pane_id && row["origin"] == link.submission));
                None
            } else {
                Some(Action::Read {
                    machine: machine.clone(),
                    pane_id: *pane_id,
                })
            }
        }
        _ => return invoke(action, ask),
    };
    ask |= !routine(order, index, &action);
    if let Some(check) = preflight {
        *pending = Some(invoke(action, ask));
        return invoke(check, strict);
    }
    invoke(action, ask)
}

pub(super) fn wait(action: &Action, event: &Event) -> Option<Action> {
    let machine = match action {
        Action::Start { machine, .. } | Action::Prompt { machine, .. } => machine,
        _ => return None,
    };
    let Event::Report { output, .. } = event else {
        return None;
    };
    if output["machine"] != *machine || output["outcome"] != "unknown" {
        return None;
    }
    Some(Action::Wait {
        machine: machine.clone(),
        pane_id: output["pane_id"].as_str()?.parse().ok()?,
        submission: output["submission"].as_str()?.into(),
    })
}

// The model returns actions in reverse order for popping after each receipt.
pub(super) fn freeze(order: &str, first: &Event, orders: &[Action]) -> Vec<Event> {
    if !matches!(first, Event::Running { .. }) {
        return vec![];
    }
    orders
        .iter()
        .enumerate()
        .map(|(i, a)| invoke(a.clone(), !routine(order, orders.len() - i, a)))
        .collect()
}

fn layout_order(tool: &LayoutTool, context: &[Event]) -> Result<(), &'static str> {
    let Some(owner) = context
        .iter()
        .rposition(|e| matches!(e, Event::Owner { .. }))
    else {
        return Err("Missing current layout order.");
    };
    let Event::Owner { text } = &context[owner] else {
        return Err("Missing layout order.");
    };
    let command = text.trim().trim_end_matches('.').to_lowercase();
    let command = command.strip_prefix("please ").unwrap_or(&command);
    let authorized = match tool {
        LayoutTool::Status | LayoutTool::Inspect | LayoutTool::Check { .. } => true,
        LayoutTool::Undo { .. } => matches!(
            command,
            "undo"
                | "undo that"
                | "undo layout"
                | "undo that layout change"
                | "undo the layout change"
                | "undo layout change"
                | "angre"
                | "angre layout"
        ),
        LayoutTool::Reset { .. } => matches!(
            command,
            "reset layout"
                | "reset the layout"
                | "restore default layout"
                | "restore the default layout"
                | "tilbakestill layout"
        ),
        LayoutTool::Apply { .. } => {
            let (verb, object) = command.split_once(' ').unwrap_or_default();
            matches!(
                verb,
                "move"
                    | "hide"
                    | "show"
                    | "resize"
                    | "change"
                    | "make"
                    | "put"
                    | "set"
                    | "switch"
                    | "flytt"
                    | "skjul"
                    | "vis"
                    | "endre"
                    | "sett"
            ) && object
                .split_whitespace()
                .find(|w| {
                    !matches!(
                        *w,
                        "the"
                            | "my"
                            | "only"
                            | "a"
                            | "workspace"
                            | "agent"
                            | "machine"
                            | "tab"
                            | "left"
                            | "right"
                    )
                })
                .is_some_and(|w| {
                    matches!(
                        w,
                        "sidebar"
                            | "tabs"
                            | "list"
                            | "bar"
                            | "panes"
                            | "layout"
                            | "usage"
                            | "status"
                            | "master"
                            | "workspaces"
                            | "agents"
                            | "machines"
                            | "sidefeltet"
                            | "arbeidsområder"
                            | "fanene"
                            | "oppsettet"
                    )
                })
                && !command.contains(['?', '\n', '"', '\''])
        }
    };
    if !authorized {
        return Err("Give a direct layout order before making a change.");
    }
    let mut inspected = None;
    let mut attempted = false;
    for (index, event) in context.iter().enumerate().skip(owner + 1) {
        let Event::Running { action } = event else {
            continue;
        };
        let Action::Layout { tool: prior } = action else {
            return Err("Give a separate layout order after drive work.");
        };
        match prior {
            LayoutTool::Inspect => {
                inspected = match context.get(index + 1) {
                    Some(Event::Report { output, .. }) if output["source"].is_string() => {
                        Some(output)
                    }
                    _ => None,
                };
            }
            LayoutTool::Status | LayoutTool::Check { .. } => {}
            _ => attempted = true,
        }
    }
    let revision = match tool {
        LayoutTool::Inspect | LayoutTool::Status => return Ok(()),
        LayoutTool::Check { revision, .. } => revision,
        _ if attempted => {
            return Err("Layout change already attempted. Check status before another order.");
        }
        LayoutTool::Apply { revision, .. } | LayoutTool::Reset { revision } => revision,
        LayoutTool::Undo { revision, previous } => {
            if !inspected.is_some_and(|v| v["previous"] == *previous) {
                return Err("Inspect the undo target first.");
            }
            revision
        }
    };
    if !inspected.is_some_and(|v| v["revision"] == *revision) {
        return Err("Inspect the current layout before editing.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_inspected_change_even_with_drive_approvals() {
        let run = |tool| Event::Running {
            action: Action::Layout { tool },
        };
        let inspect = run(LayoutTool::Inspect);
        let reset = run(LayoutTool::Reset {
            revision: "original".into(),
        });
        let check = |event, context: &[Event]| check(event, context, true, &mut None, false);
        let mut context = vec![Event::Owner {
            text: "reset layout".into(),
        }];
        assert_eq!(check(inspect.clone(), &context), inspect);
        assert!(matches!(
            check(reset.clone(), &context),
            Event::Fault { .. }
        ));
        context.extend([
            inspect,
            Event::Report {
                output: serde_json::json!({"source":"custom","revision":"original"}),
                started: None,
            },
        ]);
        assert_eq!(check(reset.clone(), &context), reset);
        let apply = run(LayoutTool::Apply {
            revision: "original".into(),
            edits: vec![],
        });
        for order in [
            "show me how to move the sidebar",
            "what is the layout?",
            "hide the sidebar?",
            "review this layout",
            "start shepr on bygg: hide the sidebar",
        ] {
            context[0] = Event::Owner { text: order.into() };
            assert!(matches!(
                check(apply.clone(), &context),
                Event::Fault { .. }
            ));
        }
        for order in [
            "move the sidebar to the right",
            "hide the workspace list",
            "show only panes",
        ] {
            context[0] = Event::Owner { text: order.into() };
            assert_eq!(check(apply.clone(), &context), apply);
            assert!(matches!(
                check(reset.clone(), &context),
                Event::Fault { .. }
            ));
            assert!(matches!(
                check(
                    run(LayoutTool::Apply {
                        revision: "other".into(),
                        edits: vec![]
                    }),
                    &context
                ),
                Event::Fault { .. }
            ));
        }
        context[0] = Event::Owner {
            text: "reset layout".into(),
        };
        context.push(reset.clone());
        assert!(matches!(check(reset, &context), Event::Fault { .. }));
        let status = run(LayoutTool::Status);
        assert_eq!(check(status.clone(), &context), status);
    }
}
