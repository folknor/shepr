//! All Master clients use the same account labels and expiry policy.
//! Keep raw identity and login details out of orders.
use super::{Account, scope_label};
use shepr_protocol::usage::{Health, Reading, Window};

pub(super) fn duration(seconds: u64) -> String {
    if seconds > 0 && seconds.is_multiple_of(86400) {
        format!("{}d", seconds / 86400)
    } else if seconds > 0 && seconds.is_multiple_of(3600) {
        format!("{}h", seconds / 3600)
    } else if seconds.is_multiple_of(60) {
        format!("{}m", seconds / 60)
    } else {
        format!("{seconds}s")
    }
}

/// Ordinals describe positions in this snapshot only. Provider names
/// and identifiers never participate in a label.
pub(super) fn distinguish(reading: &Reading, index: usize, mut label: String) -> String {
    let window = &reading.windows[index];
    let same = |w: &Window| {
        w.inactive == window.inactive && w.scope == window.scope && w.seconds == window.seconds
    };
    let earlier = reading.windows[..index].iter().filter(|w| same(w)).count();
    if earlier > 0 || reading.windows[index + 1..].iter().any(same) {
        if !label.is_empty() {
            label.push(' ');
        }
        label.push_str(&format!("#{}", earlier + 1));
    }
    label
}

pub struct Limit {
    pub name: String,
    pub left: Option<u8>,
    pub reset: String,
    pub minutes: Option<u64>,
}

pub fn limit(reading: &Reading, index: usize) -> Limit {
    let window = &reading.windows[index];
    let scope = scope_label(window.scope);
    let label = match window.seconds {
        Some(s) => format!("{scope} {}", duration(s)).trim_start().to_owned(),
        None if scope.is_empty() => "Limit".to_owned(),
        None => scope.to_owned(),
    };
    let label = if window.inactive {
        format!("{label} (inactive)")
    } else {
        label
    };
    let minutes = window.remaining_minutes(reading.minute);
    let reset = match minutes {
        None => "?".into(),
        Some(0) => "due".into(),
        Some(m) => super::countdown(m),
    };
    Limit {
        name: distinguish(reading, index, label),
        left: window
            .left(reading.minute)
            .filter(|_| reading.health == Health::Current),
        reset,
        minutes,
    }
}

pub fn master_accounts(accounts: &[Account]) -> Vec<shepr_api::schema::master::Account> {
    accounts
        .iter()
        // One row per host under the shared sidebar name. The display
        // winner comes first, even when it has withdrawn every window.
        .flat_map(|a| {
            let selected = a.hosts.first().map(|(host, _)| (host, &a.reading));
            selected
                .into_iter()
                .chain(a.other_samples.iter().map(|(host, r)| (host, r)))
                .map(move |(host, r)| (a, host, r))
        })
        .map(|(a, host, r)| {
            let windows = r
                .windows
                .iter()
                .enumerate()
                .filter(|(_, w)| !w.inactive)
                .map(|(index, w)| {
                    let detail = limit(r, index);
                    shepr_api::schema::master::Limit {
                        name: detail.name,
                        left: detail.left,
                        reset_minutes: w.remaining_minutes(r.minute),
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
                hosts: vec![(host.clone(), r.health)],
                windows,
            }
        })
        .collect()
}
