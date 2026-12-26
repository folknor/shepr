//! Desktop entry point. Keep GPUI and its event loop on this side of the client boundary.
mod session;
use gpui::{
    App, Bounds, Context, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};
use session::{Action, Display};
use shepr_core::geometry::{GridSize, HostCell, HostGeometry};
use shepr_launch::restart::RestartDecision;

struct Desktop {
    actions: session::Sender,
    display: Display,
    grid: HostGeometry,
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "count only whole cells, saturating to the wire dimensions"
)]
fn geometry(window: &Window) -> HostGeometry {
    let size = window.viewport_size();
    HostGeometry::new(
        GridSize::clamped(
            (f32::from(size.width) / 9.) as u16,
            (f32::from(size.height) / 20.) as u16,
        ),
        HostCell::Unknown,
    )
}

impl Desktop {
    fn new(window: &Window, cx: &mut Context<'_, Self>) -> Self {
        let grid = geometry(window);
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
        }
    }
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let grid = geometry(window);
        if grid != self.grid {
            self.grid = grid;
            let _result = self.actions.send(Action::Resize(grid));
        }
        let d = &self.display;
        let mut root = div()
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .items_center()
            .p_6()
            .gap_3()
            .bg(rgb(0x14181e))
            .text_color(rgb(0xe5ecf3))
            .child(div().text_3xl().child("shepr"))
            .child(d.status.clone())
            .child(d.startup.clone());
        if let Some(text) = d.notice.clone() {
            let actions = self.actions.clone();
            root = root.child(text.clone());
            window.on_next_frame(move |_, _| {
                let _result = actions.send(Action::Drawn(text));
            });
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
