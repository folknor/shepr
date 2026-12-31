//! Account membership and sample selection belong to WindowSession. Use the
//! reporting server's clock so a skewed desktop cannot revive a spent budget.
use crate::{
    Desktop, chrome,
    sidebar::{dot, line, muted, title},
};
use gpui::{Div, FontWeight, div, prelude::*, px, relative, rgb};
pub(super) use shepr_client::usage::master_accounts;
use shepr_client::usage::{
    Account, CODEX_RESETS_URL, Standing, limit, login_problem, reply_age, reset_notice,
};
use shepr_layout::Style;
use shepr_protocol::{
    AgentStatus,
    usage::{CodexReset, Health, Provider},
};

fn urgent(h: Health) -> bool {
    login_problem(h).is_some()
}

fn notice(a: &Account) -> Option<(&'static str, bool)> {
    let health = a
        .hosts
        .iter()
        .map(|(_, h)| *h)
        .find(|h| urgent(*h))
        .unwrap_or(a.reading.health);
    let label = match health {
        Health::Expired => "Expired",
        Health::Rejected => "Rejected",
        Health::Denied => "Denied",
        Health::ClaudeHelperFailed => "Helper failed",
        Health::InvalidFile | Health::Unreadable | Health::LoggedOut | Health::Missing => {
            "Signed out"
        }
        Health::Pending => "Checking",
        Health::AwaitingReply => "Awaiting limits",
        Health::Current if a.reading.missing_percent_reason().is_some() => "No limits",
        Health::Current if a.hosts.iter().any(|(_, h)| *h != Health::Current) => "Check host",
        Health::Current => return None,
        _ => "No limits",
    };
    Some((label, urgent(health)))
}

fn explanation(health: Health) -> String {
    let advice = match health {
        Health::AwaitingReply => {
            return "This login does not report limits by itself. Figures appear when shepr sees them in a matching Claude pane or Master reply.".into();
        }
        Health::MissingProfileScope => "Use a login with user:profile for limits.",
        Health::ClaudeHelperFailed => {
            "Check the hrafnar token command on this host before launching Claude."
        }
        Health::InvalidFile | Health::Unreadable | Health::Unsupported => {
            "Check the login file and sign in with the provider CLI."
        }
        Health::ApiKey => "Use a subscription login for limits.",
        _ => return health.message(),
    };
    format!("{}. {advice}", health.message())
}

fn reset_banner(reset: CodexReset, style: Style, id: &'static str) -> impl IntoElement {
    let (title, when) = reset_notice(reset);
    div()
        .id(id)
        .flex_none()
        .py(px(4.))
        .role(gpui::Role::Link)
        .aria_label(format!("{title} {when} from Codex Resets"))
        .cursor_pointer()
        .hover(move |d| d.bg(rgb(style.hover)))
        .child(
            line()
                .flex_wrap()
                .justify_between()
                .gap_y_0()
                .child(div().font_weight(FontWeight::BOLD).child(title))
                .child(div().text_color(rgb(style.working)).child(when)),
        )
        .child(muted(style).underline().child("codex-resets.com"))
        .on_click(|_, _, cx| cx.open_url(CODEX_RESETS_URL))
}

fn details(a: &Account, style: Style, reset: Option<CodexReset>) -> Div {
    let sample = &a.reading;
    let mut body = div()
        .py_2()
        .border_t_1()
        .border_color(rgb(0x34404e))
        .child(div().font_weight(FontWeight::BOLD).child(a.label.clone()))
        .when_some(
            reset.filter(|_| sample.provider == Provider::Codex),
            |d, reset| d.child(reset_banner(reset, style, "codex-reset-detail")),
        );
    for (host, health) in &a.hosts {
        body = body.child(
            div()
                .when(urgent(*health), |d| d.text_color(rgb(style.blocked)))
                .child(if *health == Health::Current {
                    host.clone()
                } else {
                    format!("{host}  {}", explanation(*health))
                }),
        );
    }
    if sample.health != Health::Current {
        return body;
    }
    if let Some(reason) = sample.missing_percent_reason() {
        body = body.child(muted(style).child(reason));
    }
    if !sample.windows.is_empty() {
        body = body.child(muted(style).text_right().child("Left    Resets in"));
    }
    for (index, w) in sample.windows.iter().enumerate() {
        let shepr_client::usage::Limit { name, left, reset } = limit(sample, index);
        let color = if left.is_some_and(|p| p <= 10) {
            style.blocked
        } else {
            style.idle
        };
        body = body
            .child(
                line()
                    .child(div().flex_1().child(name))
                    .when_some(reply_age(w, sample.minute), |d, age| {
                        d.child(muted(style).mr_2().child(format!("seen {age}")))
                    })
                    .child(
                        div()
                            .text_color(rgb(color))
                            .child(left.map_or_else(|| "?".into(), |p| format!("{p}%"))),
                    )
                    .child(
                        muted(style)
                            .flex_none()
                            .w(px(55. * f32::from(style.small) / 12.))
                            .text_right()
                            .child(reset),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(2.))
                    .bg(rgb(0x34404e))
                    .when_some(left, |bar, p| {
                        bar.child(
                            div()
                                .h_full()
                                .w(relative(f32::from(p.min(100)) / 100.))
                                .bg(rgb(color)),
                        )
                    }),
            );
    }
    body
}

/// Days once hours stop meaning much.
fn until(minutes: Option<u64>) -> String {
    match minutes {
        None => "-".into(),
        Some(0) => "due".into(),
        Some(m) if m >= 2880 => format!("{}d {}h", m / 1440, m / 60 % 24),
        Some(m) if m >= 60 => format!("{}h", m / 60),
        Some(m) => format!("{m}m"),
    }
}

/// Every limit of an account, for the tooltip of its one line.
fn every_limit(a: &Account) -> String {
    let mut lines = vec![a.compact_label()];
    if let Standing::Figures(figures) = a.standing() {
        for f in figures {
            let left = f.left.map_or_else(|| "?".into(), |v| format!("{v}%"));
            let mut text = format!("{} {left} left, resets in {}", f.tag, until(f.minutes));
            if let Some(age) = f.age {
                text.push_str(&format!(", seen {age}"));
            }
            lines.push(text.trim().to_owned());
        }
    }
    lines.join("\n")
}

/// One line in the columns of the sidebar: name, percent left, time to reset.
fn columns(style: Style, alert: bool, name: String, left: Div, right: Div) -> Div {
    let small = f32::from(style.small);
    line()
        .px(px(chrome::PAD))
        .py(px(1.))
        .rounded_md()
        .text_size(px(small))
        .line_height(px(small + 6.))
        .child(if alert {
            dot(style, AgentStatus::Blocked)
        } else {
            div().flex_none().size(px(8.))
        })
        .child(title(name))
        .child(chrome::figures(left).flex_none())
        .child(
            chrome::figures(right)
                .flex_none()
                .min_w(px(small * 3.7))
                .text_right(),
        )
}

/// The limit closest to running out stands for the account. The card has all.
fn summary(a: &Account, style: Style) -> Div {
    let notice = notice(a);
    let alert = notice.is_some_and(|(_, alert)| alert);
    let tightest = match a.standing() {
        Standing::Figures(figures) => figures
            .into_iter()
            .min_by_key(|f| f.left.unwrap_or(u8::MAX)),
        _ => None,
    };
    let (mut left, mut right) = (div(), div().text_color(rgb(style.muted)));
    if let Some(f) = tightest {
        left = left
            .when(f.low(), |d| d.text_color(rgb(style.blocked)))
            .child(f.left.map_or_else(|| "?".into(), |v| format!("{v}%")));
        right = right.child(until(f.minutes));
    }
    if let Some((label, alert)) = notice {
        right = div()
            .text_color(rgb(if alert { style.blocked } else { style.muted }))
            .child(label);
    }
    columns(style, alert, a.compact_label(), left, right)
}

/// How many lines the sidebar needs.
pub(super) fn rows(accounts: &[Account], reset: Option<CodexReset>) -> usize {
    usize::from(reset.is_some()) + accounts.iter().filter(|a| a.listed()).count()
}

/// Whether the sidebar has anything to say. The details card opens on the full list even
/// when it has not.
pub(super) fn shown(accounts: &[Account], reset: Option<CodexReset>) -> bool {
    rows(accounts, reset) > 0
}

// Verified accounts survive label, host and sample changes. Without an
// identity, require a unique unidentified row on the same host in both
// snapshots. Do not compare the figures: a Claude login known only from
// replies gets new ones with every Master reply, and the card would close
// while the owner reads it. If the machine changes logins meanwhile, the card
// goes on with the new one. It names only a provider and a machine, so it
// still says what is true.
pub(super) fn relocate(index: usize, old: &[Account], new: &[Account]) -> Option<usize> {
    let account = old.get(index)?;
    let reading = &account.reading;
    let Some(identity) = reading.identity else {
        if old == new {
            return Some(index);
        }
        let [(host, _)] = account.hosts.as_slice() else {
            return None;
        };
        let unique = |rows: &[Account]| {
            let mut matches = rows.iter().enumerate().filter(|(_, row)| {
                row.reading.provider == reading.provider
                    && row.reading.identity.is_none()
                    && row.hosts.iter().any(|(name, _)| name == host)
            });
            let (i, _) = matches.next()?;
            matches.next().is_none().then_some(i)
        };
        unique(old)?;
        return unique(new);
    };
    new.iter().position(|a| {
        a.reading.provider == reading.provider && a.reading.identity == Some(identity)
    })
}

pub(super) fn usage(
    accounts: &std::sync::Arc<Vec<Account>>,
    reset: Option<CodexReset>,
    style: Style,
    scroll: &gpui::ScrollHandle,
    cx: &gpui::Context<'_, Desktop>,
) -> impl IntoElement {
    div()
        .id("usage")
        .w_full()
        .max_h_full()
        .min_h_0()
        .track_scroll(scroll)
        .overflow_y_scroll()
        .when(style.strip, |d| {
            d.flex()
                .overflow_x_scroll()
                .gap(px(f32::from(style.spacing) + 10.))
        })
        .px(px(chrome::INSET))
        .pb(px(chrome::INSET))
        .when(!style.strip, |d| {
            d.child(chrome::section(style, "Limits left", None))
        })
        // It applies to everybody, so it is no account. The card credits the source.
        .when_some(reset, |d, reset| {
            let (name, when) = reset_notice(reset);
            let when = div().text_color(rgb(style.working)).child(when);
            d.child(columns(style, false, name.into(), div(), when).flex_none())
        })
        // Number before filtering: the card and its keys go through every account.
        .children(
            accounts
                .iter()
                .enumerate()
                .filter(|(_, a)| a.listed())
                .map(|(i, a)| {
                    let shown = std::sync::Arc::clone(accounts);
                    let hint = every_limit(a);
                    summary(a, style)
                        .when(style.strip, |d| {
                            d.flex_none().w(px(f32::from(style.font) * 17.))
                        })
                        .id(("account", i))
                        .role(gpui::Role::Button)
                        .aria_label(a.label.clone())
                        .cursor_pointer()
                        .hover(move |d| d.bg(rgb(style.hover)))
                        .tooltip(move |_, cx| cx.new(|_| crate::sidebar::Hint(hint.clone())).into())
                        .on_click(cx.listener(move |d, _, _, cx| {
                            if let Some(index) = relocate(i, &shown, &d.display.accounts) {
                                d.open_usage(index, cx);
                            }
                        }))
                }),
        )
}

impl Desktop {
    pub(super) fn open_usage(&mut self, i: usize, cx: &mut gpui::Context<'_, Self>) {
        self.close_settings(cx);
        self.marked.clear();
        self.pressed = None;
        self.usage_scroll = gpui::ScrollHandle::new();
        self.usage_detail = Some(i);
        cx.notify();
    }

    pub(super) fn usage_panel(&mut self, root: Div, cx: &gpui::Context<'_, Self>) -> Div {
        let Some(index) = self.usage_detail else {
            return root;
        };
        let style = self.layout.style;
        let accounts = &self.display.accounts;
        let Some(account) = accounts.get(index) else {
            self.usage_detail = None;
            return root;
        };
        let keys = self.shortcut_label("limits");
        let close = if keys.is_empty() {
            "Close (Esc)".to_owned()
        } else {
            format!("Close (Esc / {keys})")
        };
        let card = div()
            .w_full()
            .max_w(self.settings.ui(480.).max(self.settings.heading(480.)))
            .max_h(relative(0.9))
            .flex()
            .flex_col()
            .bg(rgb(style.chrome))
            .p_3()
            .rounded_lg()
            .child(
                line()
                    .flex_none()
                    .child(
                        title(format!("Limits left   {}/{}", index + 1, accounts.len()))
                            .font_family(self.settings.title())
                            .text_size(self.settings.chrome_title(style, 14.)),
                    )
                    .child(
                        div()
                            .id("close-usage")
                            .role(gpui::Role::Button)
                            .aria_label(close.clone())
                            .cursor_pointer()
                            .child(close)
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.usage_detail = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .id(("usage-detail", index))
                    .track_scroll(&self.usage_scroll)
                    .overflow_y_scroll()
                    .child(details(account, style, self.display.codex_reset)),
            )
            .child(muted(style).flex_none().child("Up / Down   Switch account"));
        root.child(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(gpui::rgba(0x080e1699))
                .flex()
                .items_center()
                .justify_center()
                .p_2()
                .child(card),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_protocol::usage::Window;

    #[test]
    fn long_waits_are_told_in_days() {
        for (minutes, shown) in [
            (None, "-"),
            (Some(0), "due"),
            (Some(59), "59m"),
            (Some(300), "5h"),
            (Some(2879), "47h"),
            (Some(8250), "5d 17h"),
        ] {
            assert_eq!(until(minutes), shown);
        }
    }

    #[test]
    fn open_card_follows_provider_and_identity_or_closes() {
        use shepr_protocol::usage::{Provider, Reading};
        let mut a = Account {
            label: "Claude".into(),
            hosts: vec![("one".into(), Health::Current)],
            other_samples: vec![],
            reading: Reading {
                provider: Provider::Claude,
                identity: Some([1; 32]),
                health: Health::Current,
                minute: 0,
                observed_at: None,
                windows: vec![],
            },
        };
        let before = [a.clone()];
        let mut other = a.clone();
        other.reading.provider = Provider::Codex;
        a.label = "Claude two".into();
        a.reading.minute += 1;
        assert_eq!(relocate(0, &before, &[other, a.clone()]), Some(1));
        a.reading.identity = Some([2; 32]);
        assert_eq!(relocate(0, &before, &[a.clone()]), None);
        a.reading.identity = None;
        let pending = [a.clone()];
        assert_eq!(relocate(0, &pending, &pending), Some(0));
        a.reading.minute += 1;
        a.label = "Claude".into();
        let mut peer = a.clone();
        peer.hosts[0].0 = "two".into();
        assert_eq!(relocate(0, &pending, &[peer.clone(), a.clone()]), Some(1));
        // A Master reply brings new figures for the same login.
        let mut replied = a.clone();
        replied.hosts[0].1 = Health::AwaitingReply;
        replied.reading.health = Health::AwaitingReply;
        replied.reading.observed_at = Some(60);
        assert_eq!(relocate(0, &pending, &[peer, replied]), Some(1));
        let ambiguous = [a.clone(), a.clone()];
        assert_eq!(relocate(0, &pending, &ambiguous), None);
        assert_eq!(relocate(0, &ambiguous, &pending), None);
        a.hosts.clear();
        assert_eq!(relocate(0, &pending, &[a]), None);
    }

    #[test]
    fn account_notice_distinguishes_login_failure_from_waiting_for_reply() {
        use shepr_protocol::usage::{Provider, Reading};
        let mut a = Account {
            label: "Claude".into(),
            hosts: vec![("one".into(), Health::AwaitingReply)],
            other_samples: vec![],
            reading: Reading {
                provider: Provider::Claude,
                identity: None,
                health: Health::AwaitingReply,
                minute: 0,
                observed_at: None,
                windows: vec![],
            },
        };
        assert_eq!(notice(&a), Some(("Awaiting limits", false)));
        assert!(explanation(Health::AwaitingReply).contains("matching Claude pane"));
        a.reading.health = Health::Current;
        a.hosts.push(("two".into(), Health::Current));
        assert_eq!(notice(&a), Some(("No limits", false)));
        a.reading.windows.push(Window {
            inactive: false,
            reply_at: None,
            scope: shepr_protocol::usage::Scope::Main,
            seconds: Some(18000),
            remaining_percent: Some(0),
            reset_at: None,
        });
        assert_eq!(notice(&a), Some(("Check host", false)));
        a.hosts[0].1 = Health::Expired;
        assert_eq!(notice(&a), Some(("Expired", true)));
    }
}
