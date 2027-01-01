//! All clients consume the same online account set. Rebuild from the
//! current snapshots so a disconnect or login change removes membership.
mod master;
mod summary;
pub use master::{Limit, limit, master_accounts};
use shepr_protocol::usage::{
    Announcement, CodexReset, Health, Provider, Reading, ResetCheck, ResetTime, Scope, Window,
};
pub use summary::{Figure, Report, Standing, explanation, login_problem, report};

pub const CODEX_RESETS_URL: &str = "https://codex-resets.com";
pub const RESET_SOURCE: &str = CODEX_RESETS_URL.split_at("https://".len()).1;

pub(crate) fn countdown(minutes: u64) -> String {
    match minutes {
        m if m >= 1440 => format!("{}d {}h", m / 1440, m / 60 % 24),
        m if m >= 60 => format!("{}h {}m", m / 60, m % 60),
        m => format!("{m}m"),
    }
}

/// Prefer the first announcement across connected hosts. Otherwise a
/// successful empty check settles the question, then a failure takes
/// precedence over a host still waiting for its first result.
pub(crate) fn fleet_reset(reports: impl Iterator<Item = CodexReset>) -> Option<CodexReset> {
    reports.min_by_key(|report| match (report.announcement, report.check) {
        (Some(_), _) => 0,
        (None, ResetCheck::Checked) => 1,
        (None, ResetCheck::Failed) => 2,
        (None, ResetCheck::Pending) => 3,
    })
}

pub fn reset_visible(report: CodexReset) -> bool {
    report.announcement.is_some() || report.check != ResetCheck::Checked
}

/// The provider's rolling limits and this public announcement have
/// independent clocks. A banked reset grants a credit.
pub fn reset_notice(reset: CodexReset) -> (&'static str, String) {
    reset_text(reset, None)
}

/// A terminal has one row for both parts and already identifies Codex by the link.
pub(crate) fn reset_text(reset: CodexReset, width: Option<u16>) -> (&'static str, String) {
    let (banked, time) = match reset.announcement {
        Some(Announcement::Banked(time)) => (true, time),
        Some(Announcement::Regular(time)) => (false, time),
        None => {
            let (status, terminal) = match reset.check {
                ResetCheck::Failed => ("Check failed", "Reset check failed"),
                ResetCheck::Pending => ("Checking", "Checking resets"),
                ResetCheck::Checked => ("None announced", "No reset announced"),
            };
            return if width.is_some() {
                ("", terminal.into())
            } else {
                ("Codex reset", status.into())
            };
        }
    };
    let title = if banked {
        "Codex banked reset"
    } else {
        "Codex reset"
    };
    let when: String = match time {
        ResetTime::Unspecified => "Time pending".into(),
        ResetTime::Elapsed => "Still pending".into(),
        ResetTime::In(m) => format!("in {}", countdown(m.get())),
    };
    let Some(width) = width else {
        return (title, when);
    };
    let kind = if banked { "Banked reset" } else { "Reset" };
    let full = format!("{kind} {}", when.to_ascii_lowercase());
    if full.len() <= usize::from(width) {
        return ("", full);
    }
    let short = if banked { "Banked" } else { "Reset" };
    let compact = when.trim_start_matches("Still ").to_ascii_lowercase();
    ("", format!("{short} {compact}"))
}

/// One client's merged view. The entire newest sample wins, including
/// withdrawals. Keep failures on individual machines visible.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    /// Complete display name, never an identity key.
    pub label: String,
    pub reading: Reading,
    pub hosts: Vec<(String, Health)>,
    /// The first host supplied reading. Master also needs each other
    /// machine's own clock and windows for starts there.
    pub other_samples: Vec<(String, Reading)>,
}

pub(crate) fn fleet_usage<'a>(
    hosts: impl Iterator<
        Item = (
            &'a str,
            &'a shepr_protocol::ClientShellSnapshot,
            crate::WindowTarget,
        ),
    >,
) -> (Vec<Account>, Option<CodexReset>) {
    let mut reset = None;
    let accounts = merge(hosts.map(|(label, snapshot, _)| {
        // Keep the earlier host on ties, including hosts with no account readings.
        if let Some(report) = snapshot.codex_reset {
            reset = fleet_reset(reset.into_iter().chain([report]));
        }
        (label, snapshot.usage.as_slice())
    }));
    (accounts, reset)
}

pub(crate) fn merge<'a>(hosts: impl Iterator<Item = (&'a str, &'a [Reading])>) -> Vec<Account> {
    let mut accounts: Vec<Account> = vec![];
    for (host, readings) in hosts {
        // Default and override directories can both be awaiting discovery.
        // Show one check per host and provider until identities resolve.
        let mut checking = Vec::new();
        for reading in readings {
            if reading.identity.is_none() && reading.health == Health::Pending {
                if checking.contains(&reading.provider) {
                    continue;
                }
                checking.push(reading.provider);
            }
            let found = reading.identity.and_then(|id| {
                accounts.iter_mut().find(|a| {
                    a.reading.provider == reading.provider && a.reading.identity == Some(id)
                })
            });
            let source = (host.to_owned(), reading.health);
            if let Some(account) = found {
                // The server sends the sample first, then any additional
                // login problems for the same host and verified account.
                if account.hosts.iter().any(|(name, _)| name == host) {
                    if !account.hosts.contains(&source) {
                        account.hosts.push(source);
                    }
                    continue;
                }
                // Origin clocks may disagree. Only use them to select a
                // whole display sample, never to judge another host's limits.
                let rank = |r: &Reading| (r.observed_at, r.health == Health::Current, r.minute);
                if (rank(reading), host) > (rank(&account.reading), account.hosts[0].0.as_str()) {
                    let previous = std::mem::replace(&mut account.reading, reading.clone());
                    account
                        .other_samples
                        .push((account.hosts[0].0.clone(), previous));
                    account.hosts.insert(0, source);
                } else {
                    account.hosts.push(source);
                    account
                        .other_samples
                        .push((host.to_owned(), reading.clone()));
                }
            } else {
                accounts.push(Account {
                    label: String::new(),
                    reading: reading.clone(),
                    hosts: vec![source],
                    other_samples: vec![],
                });
            }
        }
    }
    accounts.sort_by_key(|a| (a.reading.provider, a.reading.identity));
    for group in accounts.chunk_by_mut(|a, b| a.reading.provider == b.reading.provider) {
        name_accounts(group);
    }
    accounts
}

fn name_accounts(group: &mut [Account]) {
    if let [only] = group {
        only.label = only.provider().into();
        return;
    }

    // Prefer a machine exclusive to this account. Break ties by name so
    // neither connection order nor which host supplied the sample matters.
    let mut counts = std::collections::BTreeMap::new();
    for account in group.iter() {
        let mut seen = std::collections::BTreeSet::new();
        for (host, _) in &account.hosts {
            if seen.insert(host) {
                *counts.entry(host.as_str()).or_insert(0) += 1;
            }
        }
    }
    let names: Vec<_> = group
        .iter()
        .map(|a| {
            let (host, _) = a
                .hosts
                .iter()
                .min_by_key(|(host, _)| (counts[host.as_str()], host))
                .expect("every account has a reporting host");
            format!("{} {host}", a.provider())
        })
        .collect();

    // Reserve literal machine names too: a machine can be called "bygg oak".
    let mut used: std::collections::BTreeSet<_> = names.iter().cloned().collect();
    for (account, name) in group.iter_mut().zip(&names).rev() {
        account.label.clone_from(name);
        if names.iter().filter(|n| *n == name).count() == 1 {
            continue;
        }
        // No login names cross the wire. Give verified accounts a repeatable
        // word, resolving ties in identity order. Unknowns have no durable key.
        const WORDS: &[&str] = &[
            "ash", "bay", "elm", "fir", "ivy", "oak", "pine", "yew", "birch", "cedar", "fern",
            "lime", "maple", "moss", "palm", "rose",
        ];
        let start = account.reading.identity.map_or(0, |id| usize::from(id[31]));
        'choose: loop {
            for word in WORDS
                .iter()
                .cycle()
                .skip(start % WORDS.len())
                .take(WORDS.len())
            {
                let candidate = format!("{} {word}", account.label);
                if used.insert(candidate.clone()) {
                    account.label = candidate;
                    break 'choose;
                }
            }
            account.label.push_str(" ash");
        }
    }
}

impl Account {
    pub fn provider(&self) -> &'static str {
        match self.reading.provider {
            Provider::Claude => "Claude",
            Provider::Codex => "Codex",
            Provider::Agy => "agy",
        }
    }
}

/// The reporting host supplies both clocks, including on remote machines.
pub fn reply_age(window: &Window, minute: u64) -> Option<String> {
    let age = minute.saturating_sub(window.reply_at? / 60);
    Some(match age {
        0 => "now".into(),
        1..60 => format!("{age}m ago"),
        60..1440 => format!("{}h ago", age / 60),
        _ => format!("{}d ago", age / 1440),
    })
}

pub fn scope_label(scope: Scope) -> &'static str {
    match scope {
        Scope::Main => "",
        Scope::Gemini => "Gemini",
        Scope::ThirdParty => "Claude/GPT",
        Scope::Opus => "Opus",
        Scope::Fable => "Fable",
        Scope::Sonnet => "Sonnet",
        Scope::Other => "Other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_link_matches_the_documented_origin() {
        let doc = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/layout.md");
        let text = std::fs::read_to_string(doc).expect("doc");
        assert!(text.contains(&format!("[Codex Resets]({CODEX_RESETS_URL})")));
        assert_eq!(CODEX_RESETS_URL, format!("https://{RESET_SOURCE}"));
    }

    #[test]
    fn announcements_win_in_either_host_order() {
        let empty = |check| CodexReset {
            check,
            announcement: None,
        };
        let failed = empty(ResetCheck::Failed);
        let pending = empty(ResetCheck::Pending);
        let clear = empty(ResetCheck::Checked);
        let announced = CodexReset {
            announcement: Some(Announcement::Regular(ResetTime::Unspecified)),
            ..clear
        };
        for other in [pending, failed, clear] {
            for reports in [[other, announced], [announced, other]] {
                assert_eq!(fleet_reset(reports.into_iter()), Some(announced));
            }
        }
        let banked = CodexReset {
            announcement: Some(Announcement::Banked(ResetTime::Elapsed)),
            ..clear
        };
        assert_eq!(fleet_reset([banked, announced].into_iter()), Some(banked));
        assert_eq!(fleet_reset([pending, failed].into_iter()), Some(failed));
        assert_eq!(fleet_reset([clear, failed].into_iter()), Some(clear));
        assert!(!reset_visible(clear));
        assert_eq!(reset_notice(pending).1, "Checking");
        assert_eq!(reset_notice(failed).1, "Check failed");
    }

    #[test]
    fn codex_reset_never_claims_a_refill_when_the_countdown_ends() {
        for (minutes, expected) in [
            (Some(1620), "in 1d 3h"),
            (Some(90), "in 1h 30m"),
            (Some(1), "in 1m"),
            (Some(0), "Still pending"),
            (None, "Time pending"),
        ] {
            let (title, when) = reset_notice(CodexReset {
                check: ResetCheck::Checked,
                announcement: Some(Announcement::Regular(match minutes {
                    None => ResetTime::Unspecified,
                    Some(m) => {
                        std::num::NonZeroU64::new(m).map_or(ResetTime::Elapsed, ResetTime::In)
                    }
                })),
            });
            assert_eq!(title, "Codex reset");
            assert_eq!(when, expected);
        }
    }

    #[test]
    fn inactive_fable_is_detail_only_and_warnings_do_not_inflate_host_count() {
        let mut reading = claude(Some(1));
        reading.health = Health::Current;
        reading.windows.push(Window {
            scope: Scope::Fable,
            seconds: Some(604800),
            remaining_percent: Some(100),
            reset_at: None,
            inactive: true,
            reply_at: None,
        });
        let mut account = merge(
            [
                ("one", std::slice::from_ref(&reading)),
                ("two", std::slice::from_ref(&reading)),
            ]
            .into_iter(),
        )
        .remove(0);
        assert!(!account.listed());
        assert_eq!(limit(&reading, 0).name, "Fable 7d (inactive)");
        assert!(
            master_accounts(std::slice::from_ref(&account))
                .iter()
                .all(|a| a.windows.is_empty())
        );
        account.hosts.push(("one".into(), Health::Expired));
        assert_eq!(account.compact_label(), "Claude (2 hosts)");
        account.reading.windows[0].inactive = false;
        let Standing::Figures(rows) = account.standing() else {
            panic!("active")
        };
        assert_eq!(rows[0].tag, "Fable week");
    }

    fn claude(id: Option<u8>) -> Reading {
        Reading {
            provider: Provider::Claude,
            identity: id.map(|byte| [byte; 32]),
            health: Health::AwaitingReply,
            observed_at: None,
            minute: 0,
            windows: vec![],
        }
    }

    #[test]
    fn login_problems_do_not_compete_with_samples() {
        let mut good = claude(Some(1));
        good.health = Health::Current;
        let mut bad = good.clone();
        bad.health = Health::Rejected;
        let local = [good.clone(), bad.clone(), bad.clone()];
        let rows = merge([("desk", local.as_slice())].into_iter());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].reading, good);
        assert_eq!(rows[0].hosts.len(), 2);
        assert!(rows[0].other_samples.is_empty());
        let peers = [("desk", &local[..1]), ("peer", &local[1..2])];
        assert_eq!(merge(peers.into_iter())[0].hosts[1].1, Health::Rejected);
    }

    #[test]
    fn master_keeps_local_limits_across_clock_skew_and_withdrawals() {
        let mut desk = claude(Some(1));
        desk.health = Health::Current;
        desk.observed_at = Some(120);
        desk.windows.push(Window {
            inactive: false,
            reply_at: Some(120),
            scope: Scope::Main,
            seconds: Some(18000),
            remaining_percent: Some(6),
            reset_at: Some(600),
        });
        for (time, health) in [
            (180, Health::Expired),
            (60, Health::Current),
            (120, Health::Current),
        ] {
            let mut remote = desk.clone();
            remote.observed_at = Some(time);
            remote.health = health;
            if health == Health::Current {
                remote.windows.clear();
            } else {
                remote.windows[0].remaining_percent = Some(5);
            }
            let a = ("desk", std::slice::from_ref(&desk));
            let b = ("remote", std::slice::from_ref(&remote));
            for order in [[a, b], [b, a]] {
                let rows = merge(order.into_iter());
                let selected = if time < 120 { &desk } else { &remote };
                assert_eq!(&rows[0].reading, selected);
                let limits = master_accounts(&rows);
                assert_eq!(limits.len(), 2);
                for row in limits {
                    if row.hosts[0].0 == "desk" {
                        assert_eq!(row.windows[0].left, Some(6));
                    } else {
                        assert!(row.windows.iter().all(|w| w.left.is_none()));
                    }
                }
            }
        }
    }

    #[test]
    fn usage_names_follow_connected_membership_and_login() {
        let a = [claude(Some(1))];
        let b = [claude(Some(2))];
        let bygg = ("bygg", a.as_slice());
        let desk = ("plantasjen", b.as_slice());
        let other = ("loft", a.as_slice());
        assert_eq!(merge([bygg, other].into_iter())[0].label, "Claude");
        for hosts in [[bygg, desk, other], [other, desk, bygg]] {
            let rows = merge(hosts.into_iter());
            assert_eq!(rows[0].label, "Claude bygg");
            assert_eq!(rows[0].hosts.len(), 2);
            assert_eq!(rows[1].label, "Claude plantasjen");
        }
        let rows = merge([desk, other].into_iter());
        assert_eq!(rows[0].label, "Claude loft");
        assert_eq!(rows[1].label, "Claude plantasjen");
        let rows = merge([bygg, ("plantasjen", a.as_slice())].into_iter());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].label, "Claude");
    }

    #[test]
    fn usage_names_prefer_an_exclusive_host_and_keep_unknowns_separate() {
        let both = [claude(Some(1)), claude(None)];
        let rows = merge([("bygg", both.as_slice()), ("loft", &both[..1])].into_iter());
        assert_eq!(rows[0].label, "Claude bygg");
        assert_eq!(rows[1].label, "Claude loft");
        let rows = merge([("bygg", &both[1..]), ("loft", &both[1..])].into_iter());
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].label, "Claude bygg");
        assert_eq!(rows[1].label, "Claude loft");
    }

    #[test]
    fn usage_tags_survive_reordering_and_avoid_literal_machine_names() {
        let mut both = [claude(Some(1)), claude(Some(17))];
        let first = merge([("bygg", both.as_slice())].into_iter());
        assert_ne!(first[0].label, first[1].label);
        both.reverse();
        let reordered = merge([("bygg", both.as_slice())].into_iter());
        assert_eq!(first, reordered);
        let literal = first[0].label.strip_prefix("Claude ").expect("provider");
        let unknown = [claude(None), claude(None)];
        let rows = merge(
            [
                ("bygg", both.as_slice()),
                (literal, &unknown[..1]),
                ("loft", &unknown),
            ]
            .into_iter(),
        );
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].label, first[0].label);
        for (i, row) in rows.iter().enumerate() {
            assert!(
                row.label
                    .chars()
                    .all(|c| c.is_ascii_alphabetic() || c == ' ')
            );
            assert!(rows[..i].iter().all(|a| a.label != row.label));
        }
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;
    use shepr_protocol::usage::{Provider, Reading, Scope, Window};

    #[test]
    fn distinct_periods_and_repeated_scopes_have_distinct_labels() {
        let reading = Reading {
            provider: Provider::Codex,
            identity: None,
            health: Health::Current,
            observed_at: None,
            minute: 0,
            windows: [1800, 2700, 5400, 18000, 18000]
                .into_iter()
                .map(|seconds| Window {
                    scope: if seconds == 18000 {
                        Scope::Other
                    } else {
                        Scope::Main
                    },
                    seconds: Some(seconds),
                    remaining_percent: Some(1),
                    reset_at: None,
                    inactive: false,
                    reply_at: None,
                })
                .collect(),
        };
        let account = Account {
            reading,
            hosts: vec![("desk".into(), Health::Current)],
            other_samples: vec![],
            label: "Codex".into(),
        };
        let Standing::Figures(rows) = account.standing() else {
            panic!("expected figures");
        };
        let tags: Vec<_> = rows.iter().map(|row| row.tag.as_str()).collect();
        assert_eq!(tags, ["30m", "45m", "90m", "other 5h #1", "other 5h #2"]);
        let accounts = master_accounts(&[account]);
        assert_eq!(accounts[0].windows[3].name, "Other 5h #1");
        assert_eq!(accounts[0].windows[4].name, "Other 5h #2");
    }

    #[test]
    fn scoped_budget_expires_without_claiming_a_refill() {
        let w = Window {
            inactive: false,
            reply_at: None,
            scope: shepr_protocol::usage::Scope::Sonnet,
            seconds: Some(604800),
            remaining_percent: Some(0),
            reset_at: Some(90000),
        };
        let mut reading = Reading {
            provider: Provider::Claude,
            identity: None,
            health: Health::Current,
            observed_at: None,
            minute: 59,
            windows: vec![w],
        };
        assert_eq!(limit(&reading, 0).name, "Sonnet 7d");
        assert_eq!(limit(&reading, 0).left, Some(0));
        assert_eq!(limit(&reading, 0).reset, "1d 0h");
        reading.minute = 1440;
        assert_eq!(limit(&reading, 0).reset, "1h 0m");
        reading.minute = 1499;
        assert_eq!(limit(&reading, 0).reset, "1m");
        reading.minute = 1500;
        assert_eq!(limit(&reading, 0).left, None);
    }
    #[test]
    fn master_receives_the_sidebar_name_and_each_window_clock_without_identities() {
        let mut a = Account {
            label: "Claude desk ash".into(),
            hosts: vec![
                ("desk".into(), Health::Current),
                ("remote".into(), Health::LoggedOut),
            ],
            other_samples: vec![(
                "remote".into(),
                Reading {
                    health: Health::LoggedOut,
                    provider: Provider::Claude,
                    identity: None,
                    observed_at: None,
                    minute: 10,
                    windows: vec![],
                },
            )],
            reading: Reading {
                provider: Provider::Claude,
                identity: Some([123; 32]),
                health: Health::Current,
                observed_at: Some(60),
                minute: 10,
                windows: vec![Window {
                    inactive: false,
                    reply_at: Some(300),
                    scope: Scope::Main,
                    seconds: Some(18000),
                    remaining_percent: Some(8),
                    reset_at: Some(660),
                }],
            },
        };
        let snapshot = master_accounts(std::slice::from_ref(&a));
        let item = &snapshot[0];
        assert_eq!(item.name, a.label);
        assert_eq!(item.hosts, a.hosts[..1]);
        assert_eq!(item.windows[0].left, Some(8));
        assert_eq!(item.windows[0].age_minutes, Some(5));
        assert_eq!(item.windows[0].reset_minutes, Some(1));
        a.reading.minute = 11;
        assert_eq!(master_accounts(&[a])[0].windows[0].left, None);
    }
}
