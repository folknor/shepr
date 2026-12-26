//! Freeze a direct order before inspecting any tool data. Only the server
//! supplies the offer and directory. A later model call cannot opt back in.
use shepr_api::schema::master::{Action, Event};

fn fault(message: &str) -> Event {
    Event::Fault {
        message: message.into(),
    }
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.'))
        .map(|s| s.trim_matches('.'))
        .filter(|s| !s.is_empty())
}

fn routine(order: &str, action: &Action) -> bool {
    let text = match action {
        Action::Start {
            machine,
            project,
            text,
        } => {
            if !words(order).any(|w| w == machine) || !words(order).any(|w| w == project) {
                return false;
            }
            text
        }
        Action::Prompt { text, .. } => text,
        _ => return false,
    };
    // A backstop, not a language classifier. The model must also positively
    // identify a direct, low-risk imperative in the owner's language.
    if text.trim().is_empty() || !order.contains(text.as_str()) {
        return false;
    }
    let lower = order.to_lowercase();
    let tokens = lower.split(|c: char| !c.is_alphanumeric());
    let verbs = match action {
        Action::Start { .. } => "start fire launch spawn open run create spin lag åpne kjør fyr",
        Action::Prompt { .. } => "prompt tell ask send follow si be spør fortell gi",
        _ => return false,
    };
    let risks = "delete deleting remove wipe erase drop destroy rm reset discard overwrite clean purge
        push pushing forcepush publish publishing release deploy deploying upload post email transfer
        pay buy sudo uninstall truncate revoke migrate merge mail tweet broadcast share production
        slett slette fjern publiser rull ikke not never dont";
    !words(&text.to_lowercase()).any(|w| w == "send")
        && tokens
            .clone()
            .any(|w| verbs.split_whitespace().any(|v| v == w))
        && !lower.contains("don't")
        && !tokens
            .filter(|w| !w.is_empty())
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
) -> Event {
    let (mut action, mut ask) = match event {
        Event::Approval { action } => (action, true),
        Event::Running { action } => (action, strict),
        _ => return event,
    };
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
    if matches!(
        action,
        Action::Start { .. } | Action::Prompt { .. } | Action::Project { .. }
    ) && current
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
    ask |= !routine(order, &action);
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
