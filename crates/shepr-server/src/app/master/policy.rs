//! Admit typed proposals against facts in the current turn.
use shepr_api::schema::master::{Action, Event, LayoutTool};
use shepr_config::projects::valid_project_name;

use crate::app::drive::valid_prompt;

pub(super) fn valid_send(action: &Action) -> bool {
    match action {
        Action::Start { project, text, .. } => valid_project_name(project) && valid_prompt(text),
        Action::Prompt { text, .. } => valid_prompt(text),
        _ => false,
    }
}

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

// Called only when handing control to the model. Automatic preflight and
// receipt reports cannot influence a plan already held by the server.
pub(super) fn needs_decision(context: &[Event]) -> bool {
    context
        .iter()
        .rev()
        .take_while(|e| !matches!(e, Event::Owner { .. }))
        .any(|e| match e {
            Event::Report { output, .. } => {
                output.get("bz").is_some()
                    || output["last_reply"].is_string()
                    || output.get("source").is_some()
                    || output.get("status").is_some()
            }
            Event::Running {
                action: Action::Start { .. } | Action::Prompt { .. } | Action::Project { .. },
            } => true,
            _ => false,
        })
}

pub(super) fn invoke(action: Action, ask: bool) -> Event {
    if ask {
        Event::Approval { action }
    } else {
        Event::Running { action }
    }
}

// Only after the last receipt, so a slow fleet never delays another
// launch in the batch. An explicit check earlier in the turn counts too.
pub(super) fn preview(context: &[Event]) -> Option<Action> {
    let owner = context
        .iter()
        .rposition(|e| matches!(e, Event::Owner { .. }))?;
    let turn = &context[owner + 1..];
    for pair in turn.windows(2) {
        let [
            Event::Running {
                action: Action::Start {
                    machine, project, ..
                },
            },
            Event::Report { output, .. },
        ] = pair
        else {
            continue;
        };
        if output["local"] != false
            || output["machine"] != *machine
            || !output["submission"].is_string()
        {
            continue;
        }
        let preview = Action::Project {
            machine: machine.clone(),
            project: project.clone(),
        };
        if !turn
            .iter()
            .any(|e| matches!(e, Event::Running { action } if *action == preview))
        {
            return Some(preview);
        }
    }
    None
}

fn answer(text: String) -> Event {
    Event::Answer { text }
}

pub(super) fn unavailable(
    event: &Event,
    context: &[Event],
    routes: &super::routes::Routes,
) -> Option<Event> {
    let (Event::Running { action } | Event::Approval { action }) = event else {
        return None;
    };
    let machine = match action {
        Action::List {
            machine: Some(m), ..
        }
        | Action::Show { machine: m, .. }
        | Action::Read { machine: m, .. }
        | Action::Prompt { machine: m, .. }
        | Action::Start { machine: m, .. }
        | Action::Project { machine: m, .. }
        | Action::Wait { machine: m, .. } => m,
        _ => return None,
    };
    if routes.refused(machine) {
        return Some(answer(format!(
            "SSH refused login on {machine}. I won't try it again in this turn."
        )));
    }
    if matches!(action, Action::Project { .. }) && !routes.can_preview() {
        return Some(answer(
            "I skipped the fleet sync check because SSH refused a login this turn.".into(),
        ));
    }
    for pair in context.windows(2).rev() {
        if matches!(pair[1], Event::Owner { .. }) {
            break;
        }
        if let [
            Event::Running {
                action: prior @ (Action::List { .. } | Action::Read { .. }),
            },
            Event::Report { output, .. },
        ] = pair
        {
            if let Action::Read { pane_id, .. } = prior
                && !matches!(action, Action::Read{pane_id:target,..}|Action::Prompt{pane_id:target,..} if target == pane_id)
            {
                continue;
            }
            let row = machine_row(output, machine);
            if row["machine"] == *machine && row["outcome"] == "failed" {
                let reason = row["error"].as_str().unwrap_or("no response");
                return Some(answer(format!(
                    "I couldn't complete that request on {machine} ({reason})."
                )));
            }
        }
    }
    None
}

fn machine_row<'a>(output: &'a serde_json::Value, machine: &str) -> &'a serde_json::Value {
    output["machines"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["machine"] == machine))
        .unwrap_or(output)
}

// Opening a pane does not make an otherwise identical send a new task.
// Changing launch options cannot establish that the earlier task was lost.
// Offers and observed pane metadata belong to preflight, not task identity.
fn same_attempt(a: &Action, b: &Action) -> bool {
    match (a, b) {
        (
            Action::Start {
                agent,
                machine,
                project,
                text,
                ..
            },
            Action::Start {
                agent: x,
                machine: y,
                project: z,
                text: t,
                ..
            },
        ) => (agent, machine, project, text) == (x, y, z, t),
        (
            Action::Prompt {
                machine,
                pane_id,
                text,
                ..
            },
            Action::Prompt {
                machine: other,
                pane_id: pane,
                text: task,
                ..
            },
        ) => (machine, pane_id, text) == (other, pane, task),
        _ => a == b,
    }
}

pub(super) fn repeated(action: &Action, context: &[Event]) -> bool {
    matches!(
        action,
        Action::Start { .. } | Action::Prompt { .. } | Action::Project { .. }
    ) && context
        .iter()
        .rev()
        .take_while(|event| !matches!(event, Event::Owner { .. }))
        .any(|event| matches!(event, Event::Running { action: prior } if same_attempt(prior, action)))
}

pub(super) fn duplicate() -> Event {
    answer("I already tried that in this turn. I won't repeat it.".into())
}

/// One repeated send refuses its whole batch. Accepted: the other sends wait
/// for a fresh order. Orders in a batch run in sequence and can build on each
/// other, and an unconfirmed send already stops the batch it was in.
pub(super) fn duplicate_batch() -> Event {
    answer(
        "I already tried part of that in this turn, so I sent none of it. Order the rest again."
            .into(),
    )
}

// The first model response must request navigation before any tools
// return data. A lookup can defer the choice of pane, once per order.
pub(super) fn allow_show(context: &[Event]) -> bool {
    let mut runs = context
        .iter()
        .rev()
        .take_while(|e| !matches!(e, Event::Owner { .. }))
        .filter_map(|e| match e {
            Event::Running { action } => Some(action),
            _ => None,
        });
    runs.all(|a| matches!(a, Action::List { show: true, .. }))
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
    if matches!(action, Action::Publish { .. }) {
        return fault("Only a reviewed server plan can deploy.");
    }
    if let Action::Deployment {
        project,
        target,
        operation,
    } = &action
    {
        let Some(index) = context
            .iter()
            .rposition(|event| matches!(event, Event::Owner { .. }))
        else {
            return fault("Missing deployment order.");
        };
        let Event::Owner { text } = &context[index] else {
            return fault("Missing order.");
        };
        let preview = *operation == shepr_api::schema::master::DeployOperation::Preview;
        if !super::deploy::line_id(project) {
            return answer("Master deploy needs an ASCII project name using letters, digits, underscores or hyphens, without a leading hyphen.".into());
        }
        let names = |name: &str| super::deploy::named(text, name);
        if preview && (!names(project) || !names(target)
            || context[index+1..].iter().any(|event|matches!(event,Event::Running{action} if !matches!(action,Action::List{..})))) {
            return answer("Please give a separate deploy order naming the exact project and target.".into());
        }
        if project.is_empty() || target.is_empty() {
            return answer("Which project and deploy target do you mean?".into());
        }
        return invoke(action, strict);
    }
    if let Action::Layout { tool } = &action {
        return match layout_order(tool, context) {
            Ok(()) => invoke(action, strict),
            Err(reason) => fault(reason),
        };
    }
    let current = context
        .iter()
        .rev()
        .take_while(|e| !matches!(e, Event::Owner { .. }));
    if !(batch && matches!(action, Action::Start { .. } | Action::Prompt { .. }))
        && repeated(&action, context)
    {
        return duplicate();
    }
    if !context.iter().any(|e| matches!(e, Event::Owner { .. })) {
        return fault("Order outside recent history. Give a new order.");
    }
    if let Action::Bz { tool } = &action {
        if let Err(error) = super::bz::args(tool) {
            return fault(&error.to_string());
        }
        if tool.writes() {
            if current.clone().any(|event| matches!(event, Event::Running { action: Action::Bz { tool } } if tool.writes())) {
                return answer("Please give a separate order for another bz change.".into());
            }
            ask = true;
        }
        return invoke(action, ask);
    }
    let preflight = match &mut action {
        Action::Start {
            machine,
            project,
            profile,
            resolved,
            agent,
            ..
        } => {
            *resolved = None;
            if !valid_project_name(project) {
                return fault("Expected a project name.");
            }
            let listing = current
                .filter_map(|e| match e {
                    Event::Report { output, .. } => Some(machine_row(output, machine)),
                    _ => None,
                })
                .find(|row| row["machine"] == *machine && row["workspaces"].is_array());
            match listing {
                None => Some(Action::List {
                    show: false,
                    machine: Some(machine.clone()),
                }),
                Some(row)
                    if row["projects"]
                        .as_array()
                        .is_some_and(|projects| projects.iter().any(|p| p == project.as_str())) =>
                {
                    if let Some(name) = profile.as_deref() {
                        let catalog = &row["catalog"];
                        let Some(local) =
                            catalog["entries"][project.as_str()]["profiles"].as_object()
                        else {
                            return answer(format!(
                                "Unknown or conflicting profiles for {project} on {machine}."
                            ));
                        };
                        let Some(global) = catalog["profiles"].as_object() else {
                            return answer("Unknown host profiles.".into());
                        };
                        let harness = if *agent == shepr_api::schema::DriveAgent::Codex {
                            "codex"
                        } else {
                            "claude"
                        };
                        let available = global
                            .iter()
                            .chain(local)
                            .filter(|(_, v)| v[harness].is_object())
                            .map(|(k, _)| k.clone())
                            .collect::<Vec<_>>()
                            .join(", ");
                        let p = local.get(name).or_else(|| global.get(name));
                        let Some(p) = p.filter(|p| p[harness].is_object()) else {
                            return answer(format!(
                                "No {harness} profile {name} on {machine}. Available: {available}. agy launches are unsupported."
                            ));
                        };
                        let owner = context.iter().rev().find_map(|e| match e {
                            Event::Owner { text } => Some(text),
                            _ => None,
                        });
                        if !owner.is_some_and(|order| {
                            crate::server::headless::named_profile(
                                order,
                                name,
                                global.keys().chain(local.keys()),
                            )
                        }) {
                            return answer(format!(
                                "Please name one unambiguous profile for {project} on {machine}."
                            ));
                        }
                        let get = |k: &str| p[harness][k].as_str().map(str::to_owned);
                        *resolved = Some(shepr_api::schema::drive::LaunchProfile {
                            name: name.into(),
                            model: get("model"),
                            effort: get("effort"),
                            sandbox: get("sandbox")
                                .or_else(|| (harness == "codex").then(|| "read-only".into())),
                            comment: p["comment"].as_str().map(str::to_owned),
                        });
                    }
                    None
                }
                Some(_) => {
                    return answer(format!(
                        "I couldn't find {project} on {machine}. Which project did you mean?"
                    ));
                }
            }
        }
        Action::Prompt {
            agent,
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
                    return answer(format!(
                        "The agent on {machine} can't take a follow-up yet. I haven't sent anything. Check the pane for a question or wait for the agent to finish."
                    ));
                };
                *agent = serde_json::from_value(row["agent"].clone()).ok();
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

fn layout_order(tool: &LayoutTool, context: &[Event]) -> Result<(), &'static str> {
    let Some(owner) = context
        .iter()
        .rposition(|e| matches!(e, Event::Owner { .. }))
    else {
        return Err("Missing current layout order.");
    };
    let mut inspected = None;
    let mut attempted = false;
    for (index, event) in context.iter().enumerate().skip(owner + 1) {
        let Event::Running { action } = event else {
            continue;
        };
        let Action::Layout { tool: prior } = action else {
            continue;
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
    fn one_inspected_change_in_any_language() {
        let run = |tool| Event::Running {
            action: Action::Layout { tool },
        };
        let inspect = run(LayoutTool::Inspect);
        let reset = run(LayoutTool::Reset {
            revision: "original".into(),
        });
        let check = |event, context: &[Event]| check(event, context, false, &mut None, false);
        let mut context = vec![Event::Owner {
            text: "reset layout".into(),
        }];
        assert!(matches!(
            super::check(inspect.clone(), &context, true, &mut None, false),
            Event::Approval { .. }
        ));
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
        for order in ["Kan du flytte den dit?", "I'd like the tabs down below"] {
            context[0] = Event::Owner { text: order.into() };
            assert_eq!(check(apply.clone(), &context), apply);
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
