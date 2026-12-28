//! Both Master clients use the same account labels and expiry policy.
//! Keep raw identity and login details out of orders.
use shepr_client::usage::{Account, remaining_minutes, scope_label};
use shepr_protocol::usage::{Health, Window};

fn duration(seconds: u64) -> String {
    if seconds > 0 && seconds.is_multiple_of(86400) {
        format!("{}d", seconds / 86400)
    } else if seconds > 0 && seconds.is_multiple_of(3600) {
        format!("{}h", seconds / 3600)
    } else {
        format!("{}m", seconds.div_ceil(60))
    }
}

pub fn limit(window: &Window, minute: u64) -> (String, Option<u8>, String) {
    let scope = scope_label(window.scope);
    let label = match window.seconds {
        Some(s) => format!("{scope} {}", duration(s)).trim_start().to_owned(),
        None if scope.is_empty() => "Limit".to_owned(),
        None => scope.to_owned(),
    };
    let reset = match remaining_minutes(window, minute) {
        None => "?".into(),
        Some(0) => return (label, None, "due".into()),
        Some(m) if m >= 1440 => format!("{}d {}h", m / 1440, m / 60 % 24),
        Some(m) if m >= 60 => format!("{}h {}m", m / 60, m % 60),
        Some(m) => format!("{m}m"),
    };
    (label, window.remaining_percent, reset)
}

pub fn master_accounts(accounts: &[Account]) -> Vec<shepr_api::schema::master::Account> {
    accounts
        .iter()
        .map(|a| {
            let r = &a.reading;
            let windows = r
                .windows
                .iter()
                .map(|w| {
                    let (name, left, _) = limit(w, r.minute);
                    shepr_api::schema::master::Limit {
                        name,
                        left: if r.health == Health::Current {
                            left
                        } else {
                            None
                        },
                        reset_minutes: remaining_minutes(w, r.minute),
                        age_minutes: w
                            .reply_at
                            .or(r.observed_at)
                            .map(|at| r.minute.saturating_sub(at / 60)),
                    }
                })
                .collect();
            shepr_api::schema::master::Account {
                name: a.label.clone(),
                provider: r.provider,
                hosts: a.hosts.clone(),
                windows,
            }
        })
        .collect()
}
