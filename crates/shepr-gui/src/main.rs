//! Desktop entry point. Keep GPUI and its event loop on this side of the client boundary.
mod limits;
mod session;
mod terminal;
use gpui::{
    App, Bounds, Context, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};
use session::{Action, Display};
use shepr_core::geometry::HostGeometry;
use shepr_launch::restart::RestartDecision;
use terminal::Grid;

struct Desktop {
    actions: session::Sender,
    display: Display,
    grid: HostGeometry,
    blink: Option<gpui::Task<()>>,
    phase: u8,
    dismissed_startup: bool,
}

impl Desktop {
    fn new(window: &Window, cx: &mut Context<'_, Self>) -> Self {
        let grid = Grid::new(window).geometry(window.viewport_size());
        let (actions, mut updates, worker) = session::start(grid);
        cx.on_release(move |this, _| {
            let _result = this.actions.send(Action::Close);
            let _result = worker.join();
        })
        .detach();
        let display = updates.borrow_and_update().clone();
        cx.spawn(async move |this, cx| {
            while updates.changed().await.is_ok() {
                let display = updates.borrow_and_update().clone();
                if this
                    .update(cx, |this, cx| {
                        this.display = display;
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            actions,
            display,
            grid,
            blink: None,
            phase: 0,
            dismissed_startup: false,
        }
    }
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let metrics = Grid::new(window);
        let grid = metrics.geometry(window.viewport_size());
        if grid != self.grid {
            self.grid = grid;
            let _result = self.actions.send(Action::Resize(grid));
        }
        let d = &self.display;
        let mut root = div()
            .size_full()
            .bg(rgb(terminal::BACKGROUND))
            .text_color(rgb(0xe5ecf3));
        if let Some(surface) = &d.surface {
            let surface = std::sync::Arc::clone(surface);
            let phase = self.phase;
            if self.blink.is_none() && terminal::blinks(&surface.frame) {
                self.blink = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(limits::BLINK_STEP).await;
                    let _result = this.update(cx, |this, cx| {
                        this.phase = (this.phase + 1) % 4;
                        this.blink = None;
                        cx.notify();
                    });
                }));
            }
            root = root.relative().overflow_hidden().child(
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        metrics.paint(&surface.frame, bounds, phase, window);
                    },
                )
                .size_full(),
            );
        } else {
            root = root
                .flex()
                .flex_col()
                .justify_center()
                .items_center()
                .p_6()
                .gap_3()
                .child(div().text_3xl().child("shepr"));
        }
        let mut messages = div().flex().flex_col().gap_2();
        if d.surface.is_some() {
            messages = messages
                .absolute()
                .top_4()
                .left_4()
                .right_4()
                .p_3()
                .bg(rgb(0x304353));
        }
        if !d.status.is_empty() {
            messages = messages.child(d.status.clone());
        }
        let startup = !self.dismissed_startup && !d.startup.is_empty();
        if startup {
            messages = messages.child(d.startup.clone()).child(
                div()
                    .id("dismiss-startup")
                    .cursor_pointer()
                    .text_color(rgb(0x78d5bd))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dismissed_startup = true;
                        cx.notify();
                    }))
                    .child("Dismiss"),
            );
        }
        if let Some(text) = d.notice.clone() {
            let actions = self.actions.clone();
            messages = messages.child(text.clone());
            window.on_next_frame(move |_, _| {
                let _result = actions.send(Action::Drawn(text));
            });
        }
        if d.notice.is_some() || !d.status.is_empty() || startup {
            root = root.child(messages);
        }
        if let Some(question) = &d.question {
            root = root.child(question.clone());
            let mut row = div().flex().gap_3();
            for (label, decision) in [
                ("Keep running", RestartDecision::Keep),
                ("Restart", RestartDecision::Restart),
            ] {
                let prompt = question.clone();
                row = row.child(
                    div()
                        .id(label)
                        .cursor_pointer()
                        .p_2()
                        .rounded_md()
                        .bg(rgb(0x304353))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.display.question.as_ref() == Some(&prompt) {
                                this.display.question = None;
                                let _result =
                                    this.actions.send(Action::Decide(prompt.clone(), decision));
                                cx.notify();
                            }
                        }))
                        .child(label),
                );
            }
            root = root.child(row);
        }
        root
    }
}
fn main() {
    gpui_platform::application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(960.), px(600.)), cx);
        let opening = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                app_id: Some("shepr-gui".into()),
                ..WindowOptions::default()
            },
            |window, cx| {
                window.set_window_title("shepr");
                cx.new(|cx| Desktop::new(window, cx))
            },
        );
        cx.spawn(async move |_| {
            opening.await.expect("failed to open the shepr window");
        })
        .detach();
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
    });
}
