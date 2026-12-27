//! Only the issuing window knows merged identities and sidebar names.
//! Never query a provider, launch a tool or derive identity from a label.
use serde_json::{Value, json};
use shepr_api::schema::drive::DriveAgent;
use shepr_api::schema::master::{Account, Action};
use shepr_protocol::usage::{Health, Provider};

#[derive(Default, Clone)]
pub(super) struct Readings {
    pub current: Vec<Account>,
    pub delivered: Option<Vec<Account>>,
}

impl Readings {
    pub(super) fn attach(&self, input: &mut Value, machines: &Value, force: bool) {
        if !force
            && let Some(previous) = &self.delivered
            && let Some(minutes) = elapsed(previous, &self.current)
        {
            input["limits_unchanged_minutes"] = json!(minutes);
            return;
        }
        let unknown = machines
            .as_array()
            .into_iter()
            .flatten()
            .filter(|name| {
                !self
                    .current
                    .iter()
                    .any(|a| a.hosts.iter().any(|(host, _)| *name == host))
            })
            .collect::<Vec<_>>();
        input["limits"] = json!({"accounts":self.current,"unknown_machines":unknown});
    }

    pub(super) fn warning(&self, action: &Action) -> Option<String> {
        let Action::Start { machine, agent, .. } = action else {
            return None;
        };
        let provider = match agent {
            DriveAgent::Claude => Provider::Claude,
            DriveAgent::Codex => Provider::Codex,
        };
        let mut low = Vec::new();
        for account in &self.current {
            if account.provider != provider
                || !account
                    .hosts
                    .iter()
                    .any(|(host, h)| host == machine && *h == Health::Current)
            {
                continue;
            }
            for w in &account.windows {
                if let Some(left) = w.left.filter(|left| *left <= 10) {
                    let age = w
                        .age_minutes
                        .map_or_else(|| "age unknown".into(), |n| format!("seen {n} min ago"));
                    low.push(format!(
                        "{} {} has {left}% left ({age})",
                        account.name, w.name
                    ));
                }
            }
        }
        (!low.is_empty()).then(|| {
            format!(
                "Low limits on {machine}. {}. Keeping your requested agent and machine.",
                low.join(". ")
            )
        })
    }
}

// Reuse the last full snapshot only if the current one can be reconstructed
// exactly by advancing its clock. New samples, resets and membership changes
// invalidate this shortcut.
fn elapsed(old: &[Account], new: &[Account]) -> Option<u64> {
    let mut minutes = None;
    if old.len() != new.len() {
        return None;
    }
    for (a, b) in old.iter().zip(new) {
        if a.name != b.name
            || a.hosts != b.hosts
            || a.provider != b.provider
            || a.windows.len() != b.windows.len()
        {
            return None;
        }
        for (x, y) in a.windows.iter().zip(&b.windows) {
            if x.name != y.name || x.left != y.left {
                return None;
            }
            for pair in [
                (x.age_minutes, y.age_minutes),
                (y.reset_minutes, x.reset_minutes),
            ] {
                match pair {
                    (Some(start), Some(end)) => {
                        let diff = end.checked_sub(start)?;
                        if *minutes.get_or_insert(diff) != diff {
                            return None;
                        }
                    }
                    (None, None) => {}
                    _ => return None,
                }
            }
        }
    }
    Some(minutes.unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_api::schema::master::Limit;

    #[test]
    fn sidebar_snapshots_cover_unknown_hosts_and_only_repeat_changes() {
        let account = Account {
            name: "Claude desk".into(),
            provider: Provider::Claude,
            hosts: vec![
                ("desk".into(), Health::Current),
                ("away".into(), Health::Expired),
            ],
            windows: vec![Limit {
                name: "5h".into(),
                left: Some(7),
                reset_minutes: Some(60),
                age_minutes: Some(3),
            }],
        };
        let mut r = Readings {
            current: vec![account],
            delivered: None,
        };
        let view = |r: &Readings| {
            let mut row = json!({});
            r.attach(&mut row, &json!(["desk", "away", "offline"]), false);
            row
        };
        assert_eq!(view(&r)["limits"]["unknown_machines"], json!(["offline"]));
        assert_eq!(view(&r)["limits"]["accounts"][0]["hosts"][1][1], "Expired");
        let mut action = super::super::tests::start();
        assert!(
            r.warning(&action)
                .is_some_and(|s| s.contains("Claude desk 5h has 7%"))
        );
        if let Action::Start { agent, .. } = &mut action {
            *agent = DriveAgent::Codex;
        }
        assert!(r.warning(&action).is_none());
        r.delivered = Some(r.current.clone());
        r.current[0].windows[0].age_minutes = Some(5);
        r.current[0].windows[0].reset_minutes = Some(58);
        assert_eq!(view(&r), json!({"limits_unchanged_minutes":2}));
        r.current[0].windows[0].left = None;
        assert!(view(&r).get("limits").is_some());
    }
}
