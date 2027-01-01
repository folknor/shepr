//! The build queue: each host's global brokkr lock, in a column to the right of
//! the whole Lua layout. The layout gets the width that is left. Machines with
//! work come first and the others share a line, so nothing hides behind a tab.
use crate::{
    Desktop,
    chrome::{self, Icon},
    limits::BUILD_TICK,
    preferences::Key,
    sidebar::{Hint, Machine, dot, line, muted, title},
};
use gpui::{Context, Div, FontWeight, Pixels, div, prelude::*, px, rgb};
use shepr_protocol::{
    AgentStatus,
    builds::{Build, Builds},
};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) struct Panel {
    pub open: bool,
    scroll: gpui::ScrollHandle,
    tick: Option<gpui::Task<()>>,
}

impl Panel {
    pub(super) fn new(open: bool) -> Self {
        Self {
            open,
            scroll: Default::default(),
            tick: None,
        }
    }

    /// What it takes from a window `available` wide.
    pub(super) fn width(&self, available: Pixels, settings: &crate::settings::Settings) -> Pixels {
        if self.open {
            settings.ui(320.).min(available * 0.45).floor()
        } else {
            px(0.)
        }
    }
}

/// How long ago `since` was. Hosts' clocks can differ, so never negative.
fn elapsed(since: Option<u64>, now: u64) -> String {
    let Some(since) = since else {
        return String::new();
    };
    let seconds = now.saturating_sub(since) / 1000;
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m {s}s"),
        (h, m, _) => format!("{h}h {m}m"),
    }
}

/// The project, and its checkout where that has another name.
fn name(build: &Build) -> String {
    let folder = build.root.rsplit('/').next().unwrap_or_default();
    match &build.project {
        Some(project) if folder.is_empty() || folder == project => project.clone(),
        Some(project) => format!("{project} · {folder}"),
        None if folder.is_empty() => "Unknown".into(),
        None => folder.into(),
    }
}

/// Everything on a host that holds or waits for its lock.
fn jobs(builds: &Builds) -> usize {
    match builds {
        Builds::Queue {
            holder,
            waiting,
            more,
        } => usize::from(holder.is_some()) + waiting.len() + *more as usize,
        Builds::Unknown | Builds::Missing => 0,
    }
}

fn busy(machine: &Machine) -> bool {
    machine.online() && jobs(&machine.builds) > 0
}

/// Why a machine has nothing to show.
fn quiet(machine: &Machine) -> &'static str {
    match &machine.builds {
        _ if !machine.online() => "Offline",
        Builds::Queue { .. } => "Idle",
        Builds::Unknown => "No answer from brokkr",
        Builds::Missing => "No brokkr",
    }
}

impl Desktop {
    pub(super) fn toggle_builds(&mut self, cx: &mut Context<'_, Self>) {
        // Behind Settings the column is out of sight, so this brings it forward.
        self.builds.open = self.settings.open || !self.builds.open;
        self.close_settings(cx);
        self.settings
            .writer
            .save(Key::Builds, self.builds.open.to_string());
        cx.notify();
    }

    /// Puts the panel beside `content`, which is `left` wide.
    pub(super) fn with_builds(
        &mut self,
        content: Div,
        (left, width): (Pixels, Pixels),
        cx: &mut Context<'_, Self>,
    ) -> Div {
        if width <= px(0.) {
            return content;
        }
        let nav = std::sync::Arc::clone(&self.display.nav);
        // Only running clocks need a frame of their own.
        if self.builds.tick.is_none() && nav.machines.iter().any(busy) {
            self.builds.tick = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(BUILD_TICK).await;
                let _gone = this.update(cx, |d, cx| {
                    d.builds.tick = None;
                    cx.notify();
                });
            }));
        }
        let style = self.layout.style;
        let close = chrome::icon_button(
            &self.settings,
            style,
            Icon::Close,
            "Hide builds",
            &self.shortcut_label(shepr_config::WindowKey::Builds),
            false,
        )
        .on_click(cx.listener(|d, _, _, cx| d.toggle_builds(cx)));
        let mut list = div()
            .id("build-queue")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.builds.scroll)
            .px(px(chrome::INSET))
            .pb(px(chrome::INSET))
            .line_height(px(f32::from(style.font.max(style.small)) + 4.));
        for m in nav.machines.iter().filter(|m| busy(m)) {
            list = list.child(self.queue(m));
        }
        for m in nav.machines.iter().filter(|m| !busy(m)) {
            list = list.child(
                chrome::figures(muted(style))
                    .flex()
                    .justify_between()
                    .pl(px(chrome::PAD + 16.))
                    .pr(px(chrome::PAD))
                    .py(px(3.))
                    .child(m.label.clone())
                    .child(quiet(m)),
            );
        }
        let panel = div()
            .flex_none()
            .w(width)
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(style.chrome))
            .border_l_1()
            .border_color(rgb(chrome::EDGE))
            .font_family(self.settings.body())
            .text_color(rgb(style.text))
            .text_size(px(style.font.into()))
            .child(chrome::header(&self.settings, "Builds".into(), None, close))
            .child(list);
        div()
            .size_full()
            .flex()
            .child(div().flex_none().relative().w(left).h_full().child(content))
            .child(panel)
    }

    /// A machine in its hue, then what runs there and what waits, in order.
    fn queue(&self, machine: &Machine) -> gpui::Stateful<Div> {
        let style = self.layout.style;
        // Its rows are numbered from zero again, so they need a scope of their own.
        let root = div().id(gpui::SharedString::from(format!("queue-{}", machine.label)));
        let Builds::Queue {
            holder,
            waiting,
            more,
        } = &machine.builds
        else {
            return root;
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|t| u64::try_from(t.as_millis()).ok())
            .unwrap_or_default();
        let row = |index: usize, build: &Build| {
            let hint = format!("brokkr {}\n{}", build.args, build.root);
            // A waiting job has its place in the queue where a running one has
            // its dot. A ring would say idle, as it does for an agent.
            let place = if index == 0 {
                dot(style, AgentStatus::Working)
            } else {
                chrome::figures(muted(style))
                    .flex_none()
                    .w(px(8.))
                    // Two digits grow into the margin, not towards the name.
                    .when(index > 9, |d| d.w(px(16.)).ml(px(-8.)).text_right())
                    .child(index.to_string())
            };
            div()
                .id(index)
                .px(px(chrome::PAD))
                .py(px(style.padding.into()))
                .child(
                    line().child(place).child(title(name(build))).child(
                        chrome::figures(muted(style))
                            .flex_none()
                            .child(elapsed(build.since_unix_ms, now)),
                    ),
                )
                .child(
                    line().pl(px(16.)).child(
                        muted(style)
                            .flex_1()
                            .min_w_0()
                            .font_family(self.settings.terminal().family.clone())
                            .line_clamp(2)
                            .text_ellipsis()
                            .child(build.args.clone()),
                    ),
                )
                .when(!self.popup_open(), |d| {
                    d.tooltip(move |_, cx| cx.new(|_| Hint(hint.clone())).into())
                })
        };
        let (text, ground) = machine
            .hue()
            .unwrap_or((rgb(style.text), rgb(chrome::NEUTRAL)));
        let count = match waiting.len() + *more as usize {
            0 => String::new(),
            n => format!("{n} waiting"),
        };
        root.pb(px(8.))
            .child(
                line()
                    .id("machine")
                    .role(gpui::Role::Label)
                    .aria_label(format!("Builds on {}", machine.label))
                    .pl(px(chrome::PAD + 16.))
                    .pr(px(chrome::PAD))
                    .py(px(style.padding.into()))
                    .rounded_md()
                    .bg(ground)
                    .child(
                        title(machine.label.clone())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(text),
                    )
                    .child(chrome::figures(muted(style)).flex_none().child(count)),
            )
            .children(holder.iter().map(|build| row(0, build)))
            .children(
                waiting
                    .iter()
                    .enumerate()
                    .map(|(i, build)| row(i + 1, build)),
            )
            .when(*more > 0, |d| {
                d.child(
                    muted(style)
                        .px(px(chrome::PAD))
                        .pl(px(chrome::PAD + 16.))
                        .child(format!("{more} more")),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_time_never_goes_negative() {
        for (since, now, shown) in [
            (Some(5_000), 1_000, "0s"),
            (Some(0), 59_999, "59s"),
            (Some(0), 185_000, "3m 5s"),
            (Some(0), 7_380_000, "2h 3m"),
            (None, 1_000, ""),
        ] {
            assert_eq!(elapsed(since, now), shown);
        }
    }

    #[test]
    fn a_checkout_is_named_only_where_it_differs() {
        for (project, root, shown) in [
            (Some("shepr"), "/home/me/Programs/shepr", "shepr"),
            (
                Some("straumr"),
                "/x/straumr-ec.TJ",
                "straumr · straumr-ec.TJ",
            ),
            (Some("shepr"), "", "shepr"),
            (None, "/x/scratch", "scratch"),
            (None, "", "Unknown"),
        ] {
            let build = Build {
                project: project.map(str::to_owned),
                args: String::new(),
                root: root.into(),
                since_unix_ms: None,
            };
            assert_eq!(name(&build), shown);
        }
    }
}
