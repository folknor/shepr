//! Desktop entry point. Keep GPUI and its event loop on this side of the client boundary.

use gpui::{
    App, Bounds, Context, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};

struct Desktop;

impl Render for Desktop {
    fn render(&mut self, _: &mut Window, _: &mut Context<'_, Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .items_center()
            .gap_3()
            .bg(rgb(0x14181e))
            .text_color(rgb(0xe5ecf3))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .text_3xl()
                    .child("shepr")
                    .child(div().w(px(12.)).h(px(26.)).bg(rgb(0x78d5bd))),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x9aaabc))
                    .child("Desktop preview"),
            )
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
                cx.new(|_| Desktop)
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
