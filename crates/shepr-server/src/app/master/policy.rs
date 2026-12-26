//! Even a perfectly formed action is only a proposal. No owner text,
//! including a spoken "yes", can stand in for a decision.
use shepr_api::schema::master::{Action, Event};

pub(super) fn check(event: Event, context: &[Event]) -> Event {
    if matches!(event, Event::Answer { .. }) {
        return event;
    }
    // A failed login is not retried by this turn. Even on a partial list
    // let the owner see all rows before allowing another call.
    if let Some(Event::Report { output, .. }) = context.last()
        && (output.get("error").is_some()
            || output["outcome"] == "failed"
            || output["machines"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|row| row["outcome"] == "failed")))
    {
        return Event::Fault {
            message: "Drive reported a failure. Review the report before continuing.".into(),
        };
    }
    let current = context
        .iter()
        .rev()
        .take_while(|e| !matches!(e, Event::Owner { .. }));
    if let Event::Running { action } = &event {
        if matches!(action, Action::Project { .. })
            && current.clone().any(
                |prior| matches!(prior, Event::Running { action: earlier } if earlier == action),
            )
        {
            return Event::Fault {
                message: "Project already checked for this order.".into(),
            };
        }
        return event;
    }
    let Event::Approval { ref action } = event else {
        return event;
    };
    if current
        .clone()
        .any(|prior| matches!(prior, Event::Running { action: earlier } if earlier == action))
    {
        return Event::Fault {
            message: "Already sent or attempted. Check delivery before giving new orders.".into(),
        };
    }
    match action {
        Action::Start {
            machine, project, ..
        } => {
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
                if row["machine"] != *machine || row["workspaces"].as_array().is_none() {
                    continue;
                }
                if row["local"] == true || preview == Some("quiet") {
                    return event;
                }
                if preview.is_some() {
                    return Event::Fault { message: "Remote project check was not quiet. Review the report before giving new orders.".into() };
                }
                return Event::Running {
                    action: Action::Project {
                        machine: machine.clone(),
                        project: project.clone(),
                    },
                };
            }
            Event::Running {
                action: Action::List {
                    machine: Some(machine.clone()),
                },
            }
        }
        Action::Prompt {
            machine,
            pane_id,
            offer,
            ..
        } => {
            for e in current {
                if let Event::Report { output, .. } = e
                    && output["machine"] == *machine
                    && output["pane_id"] == pane_id.to_string()
                {
                    if output["offer"] == *offer {
                        return event;
                    }
                    return Event::Fault {
                        message: "No matching live offer. Check the pane.".into(),
                    };
                }
            }
            Event::Running {
                action: Action::Read {
                    machine: machine.clone(),
                    pane_id: *pane_id,
                },
            }
        }
        _ => Event::Fault {
            message: "Invalid proposal".into(),
        },
    }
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
