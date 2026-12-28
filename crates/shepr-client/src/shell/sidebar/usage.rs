//! Account limits at the foot of the expanded sidebar: what is left and the time to its
//! reset. A machine that merely has no figures to give stays out. A login that needs the
//! owner takes one row naming the provider and the machine.

use super::layout::SidebarInputs;
use crate::limits::{USAGE_LOW_PERCENT, USAGE_MIN_AGENT_ROWS};
use crate::shell::palette::Palette;
use crate::shell::presentation::text::{display_width, put_right_text, put_text, truncate_end};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Style},
};
use shepr_protocol::usage::{CodexReset, Health, Scope, Window};

use crate::usage::{
    Account, CODEX_RESETS_URL, countdown, limit, merge, remaining_minutes, reply_age,
};

pub(super) struct Panel {
    area: Rect,
    lines: Vec<Line>,
    reset: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Name,
    Good,
    Bad,
    Muted,
}

impl Tone {
    fn color(self, palette: &Palette) -> Color {
        match self {
            Self::Name => palette.text,
            Self::Good => palette.green,
            Self::Bad => palette.red,
            Self::Muted => palette.overlay0,
        }
    }
}

/// One row. The ends are always whole; only the middle gives way on a narrow sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Line {
    left: String,
    tone: Tone,
    middle: String,
    right: String,
}

impl Line {
    fn text(left: String, tone: Tone) -> Self {
        Self {
            left,
            tone,
            middle: String::new(),
            right: String::new(),
        }
    }
}

/// An account's name and what is known about it: a row per window, or one reason.
struct Entry {
    name: String,
    rows: Vec<Line>,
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

/// What the owner has to do about a login that stopped working. `None` for a health that
/// is not a broken login. The token helper runs only once the saved login is missing or
/// expired, so signing in is the remedy for its failure too.
fn remedy(health: Health) -> Option<&'static str> {
    Some(match health {
        Health::Expired | Health::Rejected | Health::LoggedOut | Health::ClaudeHelperFailed => {
            "sign in"
        }
        Health::Denied => "denied",
        Health::Unreadable => "unreadable",
        Health::InvalidFile => "bad login",
        _ => return None,
    })
}

/// Replaces the provider in `text` by its first letters when the whole does not fit, so the
/// machine that tells two accounts apart stays readable.
fn fit(account: &Account, text: String, width: u16) -> String {
    let provider = account.provider();
    match text.strip_prefix(provider) {
        Some(rest) if display_width(&text) > width => format!("{}{rest}", &provider[..2]),
        _ => text,
    }
}

fn window_tag(window: &Window) -> String {
    let scope = match window.scope {
        Scope::Main => "",
        Scope::Gemini => "Gem",
        Scope::ThirdParty => "3p",
        Scope::Opus => "Opus",
        Scope::Sonnet => "Sonnet",
        Scope::Other => "other",
    };
    let period = match window.seconds {
        Some(604_800) => "week".to_owned(),
        Some(s) if s >= 3600 => format!("{}h", s / 3600),
        _ => String::new(),
    };
    format!("{scope} {period}").trim().to_owned()
}

fn figure(window: &Window, minute: u64, tagged: bool) -> Line {
    let (_, left, _) = limit(window, minute);
    let right = match remaining_minutes(window, minute) {
        None => "?".to_owned(),
        Some(0) => "due".to_owned(),
        Some(m) if m < 60 => format!("{m}m"),
        Some(m) => format!("{}h", m / 60),
    };
    let mut middle = if tagged {
        window_tag(window)
    } else {
        String::new()
    };
    if let Some(age) = reply_age(window, minute) {
        if !middle.is_empty() {
            middle.push(' ');
        }
        middle.push_str(&age);
    }
    Line {
        left: left.map_or_else(|| "?".into(), |p| format!("{p}%")),
        tone: match left {
            None => Tone::Muted,
            Some(p) if p <= USAGE_LOW_PERCENT => Tone::Bad,
            Some(_) => Tone::Good,
        },
        middle,
        right,
    }
}

fn entry(account: &Account, width: u16) -> Option<Entry> {
    let reading = &account.reading;
    let verified = reading.identity.is_some();
    let reason = match reading.health {
        // Windows outlive a failure, so only a current reading may show its figures.
        Health::Current if !reading.windows.is_empty() => None,
        Health::Current if verified => Some("no limits reported".to_owned()),
        Health::Pending if verified => Some("checking".to_owned()),
        // The warning row says it, unless another machine still reports the account.
        health if remedy(health).is_some() => {
            if !verified || !account.hosts.iter().any(|(_, h)| *h == Health::Current) {
                return None;
            }
            Some("updating".to_owned())
        }
        Health::Current
        | Health::Pending
        | Health::Missing
        | Health::InstallAgy
        | Health::NoReplySource
        | Health::AwaitingReply
        | Health::ApiKey
        | Health::MissingProfileScope => return None,
        health if verified => Some(health.message()),
        _ => return None,
    };
    let rows = match reason {
        Some(reason) => vec![Line::text(reason, Tone::Muted)],
        None => reading
            .windows
            .iter()
            .map(|w| {
                let tagged = reading.windows.len() > 1 || w.scope != Scope::Main;
                figure(w, reading.minute, tagged)
            })
            .collect(),
    };
    Some(Entry {
        name: fit(account, account.label.clone(), width),
        rows,
    })
}

fn warnings(accounts: &[Account], width: u16) -> Vec<String> {
    let mut out = Vec::new();
    for account in accounts {
        for (host, health) in &account.hosts {
            if let Some(remedy) = remedy(*health) {
                let text = format!("{} {host}: {remedy}", account.provider());
                let text = fit(account, text, width);
                if !out.contains(&text) {
                    out.push(text);
                }
            }
        }
    }
    out
}

/// The rows to draw in at most `budget`. Under pressure the warnings share one row, every
/// account gets its first figure before any gets a second, and what is left out is counted.
fn plan(accounts: &[Account], width: u16, budget: usize) -> Vec<Line> {
    let mut entries: Vec<_> = accounts.iter().filter_map(|a| entry(a, width)).collect();
    let mut warnings = warnings(accounts, width);
    if budget == 0 {
        return Vec::new();
    }
    let wanted = warnings.len() + entries.iter().map(|e| 1 + e.rows.len()).sum::<usize>();
    if wanted > budget {
        // What is known comes first where something has to go.
        for entry in &mut entries {
            entry.rows.sort_by_key(|row| row.tone == Tone::Muted);
        }
        entries.sort_by_key(|entry| entry.rows[0].tone == Tone::Muted);
        if warnings.len() > 1 {
            warnings = vec![format!("fix {} logins", warnings.len())];
        }
    }
    let mut room = budget - warnings.len().min(budget);
    let mut shown = entries.len().min(room / 2);
    // Without a warning to carry the count of missing accounts, it needs a row of its own.
    if shown < entries.len() && warnings.is_empty() && room == shown * 2 {
        shown = shown.saturating_sub(1);
    }
    let omitted = entries.len() - shown;
    room -= shown * 2;
    if omitted > 0 && warnings.is_empty() {
        room = room.saturating_sub(1);
    }

    let mut lines = Vec::new();
    for entry in entries.into_iter().take(shown) {
        let extra = (entry.rows.len() - 1).min(room);
        room -= extra;
        let hidden = entry.rows.len() - 1 - extra;
        let mut name = Line::text(entry.name, Tone::Name);
        if hidden > 0 {
            name.right = format!("+{hidden}");
        }
        lines.push(name);
        lines.extend(entry.rows.into_iter().take(1 + extra));
    }
    if omitted > 0 && warnings.is_empty() {
        lines.push(Line::text(format!("+{omitted} accounts"), Tone::Muted));
    }
    lines.extend(warnings.into_iter().map(|w| {
        let mut line = Line::text(w, Tone::Bad);
        if omitted > 0 {
            line.right = format!("+{omitted}");
        }
        line
    }));
    lines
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
    // Leave the agent header and an agent reachable.
    let available = area
        .height
        .saturating_sub(crate::limits::AGENT_PANEL_HEADER_ROWS + USAGE_MIN_AGENT_ROWS);
    let width = area.width.saturating_sub(1);
    let lines = plan(&accounts, width, usize::from(available));
    let mut height = u16::try_from(lines.len()).unwrap_or(available);
    // Preserve the space for real account readings, even in a short terminal.
    let reset = if available - height >= 2 && area.width > display_width(SOURCE) {
        inputs
            .endpoints
            .iter()
            .filter(|e| e.state.usable())
            .find_map(|e| e.snapshot()?.codex_reset)
            .map(|r| reset_label(r, width))
    } else {
        None
    };
    if reset.is_some() {
        height += 2;
    }
    area.height -= height;
    Panel {
        area: Rect::new(area.x, area.bottom(), area.width, height),
        lines,
        reset,
    }
}

impl Panel {
    pub(super) fn draw(
        &self,
        buffer: &mut Buffer,
        inputs: &SidebarInputs<'_>,
    ) -> Option<(Rect, &'static str)> {
        let area = Rect::new(
            self.area.x.saturating_add(1),
            self.area.y,
            self.area.width.saturating_sub(1),
            self.area.height,
        );
        let palette = inputs.palette;
        let muted = Style::default().fg(palette.overlay0);
        let mut put = |x: u16, y, width: u16, text: &str, style| {
            let text = truncate_end(text, usize::from(width));
            put_text(buffer, x, y, width, &text, style);
        };
        let mut y = area.y;
        for line in &self.lines {
            let right = display_width(&line.right);
            let left = display_width(&line.left);
            let gap = u16::from(right > 0);
            let style = Style::default().fg(line.tone.color(palette));
            put(
                area.x,
                y,
                area.width.saturating_sub(right + gap),
                &line.left,
                style,
            );
            let used = left + 1 + right + gap;
            if !line.middle.is_empty() && used < area.width {
                put(area.x + left + 1, y, area.width - used, &line.middle, muted);
            }
            y += 1;
        }
        for (y, line) in (area.y..).zip(&self.lines) {
            put_right_text(
                buffer,
                area,
                y,
                &line.right,
                Style::default().fg(palette.subtext0),
            );
        }
        let reset = self.reset.as_ref()?;
        put_text(buffer, area.x, y, area.width, SOURCE, muted);
        put_text(
            buffer,
            area.x,
            y + 1,
            area.width,
            &truncate_end(reset, usize::from(area.width)),
            Style::default().fg(palette.accent),
        );
        Some((
            Rect::new(area.x, y, display_width(SOURCE), 1),
            CODEX_RESETS_URL,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::endpoint::ClientEndpointId;
    use crate::shell::tests::{frame_rows, state_with_remote};
    use shepr_protocol::usage::{Provider, Reading};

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

    fn failed(provider: Provider, health: Health) -> Reading {
        Reading {
            provider,
            identity: None,
            health,
            observed_at: None,
            minute: 10,
            windows: vec![],
        }
    }

    /// Each row as `left|middle|right`.
    fn planned(hosts: &[(&str, &[Reading])], width: u16, budget: usize) -> Vec<String> {
        plan(&merge(hosts.iter().copied()), width, budget)
            .iter()
            .map(|l| format!("{}|{}|{}", l.left, l.middle, l.right))
            .collect()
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
    fn machines_without_figures_stay_out_and_a_broken_login_names_its_provider() {
        let quiet = [
            Health::Missing,
            Health::InstallAgy,
            Health::NoReplySource,
            Health::AwaitingReply,
            Health::ApiKey,
            Health::MissingProfileScope,
            Health::Pending,
        ]
        .map(|health| failed(Provider::Claude, health));
        assert!(planned(&[("dm6", &quiet)], 24, 20).is_empty());

        let shared = sample(3, 500);
        let mut expired = sample(3, 400);
        expired.health = Health::Expired;
        let helper = failed(Provider::Claude, Health::ClaudeHelperFailed);
        assert_eq!(
            planned(
                &[
                    ("bygg", std::slice::from_ref(&shared)),
                    ("speilegg", &[expired, helper]),
                ],
                21,
                20,
            ),
            [
                "Codex||",
                "81%||2h",
                "Cl speilegg: sign in||",
                "Co speilegg: sign in||",
            ]
        );
    }

    #[test]
    fn figures_need_a_current_reading_and_an_unexpired_window() {
        let mut r = sample(1, 500);
        r.windows[0].remaining_percent = Some(0);
        assert_eq!(
            planned(&[("a", &[r.clone()])], 24, 9),
            ["Codex||", "0%||2h"]
        );
        r.minute = 101;
        assert_eq!(planned(&[("a", &[r.clone()])], 24, 9)[1], "0%||29m");
        r.minute = 130;
        assert_eq!(planned(&[("a", &[r.clone()])], 24, 9)[1], "?||due");
        // A stale reading keeps its windows on the wire.
        r.minute = 10;
        r.health = Health::Stale;
        assert_eq!(
            planned(&[("a", &[r.clone()])], 24, 9)[1],
            "stale - awaiting update||"
        );
        // A failure that outranks another machine's current figures lends it none.
        r.health = Health::Expired;
        assert_eq!(
            planned(&[("a", &[r]), ("b", &[sample(1, 400)])], 24, 9),
            ["Codex||", "updating||", "Codex a: sign in||"]
        );
    }

    #[test]
    fn several_windows_are_told_apart_and_keep_their_own_reply_ages() {
        let mut r = sample(1, 600);
        r.identity = None;
        r.provider = Provider::Claude;
        r.windows[0].reply_at = Some(60);
        r.windows.push(Window {
            reply_at: Some(600),
            seconds: Some(18000),
            remaining_percent: Some(9),
            ..r.windows[0].clone()
        });
        let rows = planned(&[("a", std::slice::from_ref(&r))], 24, 9);
        assert_eq!(rows, ["Claude||", "81%|week 9m ago|2h", "9%|5h now|2h"]);
        assert_eq!(figure(&r.windows[1], 10, true).tone, Tone::Bad);
        assert_eq!(figure(&r.windows[0], 10, true).tone, Tone::Good);
    }

    #[test]
    fn a_short_sidebar_gives_every_account_a_figure_before_a_second_window() {
        let mut wide = sample(1, 500);
        wide.windows = vec![wide.windows[0].clone(); 4];
        let other = sample(2, 500);
        let broken = [
            wide,
            other,
            failed(Provider::Claude, Health::Expired),
            failed(Provider::Claude, Health::Denied),
        ];
        let hosts = [("a", broken.as_slice())];
        for budget in 0..12 {
            assert!(planned(&hosts, 24, budget).len() <= budget, "{budget}");
        }
        let rows = planned(&hosts, 24, 6);
        assert_eq!(rows.len(), 6);
        assert!(rows[0].ends_with("|+2"), "{rows:?}");
        assert_eq!(rows[5], "fix 2 logins||");
        let rows = planned(&hosts, 24, 3);
        assert_eq!(rows[2], "fix 2 logins||+1");
        assert_eq!(planned(&[("a", &broken[..2])], 24, 3)[2], "+1 accounts||");
    }

    #[test]
    fn a_short_sidebar_prefers_known_figures_to_reasons_and_unknown_windows() {
        let mut checking = sample(1, 500);
        checking.provider = Provider::Claude;
        checking.health = Health::Pending;
        let mut codex = sample(2, 500);
        codex.windows.push(codex.windows[0].clone());
        codex.windows[0].remaining_percent = None;
        assert_eq!(
            planned(&[("a", &[checking, codex])], 24, 3),
            ["Codex||+1", "81%|week|2h", "+1 accounts||"]
        );
    }

    #[test]
    fn codex_reset_has_one_source_link_and_leaves_account_limits_alone() {
        let (mut state, remote) = state_with_remote();
        let reset = CodexReset {
            banked: false,
            minutes: Some(90),
        };
        let figure = |rows: &[String]| rows.iter().any(|r| r.contains("81%") && r.contains(" 2h"));
        state.edit_endpoint_snapshot(&remote, |s| {
            s.usage = vec![sample(3, 500)];
            s.codex_reset = Some(reset);
        });
        let frame = state.compose(120, 40).expect("frame");
        let rows = frame_rows(&frame);
        assert!(figure(&rows), "{rows:?}");
        let rows = rows.join("\n");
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
        let rows = frame_rows(&frame);
        assert!(!rows.join("\n").contains(SOURCE));
        assert!(figure(&rows));
        state.edit_endpoint_snapshot(&remote, |s| s.codex_reset = Some(reset));
        state.mark_endpoint_disconnected(&remote);
        let frame = state.compose(120, 40).expect("disconnected");
        assert!(!frame_rows(&frame).join("\n").contains(SOURCE));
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
        assert_eq!(rows.matches("81%").count(), 3, "{rows}");
    }
}
