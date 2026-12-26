//! Account membership and sample selection belong to WindowSession. Use the
//! reporting server's clock so a skewed desktop cannot revive a spent budget.
use crate::sidebar::{line, muted};
use gpui::{Div, FontWeight, div, prelude::*, px, relative, rgb};
use shepr_layout::Style;
use shepr_protocol::usage::{Account, Health, Provider, Scope, Window};

fn health(value: Health) -> &'static str {
    match value {
        Health::Current => "",
        Health::Pending => "checking",
        Health::Login => "check login",
        Health::Throttled => "rate limited",
        Health::Failed => "unavailable",
        Health::Stale => "stale",
    }
}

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
    let scope = match window.scope {
        Scope::Main => "",
        Scope::Opus => "Opus",
        Scope::Sonnet => "Sonnet",
        Scope::Other => "Other",
    };
    let label = match window.seconds {
        Some(s) => format!("{scope} {}", duration(s)).trim_start().to_owned(),
        None if scope.is_empty() => "Limit".to_owned(),
        None => scope.to_owned(),
    };
    let reset = match window
        .reset_at
        .map(|t| t.div_ceil(60).saturating_sub(minute))
    {
        None => "?".into(),
        Some(0) => return (label, None, "due".into()),
        Some(m) if m >= 1440 => format!("{}d {}h", m / 1440, m / 60 % 24),
        Some(m) if m >= 60 => format!("{}h {}m", m / 60, m % 60),
        Some(m) => format!("{m}m"),
    };
    (label, window.remaining_percent, reset)
}

fn account(a: &Account, style: Style) -> Div {
    let sample = &a.reading;
    let provider = match sample.provider {
        Provider::Claude => "Claude",
        Provider::Codex => "Codex",
    };
    let hosts = a
        .hosts
        .iter()
        .map(|(name, h)| {
            if *h == Health::Current || (a.hosts.len() == 1 && *h == sample.health) {
                name.clone()
            } else {
                format!("{name} ({})", health(*h))
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let mut body = div()
        .py(px(4.))
        .border_t_1()
        .border_color(rgb(0x34404e))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(px(8.))
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .child(format!("{provider} {}", a.label)),
                )
                .child(muted(style).child(hosts)),
        );
    if sample.health != Health::Current {
        return body.child(
            div()
                .text_color(rgb(style.working))
                .child(health(sample.health)),
        );
    }
    if sample.windows.is_empty() {
        return body.child(muted(style).child("No limits reported"));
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
                    .child(
                        div()
                            .text_color(rgb(color))
                            .child(left.map_or_else(|| "?".into(), |p| format!("{p}%"))),
                    )
                    .child(
                        muted(style)
                            .flex_none()
                            .w(px(55.))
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

pub(super) fn usage(
    accounts: &[Account],
    style: Style,
    scroll: &gpui::ScrollHandle,
) -> impl IntoElement {
    div()
        .id("usage")
        .size_full()
        .track_scroll(scroll)
        .overflow_y_scroll()
        .when(style.strip, |d| {
            d.flex()
                .overflow_x_scroll()
                .gap(px(f32::from(style.spacing) + 10.))
        })
        .px(px(14.))
        .py(px(4.))
        .text_size(px(style.font.into()))
        .line_height(px(f32::from(style.font.max(style.small)) + 4.))
        .when(!style.strip, |d| {
            d.child(
                muted(style)
                    .flex()
                    .justify_between()
                    .font_weight(FontWeight::BOLD)
                    .pb(px(4.))
                    .child("USAGE")
                    .child("LEFT    RESET"),
            )
        })
        .children(accounts.iter().map(|a| {
            account(a, style).when(style.strip, |d| {
                d.flex_none().w(px(f32::from(style.font) * 18.))
            })
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_budget_expires_without_claiming_a_refill() {
        let w = Window {
            scope: Scope::Sonnet,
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
