//! Only the issuing window knows merged identities and sidebar names.
//! Never query a provider, launch a tool or derive identity from a label.
use serde_json::{Value, json};
use shepr_api::schema::drive::DriveAgent;
use shepr_api::schema::master::{Account, Action};
use shepr_protocol::usage::{Health, Provider};

pub(super) type Snapshot = (Vec<Account>, Value);

#[derive(Default, Clone)]
pub(super) struct Readings {
    pub current: Vec<Account>,
    pub delivered: Option<Snapshot>,
    pub received: Option<u64>,
}

/// What the server repeats to the model and in warnings. An order matters
/// more than the gauges that came with it, so a bad reading never refuses or
/// delays one: a row or period with an unusable label goes, and a figure that
/// cannot be right reads as unknown. A machine left without a row is reported
/// as unknown too.
pub(super) fn usable(mut accounts: Vec<Account>) -> Vec<Account> {
    let label =
        |s: &str| !s.trim().is_empty() && s.len() <= 256 && !s.chars().any(char::is_control);
    accounts.retain_mut(|account| {
        let [(host, health)] = account.hosts.as_slice() else {
            return false;
        };
        let current = *health == Health::Current;
        account.windows.retain_mut(|w| {
            if !current || w.reset_minutes == Some(0) {
                w.left = None;
            }
            w.left = w.left.filter(|left| *left <= 100);
            label(&w.name)
        });
        label(host) && label(&account.name)
    });
    accounts
}

impl Readings {
    pub(super) fn receive(&mut self, accounts: Vec<Account>) {
        self.current = usable(accounts);
        self.received = super::history::now();
    }

    pub(super) fn attach(&self, input: &mut Value, machines: &Value, force: bool) {
        if !force
            && let Some((previous, labels)) = &self.delivered
            && labels == machines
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
        self.warning_at(action, super::history::now())
    }

    fn warning_at(&self, action: &Action, now: Option<u64>) -> Option<String> {
        let minutes = now
            .zip(self.received)
            .and_then(|(end, start)| end.checked_sub(start))
            .map(|seconds| seconds / 60);
        let Action::Start { machine, agent, .. } = action else {
            return None;
        };
        let provider = match agent {
            DriveAgent::Claude => Provider::Claude,
            DriveAgent::Codex => Provider::Codex,
        };
        let mut low = Vec::new();
        'accounts: for account in &self.current {
            if account.provider != provider
                || !account
                    .hosts
                    .iter()
                    .any(|(host, h)| host == machine && *h == Health::Current)
            {
                continue;
            }
            for w in &account.windows {
                if let Some(left) = w
                    .left
                    .filter(|left| shepr_protocol::usage::low(Some(*left)))
                    && w.reset_minutes
                        .zip(minutes)
                        .is_none_or(|(reset, n)| reset > n)
                {
                    if low.len() == 8 {
                        low.push("Further low readings omitted".into());
                        break 'accounts;
                    }
                    let age = w
                        .age_minutes
                        .zip(minutes)
                        .map(|(age, n)| age.saturating_add(n))
                        .map_or_else(|| "age unknown".into(), |n| format!("seen {n} min ago"));
                    low.push(format!(
                        "{} {} reported {left}% left ({age})",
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
// by advancing its clock. Equal redacted rows cannot identify a login change.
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
    fn changed_labels_refresh_even_an_empty_snapshot() {
        let r = Readings {
            delivered: Some((vec![], json!(["old"]))),
            ..Default::default()
        };
        let mut input = json!({});
        r.attach(&mut input, &json!(["new"]), false);
        assert_eq!(input["limits"]["unknown_machines"], json!(["new"]));
    }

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
            received: Some(100),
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
            r.warning_at(&action, Some(220))
                .is_some_and(|s| s.contains("reported 7% left (seen 5 min ago)"))
        );
        for (left, expected) in [
            (Some(9), true),
            (Some(10), true),
            (Some(11), false),
            (None, false),
        ] {
            r.current[0].windows[0].left = left;
            assert_eq!(r.warning_at(&action, Some(220)).is_some(), expected);
        }
        r.current[0].windows[0].left = Some(7);
        assert!(r.warning_at(&action, Some(3700)).is_none());
        if let Action::Start { agent, .. } = &mut action {
            *agent = DriveAgent::Codex;
        }
        assert!(r.warning(&action).is_none());
        r.delivered = Some((r.current.clone(), json!(["desk", "away", "offline"])));
        r.current[0].windows[0].age_minutes = Some(5);
        r.current[0].windows[0].reset_minutes = Some(58);
        assert_eq!(view(&r), json!({"limits_unchanged_minutes":2}));
        r.current[0].windows[0].left = None;
        assert!(view(&r).get("limits").is_some());
    }

    #[test]
    fn repeated_account_names_stop_after_eight_low_windows() {
        let mut readings = Readings::default();
        readings.receive(vec![Account {
            name: "é".repeat(128),
            provider: Provider::Claude,
            hosts: vec![("desk".into(), Health::Current)],
            windows: vec![
                Limit {
                    name: "5h".into(),
                    left: Some(10),
                    reset_minutes: None,
                    age_minutes: None,
                };
                1000
            ],
        }]);
        let warning = readings
            .warning(&super::super::tests::start())
            .expect("low readings");
        assert_eq!(warning.matches("reported").count(), 8);
        assert!(warning.contains("Further low readings omitted"));
    }

    #[test]
    fn a_bad_reading_costs_only_itself() {
        let limit = |name: &str, left| Limit {
            name: name.into(),
            left: Some(left),
            reset_minutes: Some(60),
            age_minutes: Some(3),
        };
        let row = |host: &str, health, windows| Account {
            name: "Claude".into(),
            provider: Provider::Claude,
            hosts: vec![(host.into(), health)],
            windows,
        };
        let mut reset = limit("weekly", 40);
        reset.reset_minutes = Some(0);
        let mut r = Readings::default();
        r.receive(vec![
            row(
                "desk",
                Health::Current,
                vec![
                    limit("5h", 101),
                    limit("bad\nname", 5),
                    limit("7d", 8),
                    reset,
                ],
            ),
            row("a\nb", Health::Current, vec![limit("5h", 5)]),
            row("away", Health::Expired, vec![limit("5h", 5)]),
        ]);
        let left = |account: &Account| {
            account
                .windows
                .iter()
                .map(|w| (w.name.clone(), w.left))
                .collect::<Vec<_>>()
        };
        assert_eq!(r.current.len(), 2);
        assert_eq!(
            left(&r.current[0]),
            vec![
                ("5h".to_owned(), None),
                ("7d".to_owned(), Some(8)),
                ("weekly".to_owned(), None)
            ]
        );
        assert_eq!(left(&r.current[1]), vec![("5h".to_owned(), None)]);
    }
}
