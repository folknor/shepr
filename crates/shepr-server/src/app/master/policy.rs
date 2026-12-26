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

const START: &str = "start fire launch spawn open run create spin lag åpne kjør fyr";
const PROMPT: &str = "prompt tell ask send follow si be spør fortell gi";

fn pane_references(text: &str) -> impl Iterator<Item = shepr_protocol::PublicPaneId> + '_ {
    text.split(|c: char| !c.is_alphanumeric() && !matches!(c, ':' | '_' | '-'))
        .filter_map(|w| w.trim_matches(':').parse().ok())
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
        Action::Prompt { text, pane_id, .. } => {
            if pane_references(order).next().is_some()
                && !pane_references(order).any(|p| p == *pane_id)
            {
                return false;
            }
            text
        }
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
        Action::Start { .. } => START,
        Action::Prompt { .. } => PROMPT,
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
    batch: bool,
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
                // Public pane numbers are local to a machine. Require a
                // unique label when another launch shares this number.
                let named = |label: &str| words(order).any(|w| w == label);
                ask |= context.iter().any(|e| matches!(e, Event::Report { started: Some(link), .. }
                    if link.pane_id == *pane_id && link.machine != *machine && (!named(machine) || named(&link.machine))));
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

// The provider identifies intent. Bound its initial list by independent
// evidence of multiplicity in the order. A second verb inside task text
// is not a second instruction.
pub(super) fn freeze(order: &str, first: &Event, orders: &[Action]) -> Vec<Event> {
    let Event::Running { action } = first else {
        return vec![];
    };
    let mut instruction = order.to_owned();
    for a in std::iter::once(action).chain(orders.iter()) {
        if let Action::Start { text, .. } | Action::Prompt { text, .. } = a
            && !text.is_empty()
        {
            instruction = instruction.replace(text, " ");
        }
    }
    let lower = instruction.to_lowercase();
    let tokens: Vec<_> = words(&lower).collect();
    let count = tokens
        .windows(2)
        .filter_map(|pair| {
            if !matches!(pair[1], "agents" | "agent" | "agenter" | "claudes") {
                return None;
            }
            match pair[0] {
                "one" | "en" | "ett" => Some(1),
                "two" | "to" => Some(2),
                "three" | "tre" => Some(3),
                "four" | "fire" => Some(4),
                "five" | "fem" => Some(5),
                "six" | "seks" => Some(6),
                "seven" | "sju" => Some(7),
                "eight" | "åtte" => Some(8),
                "nine" | "ni" => Some(9),
                "ten" | "ti" => Some(10),
                n => n.parse::<usize>().ok(),
            }
        })
        .max()
        .or_else(|| {
            tokens
                .iter()
                .any(|w| matches!(*w, "both" | "begge"))
                .then_some(2)
        });
    let verbs = |list: &str| {
        tokens
            .iter()
            .filter(|w| list.split_whitespace().any(|verb| verb == **w))
            .count()
    };
    let mut seen = vec![action];
    let mut plan = vec![];
    for a in orders.iter().rev() {
        let same = || {
            seen.iter()
                .copied()
                .filter(|prev| std::mem::discriminant(*prev) == std::mem::discriminant(a))
        };
        let n = same().count();
        let ask = match a {
            Action::Start {
                machine, project, ..
            } => {
                let named = words(&instruction).any(|w| w == machine)
                    && words(&instruction).any(|w| w == project)
                    && (same()
                        .all(|prev| !matches!(prev,Action::Start{machine:m,..} if m==machine))
                        || same()
                            .all(|prev| !matches!(prev,Action::Start{project:p,..} if p==project)));
                count.map_or(n >= verbs(START) && !named, |c| n >= c)
            }
            Action::Prompt {
                machine, pane_id, ..
            } => {
                let named = pane_references(&instruction).any(|p| p == *pane_id);
                let mixed = seen.iter().any(|prev| matches!(prev, Action::Start { .. }));
                let duplicate=same().any(|prev|matches!(prev,Action::Prompt{machine:m,pane_id:p,..} if m==machine && p==pane_id));
                duplicate
                    || if mixed {
                        !named || n >= verbs(PROMPT)
                    } else {
                        count.map_or(!named && n >= verbs(PROMPT), |c| n >= c)
                    }
            }
            _ => true,
        };
        plan.push(invoke(a.clone(), ask));
        seen.push(a);
    }
    plan.reverse();
    plan
}
