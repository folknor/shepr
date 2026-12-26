use super::layout::SidebarInputs;
use crate::shell::presentation::text::{display_width, put_text, truncate_end};
use ratatui::{buffer::Buffer, layout::Rect, style::Style};
use shepr_protocol::usage::{Health, Reading, Scope, Window};

use crate::usage::{Account, merge, remaining_minutes, scope_label};
pub(super) struct Panel {
    area: Rect,
    accounts: Vec<Account>,
}

pub(super) fn reserve(area: &mut Rect, inputs: &SidebarInputs<'_>) -> Panel {
    let accounts = merge(
        inputs
            .endpoints
            .iter()
            .filter(|e| e.state.usable())
            .filter_map(|e| {
                Some((
                    inputs.endpoint_label(&e.endpoint_id),
                    e.snapshot()?.usage.as_slice(),
                ))
            }),
    );
    // The terminal has no room for inline host diagnostics. Give each
    // differing failure its own host heading and reason below the sample.
    let mut rows = Vec::new();
    for mut account in accounts {
        let mut failures = Vec::new();
        account.hosts.retain(|(host, health)| {
            if *health == Health::Current || *health == account.reading.health {
                return true;
            }
            failures.push(Account {
                label: account.label.clone(),
                hosts: vec![(host.clone(), *health)],
                reading: Reading {
                    health: *health,
                    windows: vec![],
                    ..account.reading
                },
            });
            false
        });
        rows.push(account);
        rows.extend(failures);
    }
    let accounts = rows;
    // Leave the agent header and at least one agent row reachable.
    let available = area
        .height
        .saturating_sub(crate::limits::AGENT_PANEL_HEADER_ROWS + 1);
    let height = available.min(
        u16::try_from(accounts.len())
            .unwrap_or(u16::MAX)
            .saturating_mul(2),
    );
    area.height -= height;
    Panel {
        area: Rect::new(area.x, area.bottom(), area.width, height),
        accounts,
    }
}

fn limit_label(window: &Window) -> String {
    let label = match window.scope {
        Scope::Main => match window.seconds {
            Some(18000) => "5h",
            Some(604800) => "7d",
            Some(s) if s > 0 && s % 3600 == 0 => return format!("{}h", s / 3600),
            _ => "limit",
        },
        Scope::Gemini | Scope::ThirdParty => {
            let kind = if window.scope == Scope::Gemini {
                "Gem"
            } else {
                "3p"
            };
            return format!(
                "{kind}{}",
                match window.seconds {
                    Some(18000) => "5h",
                    Some(604800) => "7d",
                    _ => "",
                }
            );
        }
        Scope::Opus | Scope::Sonnet => scope_label(window.scope),
        Scope::Other => "other",
    };
    label.to_owned()
}

fn summary(reading: &Reading) -> String {
    let mut text = String::from("left");
    if reading.health != Health::Current {
        return reading.health.message();
    }
    if let Some(reason) = reading.missing_percent_reason() {
        return reason.into();
    }
    for window in &reading.windows {
        text.push(' ');
        let percent = window
            .remaining_percent
            .map_or_else(|| "?".into(), |p| format!("{p}%"));
        text.push_str(&format!("{} {percent}", limit_label(window)));
    }
    if let [window] = reading.windows.as_slice()
        && let Some(minutes) = remaining_minutes(window, reading.minute)
    {
        if minutes >= 60 {
            text.push_str(&format!(" {}h", minutes / 60));
        } else if minutes > 0 {
            text.push_str(&format!(" {minutes}m"));
        }
    }
    text
}

impl Panel {
    pub(super) fn draw(&self, buffer: &mut Buffer, inputs: &SidebarInputs<'_>) {
        let area = self.area;
        let width = area.width.saturating_sub(1);
        let mut y = area.y;
        let mut line = |row, text: &str, color| {
            put_text(
                buffer,
                area.x.saturating_add(1),
                row,
                width,
                &truncate_end(text, usize::from(width)),
                Style::default().fg(color),
            );
        };
        for (index, account) in self.accounts.iter().enumerate() {
            let left = self.accounts.len() - index;
            let room = area.bottom().saturating_sub(y);
            if room < 2 || (room == 2 && left > 1) {
                if room > 0 {
                    line(y, &format!("+{left} usage"), inputs.palette.overlay0);
                }
                break;
            }
            let r = &account.reading;
            let provider = account.provider();
            let id = &account.label;
            let hosts = account
                .hosts
                .iter()
                .map(|(host, _)| host.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let mut title = format!("{provider} {id} {hosts}");
            if display_width(&title) > width {
                title = format!("{} {id} {hosts}", &provider[..2]);
            }
            line(y, &title, inputs.palette.text);
            line(y + 1, &summary(r), inputs.palette.accent);
            y += 2;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::endpoint::ClientEndpointId;
    use crate::shell::tests::{frame_rows, state_with_remote};
    use shepr_protocol::usage::Provider;

    fn sample(id: u8, at: u64) -> Reading {
        Reading {
            provider: Provider::Codex,
            identity: Some([id; 32]),
            minute: 10,
            observed_at: Some(at),
            health: Health::Current,
            windows: vec![Window {
                scope: Scope::Main,
                seconds: Some(604800),
                remaining_percent: Some(81),
                reset_at: Some(7800),
            }],
        }
    }

    #[test]
    fn pending_directories_share_one_check_per_host_until_identified() {
        let mut pending = sample(1, 0);
        pending.identity = None;
        pending.health = Health::Pending;
        pending.windows.clear();
        pending.observed_at = None;
        let mut sources = [pending.clone(), pending];
        let rows = merge([("a", sources.as_slice()), ("b", sources.as_slice())].into_iter());
        assert_eq!(rows.len(), 2);
        assert_ne!(rows[0].hosts, rows[1].hosts);

        let settled = |sources: &[Reading]| merge([("a", sources)].into_iter());
        sources[0].health = Health::Denied;
        sources[1].health = Health::InvalidFile;
        let failures = settled(&sources);
        assert_eq!(failures.len(), 2);
        assert_eq!(failures[0].reading.health, Health::Denied);
        assert_eq!(failures[1].reading.health, Health::InvalidFile);
        assert_eq!(settled(&[sample(1, 10), sample(2, 10)]).len(), 2);
    }

    #[test]
    fn usage_merges_only_real_identities_and_replaces_whole_samples() {
        let mut unknown = sample(1, 200);
        unknown.identity = None;
        let mut newest = sample(1, 501);
        newest.windows.clear();
        let a = [sample(1, 200), sample(2, 200), unknown.clone()];
        let b = [newest.clone(), unknown];
        let rows = merge([("a", a.as_slice()), ("b", b.as_slice())].into_iter());
        assert_eq!(rows.len(), 4);
        let row = rows
            .iter()
            .find(|a| a.reading.identity == newest.identity)
            .expect("shared");
        assert_eq!(row.reading, newest);
        assert_eq!(row.hosts.len(), 2);
    }

    #[test]
    fn usage_labels_distinguish_accounts_with_a_shared_prefix() {
        let mut id = [1; 32];
        id[2] = 2;
        let mut b = sample(1, 10);
        b.identity = Some(id);
        let samples = [sample(1, 10), b];
        let rows = merge([("a", samples.as_slice())].into_iter());
        assert_eq!(rows[0].label, "010101");
        assert_eq!(rows[1].label, "010102");
    }

    #[test]
    fn usage_sidebar_names_the_host_with_an_expired_login() {
        let (mut state, remote) = state_with_remote();
        state.edit_endpoint_snapshot(&ClientEndpointId::Local, |s| s.usage = vec![sample(3, 500)]);
        state.edit_endpoint_snapshot(&remote, |s| {
            let mut expired = sample(3, 400);
            expired.health = Health::Expired;
            s.usage = vec![expired];
        });
        let rows = frame_rows(&state.compose(120, 40).expect("frame"));
        assert!(rows.iter().any(|r| r.contains("left 7d 81%")));
        assert!(
            rows.windows(2).any(
                |pair| pair[0].contains("Build") && pair[1].contains("expired - sign in again")
            ),
            "{rows:?}"
        );
    }

    #[test]
    fn usage_sidebar_shows_shared_account_once_and_separate_claude_logins() {
        let (mut state, remote) = state_with_remote();
        for (host, id) in [(&ClientEndpointId::Local, 1), (&remote, 2)] {
            state.edit_endpoint_snapshot(host, |s| {
                let mut claude = sample(id, 400);
                claude.provider = Provider::Claude;
                s.usage = vec![sample(3, 500), claude];
            });
        }
        let frame = state.compose(120, 40).expect("frame");
        let rows = frame_rows(&frame).join("\n");
        assert!(
            rows.contains("Claude 0101") && rows.contains("Claude 0202"),
            "{rows}"
        );
        assert_eq!(rows.matches("0303").count(), 1, "{rows}");
        assert!(
            rows.lines()
                .any(|l| l.contains("0303") && l.contains("Build")),
            "{rows}"
        );
        assert_eq!(rows.matches("left 7d 81% 2h").count(), 3, "{rows}");
    }
}
