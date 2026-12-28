use super::layout::SidebarInputs;
use crate::shell::presentation::text::{display_width, put_text, truncate_end};
use ratatui::{buffer::Buffer, layout::Rect, style::Style};
use shepr_protocol::usage::{CodexReset, Health, Reading, Scope, Window};

use crate::usage::{
    Account, CODEX_RESETS_URL, countdown, merge, remaining_minutes, reply_age, scope_label,
};

pub(super) struct Panel {
    area: Rect,
    accounts: Vec<Account>,
    reset: Option<String>,
}

const SOURCE: &str = "codex-resets.com";

fn reset_label(reset: CodexReset, width: u16) -> String {
    let kind = if reset.banked { "Banked" } else { "Reset" };
    match reset.minutes {
        None => format!("{kind} time pending"),
        Some(0) => format!("{kind} pending"),
        Some(minutes) => {
            let time = countdown(minutes);
            if reset.banked && display_width("Banked reset in ") + display_width(&time) <= width {
                format!("Banked reset in {time}")
            } else {
                format!("{kind} in {time}")
            }
        }
    }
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
                label: format!("{} @ {host}", account.label),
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
    let mut height = available.min(
        accounts
            .iter()
            .fold(0u16, |sum, a| sum.saturating_add(rows_for(&a.reading))),
    );
    // Preserve the space for real account readings, even in a short terminal.
    let reset = if available - height >= 2 && area.width > display_width(SOURCE) {
        inputs
            .endpoints
            .iter()
            .filter(|e| e.state.usable())
            .find_map(|e| e.snapshot()?.codex_reset)
            .map(|r| reset_label(r, area.width - 1))
    } else {
        None
    };
    if reset.is_some() {
        height += 2;
    }
    area.height -= height;
    Panel {
        area: Rect::new(area.x, area.bottom(), area.width, height),
        accounts,
        reset,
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

fn rows_for(reading: &Reading) -> u16 {
    if reading.health == Health::AwaitingReply
        || reading.windows.len() > 1 && reading.windows[0].reply_at.is_some()
    {
        3
    } else {
        2
    }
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
    pub(super) fn draw(
        &self,
        buffer: &mut Buffer,
        inputs: &SidebarInputs<'_>,
    ) -> Option<(Rect, &'static str)> {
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
            let rows = rows_for(&account.reading);
            if room < rows || (room == rows && left > 1) {
                if room > 0 {
                    line(y, &format!("+{left} usage"), inputs.palette.overlay0);
                }
                break;
            }
            let r = &account.reading;
            let mut title = account.label.clone();
            if display_width(&title) > width {
                let provider = account.provider();
                title.replace_range(..provider.len(), &provider[..2]);
            }
            line(y, &title, inputs.palette.text);
            if r.health == Health::AwaitingReply {
                line(y + 1, "No automatic limits", inputs.palette.accent);
                line(y + 2, "See next Master reply", inputs.palette.accent);
            } else if r.windows.first().is_some_and(|w| w.reply_at.is_some()) {
                for (row, w) in (y + 1..y + rows).zip(&r.windows) {
                    let age = reply_age(w, r.minute).unwrap_or_default();
                    let left = w
                        .remaining_percent
                        .map_or_else(|| "?".into(), |n| format!("{n}%"));
                    line(
                        row,
                        &format!("{} {left} left {age}", limit_label(w)),
                        inputs.palette.accent,
                    );
                }
            } else {
                line(y + 1, &summary(r), inputs.palette.accent);
            }
            y += rows;
        }
        let reset = self.reset.as_ref()?;
        line(y, SOURCE, inputs.palette.overlay0);
        line(y + 1, reset, inputs.palette.accent);
        Some((
            Rect::new(area.x + 1, y, display_width(SOURCE), 1),
            CODEX_RESETS_URL,
        ))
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
                reply_at: None,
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
    fn codex_reset_has_one_source_link_and_leaves_account_limits_alone() {
        let (mut state, remote) = state_with_remote();
        let reset = CodexReset {
            banked: false,
            minutes: Some(90),
        };
        state.edit_endpoint_snapshot(&remote, |s| {
            s.usage = vec![sample(3, 500)];
            s.codex_reset = Some(reset);
        });
        let frame = state.compose(120, 40).expect("frame");
        let rows = frame_rows(&frame).join("\n");
        assert!(rows.contains("left 7d 81% 2h"), "{rows}");
        assert_eq!(rows.matches(SOURCE).count(), 1);
        assert!(rows.contains("Reset in 1h 30m"), "{rows}");
        assert_eq!(frame.hyperlinks(), [CODEX_RESETS_URL]);
        assert_eq!(
            frame
                .cells()
                .iter()
                .filter(|c| c.hyperlink == Some(0))
                .count(),
            SOURCE.len()
        );

        state.edit_endpoint_snapshot(&remote, |s| s.codex_reset = None);
        let frame = state.compose(120, 40).expect("cleared");
        assert!(frame.hyperlinks().is_empty());
        let rows = frame_rows(&frame).join("\n");
        assert!(!rows.contains(SOURCE));
        assert!(rows.contains("left 7d 81% 2h"));
        state.edit_endpoint_snapshot(&remote, |s| s.codex_reset = Some(reset));
        state.mark_endpoint_disconnected(&remote);
        let frame = state.compose(120, 40).expect("disconnected");
        assert!(!frame_rows(&frame).join("\n").contains(SOURCE));
    }

    #[test]
    fn usage_sidebar_keeps_reply_ages_on_their_own_hosts_and_windows() {
        let (mut state, remote) = state_with_remote();
        let mut r = sample(1, 600);
        r.provider = Provider::Claude;
        r.identity = None;
        r.windows[0].reply_at = Some(60);
        r.windows.push(Window {
            reply_at: Some(600),
            seconds: Some(18000),
            remaining_percent: Some(0),
            ..r.windows[0].clone()
        });
        state.edit_endpoint_snapshot(&ClientEndpointId::Local, |s| s.usage = vec![r.clone()]);
        r.windows.clear();
        r.health = Health::AwaitingReply;
        state.edit_endpoint_snapshot(&remote, |s| s.usage = vec![r]);
        let rows = frame_rows(&state.compose(120, 40).expect("frame")).join("\n");
        for text in [
            "7d 81% left 9m ago",
            "5h 0% left now",
            "No automatic limits",
            "See next Master reply",
        ] {
            assert!(rows.contains(text), "{rows}");
        }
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
            rows.windows(2).any(|pair| pair[0].contains("Codex @ Build")
                && pair[1].contains("expired - sign in again")),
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
        assert!(rows.contains("Claude Build"), "{rows}");
        assert!(rows.contains("Claude Desk"), "{rows}");
        assert_eq!(rows.matches("Codex").count(), 1, "{rows}");
        assert!(
            !rows.contains("Codex Desk") && !rows.contains("Codex Build"),
            "{rows}"
        );
        assert_eq!(rows.matches("left 7d 81% 2h").count(), 3, "{rows}");
    }
}
