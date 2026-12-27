//! Account membership and sample selection belong to WindowSession. Use the
//! reporting server's clock so a skewed desktop cannot revive a spent budget.
use crate::{
    Desktop,
    sidebar::{line, muted, title},
};
use gpui::{Div, FontWeight, div, prelude::*, px, relative, rgb};
use shepr_client::usage::{Account, remaining_minutes, reply_age, scope_label};
use shepr_layout::Style;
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

fn limit(window: &Window, minute: u64) -> (String, Option<u8>, String) {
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

pub(super) fn master_accounts(accounts: &[Account]) -> Vec<shepr_api::schema::master::Account> {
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
fn urgent(h: Health) -> bool {
    matches!(
        h,
        Health::Expired
            | Health::Rejected
            | Health::Denied
            | Health::LoggedOut
            | Health::ClaudeHelperFailed
            | Health::Unreadable
            | Health::InvalidFile
    )
}

fn notice(a: &Account) -> Option<(&'static str, bool)> {
    let health = a
        .hosts
        .iter()
        .map(|(_, h)| *h)
        .find(|h| urgent(*h))
        .unwrap_or(a.reading.health);
    let label = match health {
        Health::Expired => "! Expired",
        Health::Rejected => "! Rejected",
        Health::Denied => "! Denied",
        Health::ClaudeHelperFailed => "! Helper",
        Health::InvalidFile | Health::Unreadable | Health::LoggedOut => "! Login",
        Health::Missing => "Sign in",
        Health::Pending => "Checking",
        Health::AwaitingReply => "After Master reply",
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
            return "This login does not report limits by itself. Figures appear when shepr sees them in the next Claude reply to Master.".into();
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

fn details(a: &Account, style: Style) -> Div {
    let sample = &a.reading;
    let mut body = div()
        .py_2()
        .border_t_1()
        .border_color(rgb(0x34404e))
        .child(div().font_weight(FontWeight::BOLD).child(a.label.clone()));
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
        body = body.child(muted(style).text_right().child("LEFT    RESET"));
    }
    for w in &sample.windows {
        let (name, left, reset) = limit(w, sample.minute);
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

fn summary(a: &Account, style: Style) -> Div {
    let mut body = div()
        .py(px(3.))
        .border_t_1()
        .border_color(rgb(0x34404e))
        .child(
            line()
                .flex_wrap()
                .justify_between()
                .gap_y_0()
                .child(
                    div()
                        .flex_none()
                        .max_w_full()
                        .text_size(px(style.small.into()))
                        .font_weight(FontWeight::BOLD)
                        .overflow_hidden()
                        .child(a.label.clone()),
                )
                .when_some(notice(a), |d, (label, alert)| {
                    d.child(
                        muted(style)
                            .flex_none()
                            .when(alert, |d| {
                                d.text_color(rgb(style.blocked))
                                    .font_weight(FontWeight::BOLD)
                            })
                            .child(label),
                    )
                }),
        );
    if a.reading.health == Health::Current && !a.reading.windows.is_empty() {
        let mut budgets = div().flex().flex_wrap().gap_x(px(10.));
        for w in &a.reading.windows {
            let (name, left, _) = limit(w, a.reading.minute);
            let color = match left {
                Some(0..=10) => style.blocked,
                Some(_) => style.idle,
                None => style.muted,
            };
            budgets = budgets.child(
                muted(style)
                    .flex_none()
                    .child(format!("{name} "))
                    .child(
                        div()
                            .text_color(rgb(color))
                            .child(left.map_or_else(|| "?".into(), |v| format!("{v}%"))),
                    )
                    .when_some(reply_age(w, a.reading.minute), |d, age| {
                        d.child(format!(" {age}"))
                    })
                    .flex(),
            );
        }
        body = body.child(budgets);
    }
    body
}

// Verified accounts survive label, host and sample changes. Without an
// identity even two logins on the same host can trade places, so keep
// those cards only while the account snapshot is unchanged.
pub(super) fn relocate(index: usize, old: &[Account], new: &[Account]) -> Option<usize> {
    let reading = &old.get(index)?.reading;
    let Some(identity) = reading.identity else {
        return (old == new).then_some(index);
    };
    new.iter().position(|a| {
        a.reading.provider == reading.provider && a.reading.identity == Some(identity)
    })
}

pub(super) fn usage(
    shortcut: String,
    accounts: &std::sync::Arc<Vec<Account>>,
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
        .px(px(9.))
        .py(px(3.))
        .text_size(px(style.font.into()))
        .line_height(px(f32::from(style.font.max(style.small)) + 4.))
        .when(!style.strip, |d| {
            d.child(
                muted(style)
                    .flex()
                    .flex_wrap()
                    .gap_x_1()
                    .justify_between()
                    .child("LIMITS LEFT")
                    .child(shortcut),
            )
        })
        .children(accounts.iter().enumerate().map(|(i, a)| {
            let shown = std::sync::Arc::clone(accounts);
            summary(a, style)
                .when(style.strip, |d| {
                    d.flex_none().w(px(f32::from(style.font) * 17.))
                })
                .id(("account", i))
                .role(gpui::Role::Button)
                .aria_label(a.label.clone())
                .cursor_pointer()
                .hover(move |d| d.bg(rgb(style.hover)))
                .on_click(cx.listener(move |d, _, _, cx| {
                    if let Some(index) = relocate(i, &shown, &d.display.accounts) {
                        d.open_usage(index, cx);
                    }
                }))
        }))
}

impl Desktop {
    pub(super) fn open_usage(&mut self, i: usize, cx: &mut gpui::Context<'_, Self>) {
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
                    .child(details(account, style)),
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

    #[test]
    fn open_card_follows_provider_and_identity_or_closes() {
        use shepr_protocol::usage::{Provider, Reading};
        let mut a = Account {
            label: "Claude".into(),
            hosts: vec![("one".into(), Health::Current)],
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
        a.hosts.clear();
        assert_eq!(relocate(0, &pending, &[a]), None);
    }

    #[test]
    fn account_notice_distinguishes_login_failure_from_waiting_for_reply() {
        use shepr_protocol::usage::{Provider, Reading};
        let mut a = Account {
            label: "Claude".into(),
            hosts: vec![("one".into(), Health::AwaitingReply)],
            reading: Reading {
                provider: Provider::Claude,
                identity: None,
                health: Health::AwaitingReply,
                minute: 0,
                observed_at: None,
                windows: vec![],
            },
        };
        assert_eq!(notice(&a), Some(("After Master reply", false)));
        assert!(explanation(Health::AwaitingReply).contains("next Claude reply"));
        a.reading.health = Health::Current;
        a.hosts.push(("two".into(), Health::Current));
        assert_eq!(notice(&a), Some(("No limits", false)));
        a.reading.windows.push(Window {
            reply_at: None,
            scope: shepr_protocol::usage::Scope::Main,
            seconds: Some(18000),
            remaining_percent: Some(0),
            reset_at: None,
        });
        assert_eq!(notice(&a), Some(("Check host", false)));
        a.hosts[0].1 = Health::Expired;
        assert_eq!(notice(&a), Some(("! Expired", true)));
    }

    #[test]
    fn scoped_budget_expires_without_claiming_a_refill() {
        let w = Window {
            reply_at: None,
            scope: shepr_protocol::usage::Scope::Sonnet,
            seconds: Some(604800),
            remaining_percent: Some(0),
            reset_at: Some(90000),
        };
        assert_eq!(limit(&w, 59), ("Sonnet 7d".into(), Some(0), "1d 0h".into()));
        assert_eq!(limit(&w, 1440).2, "1h 0m");
        assert_eq!(limit(&w, 1499).2, "1m");
        assert_eq!(limit(&w, 1500).1, None);
    }
}
#[cfg(test)]
mod master_tests {
    use super::*;
    use shepr_protocol::usage::{Provider, Reading, Scope};

    #[test]
    fn master_receives_the_sidebar_name_and_each_window_clock_without_identities() {
        let mut a = Account {
            label: "Claude desk ash".into(),
            hosts: vec![
                ("desk".into(), Health::Current),
                ("remote".into(), Health::LoggedOut),
            ],
            reading: Reading {
                provider: Provider::Claude,
                identity: Some([123; 32]),
                health: Health::Current,
                observed_at: Some(60),
                minute: 10,
                windows: vec![Window {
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
        assert_eq!(item.hosts, a.hosts);
        assert_eq!(item.windows[0].left, Some(8));
        assert_eq!(item.windows[0].age_minutes, Some(5));
        assert_eq!(item.windows[0].reset_minutes, Some(1));
        a.reading.minute = 11;
        assert_eq!(master_accounts(&[a])[0].windows[0].left, None);
    }
}
