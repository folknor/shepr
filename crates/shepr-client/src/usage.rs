//! Both clients consume the same online account set. Rebuild from the
//! current snapshots so a disconnect or login change removes membership.
use shepr_protocol::usage::{Health, Provider, Reading, Scope, Window};

/// One client's merged view. The entire newest sample wins, including
/// withdrawals. Keep failures on individual machines visible.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    /// Short identity for display, extended when prefixes collide.
    pub label: String,
    pub reading: Reading,
    pub hosts: Vec<(String, Health)>,
}

impl crate::WindowSession {
    /// Current subscription limits across all connected machines.
    pub fn usage(&self) -> Vec<Account> {
        merge(self.endpoints().filter_map(|e| {
            e.target?;
            Some((e.label, e.snapshot?.usage.as_slice()))
        }))
    }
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
                account.hosts.push(source);
                let rank = |r: &Reading| (r.observed_at, r.health == Health::Current, r.minute);
                if rank(reading) > rank(&account.reading) {
                    account.reading.clone_from(reading);
                }
            } else {
                accounts.push(Account {
                    label: String::new(),
                    reading: reading.clone(),
                    hosts: vec![source],
                });
            }
        }
    }
    accounts.sort_by_key(|a| (a.reading.provider, a.reading.identity));
    // Sorted neighbours suffice to find the shortest unique prefix.
    for index in 0..accounts.len() {
        let account = &accounts[index];
        let Some(id) = account.reading.identity else {
            accounts[index].label = format!("?{}", index + 1);
            continue;
        };
        let mut len = 2;
        for other in [
            index.checked_sub(1).and_then(|i| accounts.get(i)),
            accounts.get(index + 1),
        ]
        .into_iter()
        .flatten()
        {
            if other.reading.provider == account.reading.provider
                && let Some(next) = other.reading.identity
            {
                let common = id.iter().zip(next).take_while(|(a, b)| **a == *b).count();
                len = len.max(common + 1);
            }
        }
        accounts[index].label = id[..len].iter().map(|byte| format!("{byte:02x}")).collect();
    }
    accounts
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

pub fn remaining_minutes(window: &Window, minute: u64) -> Option<u64> {
    window
        .reset_at
        .map(|reset| reset.div_ceil(60).saturating_sub(minute))
}

pub fn scope_label(scope: Scope) -> &'static str {
    match scope {
        Scope::Main => "",
        Scope::Gemini => "Gemini",
        Scope::ThirdParty => "Claude/GPT",
        Scope::Opus => "Opus",
        Scope::Sonnet => "Sonnet",
        Scope::Other => "Other",
    }
}
