//! Admit typed proposals against facts in the current turn.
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

// Called only when handing control to the model. Automatic preflight and
// receipt reports cannot influence a plan already held by the server.
pub(super) fn needs_decision(context: &[Event]) -> bool {
    context
        .iter()
        .rev()
        .take_while(|e| !matches!(e, Event::Owner { .. }))
        .any(|e| match e {
            Event::Report { output, .. } => {
                output["last_reply"].is_string()
                    || output.get("cowbell").is_some()
                    || output.get("source").is_some()
                    || output.get("status").is_some()
            }
            Event::Running {
                action: Action::Start { .. } | Action::Prompt { .. },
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
    if let Action::Layout { tool } = &action {
        return match layout_order(tool, context) {
            Ok(()) => invoke(action, strict),
            Err(reason) => fault(reason),
        };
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
    if !context.iter().any(|e| matches!(e, Event::Owner { .. })) {
        return fault("Order outside recent history. Give a new order.");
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
                if local.is_none() && row["machine"] == *machine && row["workspaces"].is_array() {
                    if !row["projects"]
                        .as_array()
                        .is_some_and(|projects| projects.iter().any(|p| p == project.as_str()))
                    {
                        return Event::Answer {
                            text: format!(
                                "I couldn't find {project} on {machine}. Which project did you mean?"
                            ),
                        };
                    }
                    local = row["local"].as_bool();
                    if local == Some(true) {
                        break;
                    }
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
