//! The build queue: each host's global brokkr lock, in a column to the right of
//! the whole Lua layout. The layout gets the width that is left.
use crate::{
    Desktop,
    limits::BUILD_TICK,
    sidebar::{Hint, Machine, line, muted, title},
};
use gpui::{Context, Div, FontWeight, Pixels, div, prelude::*, px, rgb};
use shepr_protocol::builds::{Build, Builds};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) struct Panel {
    pub open: bool,
    /// The host picked last. The first host stands in until then.
    host: Option<String>,
    scroll: gpui::ScrollHandle,
    tick: Option<gpui::Task<()>>,
}

impl Panel {
    pub(super) fn new(open: bool) -> Self {
        Self {
            open,
            host: None,
            scroll: Default::default(),
            tick: None,
        }
    }

    /// What it takes from a window `available` wide.
    pub(super) fn width(&self, available: Pixels, settings: &crate::settings::Settings) -> Pixels {
        if self.open {
            settings.ui(300.).min(available * 0.45).floor()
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
        (0, m, s) => format!("{m}m {s:02}s"),
        (h, m, _) => format!("{h}h {m:02}m"),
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

impl Desktop {
    pub(super) fn toggle_builds(&mut self, cx: &mut Context<'_, Self>) {
        self.builds.open = !self.builds.open;
        self.settings.save_flag("builds", self.builds.open);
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
        let shown = nav
            .machines
            .iter()
            .find(|m| Some(&m.label) == self.builds.host.as_ref())
            .or(nav.machines.first());
        // Only running clocks need a frame of their own.
        if self.builds.tick.is_none() && shown.is_some_and(|m| m.online() && jobs(&m.builds) > 0) {
            self.builds.tick = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(BUILD_TICK).await;
                let _gone = this.update(cx, |d, cx| {
                    d.builds.tick = None;
                    cx.notify();
                });
            }));
        }
        let style = self.layout.style;
        let mut tabs = div().flex_none().flex().flex_wrap().gap_1().px_2().pb_2();
        for m in &nav.machines {
            let selected = shown.is_some_and(|s| s.label == m.label);
            let label = m.label.clone();
            let count = if m.online() { jobs(&m.builds) } else { 0 };
            let text = if count > 0 {
                format!("{label} {count}")
            } else {
                label.clone()
            };
            tabs = tabs.child(
                div()
                    .id(gpui::SharedString::from(format!("builds-{label}")))
                    .role(gpui::Role::Tab)
                    .aria_label(format!("Builds on {label}"))
                    .aria_selected(selected)
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(style.hover)))
                    .when(selected, |d| d.bg(rgb(style.selected)))
                    .when(!selected, |d| d.text_color(rgb(style.muted)))
                    .child(text)
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.builds.host = Some(label.clone());
                        d.builds.scroll = Default::default();
                        cx.notify();
                    })),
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
            .border_color(rgb(0x34404e))
            .font_family(self.settings.body())
            .text_color(rgb(style.text))
            .text_size(px(style.font.into()))
            .child(
                line()
                    .flex_none()
                    .px_3()
                    .py_2()
                    .font_weight(FontWeight::BOLD)
                    .font_family(self.settings.title())
                    .child(title("Builds".into()))
                    .child(
                        muted(style)
                            .id("hide-builds")
                            .role(gpui::Role::Button)
                            .aria_label("Hide builds")
                            .flex_none()
                            .cursor_pointer()
                            .hover(|d| d.text_color(rgb(style.text)))
                            .child("Hide")
                            .on_click(cx.listener(|d, _, _, cx| d.toggle_builds(cx))),
                    ),
            )
            .child(tabs)
            .child(
                div()
                    .id("build-queue")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.builds.scroll)
                    .px_3()
                    .pb_3()
                    .children(shown.map(|m| self.queue(m))),
            );
        div()
            .size_full()
            .flex()
            .child(div().flex_none().relative().w(left).h_full().child(content))
            .child(panel)
    }

    fn queue(&self, machine: &Machine) -> Div {
        let style = self.layout.style;
        let note = |text: &'static str| div().child(muted(style).child(text));
        if !machine.online() {
            return note("Offline");
        }
        let (holder, waiting, more) = match &machine.builds {
            Builds::Unknown => return note("brokkr has not reported its lock."),
            Builds::Missing => return note("brokkr is not installed on this host."),
            Builds::Queue {
                holder,
                waiting,
                more,
            } => (holder, waiting, *more),
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|t| u64::try_from(t.as_millis()).ok())
            .unwrap_or_default();
        let heading = |text: String| {
            muted(style)
                .pt_2()
                .pb_1()
                .font_weight(FontWeight::BOLD)
                .child(text)
        };
        let row = |index: usize, build: &Build| {
            let hint = format!("brokkr {}\n{}", build.args, build.root);
            div()
                .id(index)
                .py_1()
                .child(
                    line().child(title(name(build))).child(
                        muted(style)
                            .flex_none()
                            .child(elapsed(build.since_unix_ms, now)),
                    ),
                )
                .child(muted(style).truncate().child(build.args.clone()))
                .when(!self.popup_open(), |d| {
                    d.tooltip(move |_, cx| cx.new(|_| Hint(hint.clone())).into())
                })
        };
        let mut list = div().child(heading("RUNNING".into()));
        list = match holder {
            Some(build) => list.child(row(0, build)),
            None => list.child(muted(style).child("Nothing")),
        };
        if waiting.is_empty() {
            return list;
        }
        list = list.child(heading(format!(
            "WAITING    {}",
            waiting.len() + more as usize
        )));
        for (index, build) in waiting.iter().enumerate() {
            list = list.child(row(index + 1, build));
        }
        list.when(more > 0, |d| {
            d.child(muted(style).child(format!("{more} more")))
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
            (Some(0), 185_000, "3m 05s"),
            (Some(0), 7_380_000, "2h 03m"),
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
