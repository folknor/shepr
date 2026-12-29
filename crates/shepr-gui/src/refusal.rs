//! Why the window is gone, for an owner who started it from the desktop menu
//! and has no terminal to read stderr on. A second process shows it: it opens
//! no session, reads no configuration, and works after this process's own
//! event loop has ended.
use gpui::{
    App, Bounds, Context, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};
use std::io::IsTerminal as _;

const ARGUMENT: &str = "show-error";

/// Shows `message` until the owner closes it, unless a terminal will. The
/// caller still returns the error, so stderr and the exit status say it too.
pub(super) fn show(message: &str) {
    // stderr-relay-ok: asks whether anyone can read stderr and writes nothing.
    if std::io::stderr().is_terminal() {
        return;
    }
    if let Ok(executable) = shepr_platform::launch_executable() {
        // Best effort. Without a display there is nowhere to show it.
        let _status = shepr_platform::child_command(executable, std::path::Path::new("/"))
            .args([ARGUMENT, message])
            .status();
    }
}

/// Runs the process `show` starts. Whether this is one.
pub(super) fn helper() -> bool {
    let mut arguments = std::env::args_os().skip(1);
    if arguments.next().is_none_or(|first| first != ARGUMENT) {
        return false;
    }
    let message = arguments.next().unwrap_or_default();
    let message = message.to_string_lossy().into_owned();
    gpui_platform::application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(640.), px(320.)), cx);
        let opening = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                app_id: Some("shepr-gui".into()),
                ..WindowOptions::default()
            },
            move |window, cx| {
                window.set_window_title("shepr");
                cx.new(|_| Refusal(message))
            },
        );
        cx.spawn(async move |cx| {
            if opening.await.is_err() {
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        cx.on_window_closed(|cx, _| cx.quit()).detach();
    });
    true
}

struct Refusal(String);

impl Render for Refusal {
    fn render(&mut self, _: &mut Window, _: &mut Context<'_, Self>) -> impl IntoElement {
        div()
            .id("launch-error")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_start()
            .gap_3()
            .p_6()
            .bg(rgb(crate::terminal::BACKGROUND))
            .text_color(rgb(crate::terminal::FOREGROUND))
            .child(div().text_xl().child("shepr could not continue"))
            .child(self.0.clone())
            .child(
                div()
                    .id("close-error")
                    .role(gpui::Role::Button)
                    .aria_label("Close")
                    .cursor_pointer()
                    .p_2()
                    .rounded_md()
                    .bg(rgb(0x304353))
                    .on_click(|_, window, _| window.remove_window())
                    .child("Close"),
            )
    }
}
