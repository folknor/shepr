//! Desktop entry point. Keep GPUI and its event loop on this side of the client boundary.
mod fonts;
mod input;
mod limits;
mod login;
mod session;
mod sidebar;
mod tabs;
mod terminal;
mod usage;
use gpui::{
    App, Bounds, Context, Point, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb,
    size,
};
use session::{Action, Display};
use shepr_core::geometry::HostGeometry;
use shepr_launch::restart::RestartDecision;
use terminal::Grid;

fn sidebar_width(width: gpui::Pixels) -> gpui::Pixels {
    (width * 0.32)
        .clamp(px(186.), px(264.))
        .min(width * 0.48)
        .floor()
}

fn pane_size(mut viewport: gpui::Size<gpui::Pixels>) -> gpui::Size<gpui::Pixels> {
    viewport.width -= sidebar_width(viewport.width);
    viewport.height -= tab_height(viewport.height);
    viewport
}

fn tab_height(height: gpui::Pixels) -> gpui::Pixels {
    px(38.).min(height * 0.25)
}

struct Desktop {
    strip: tabs::Strip,
    sidebar_scroll: gpui::ScrollHandle,
    origin: std::rc::Rc<std::cell::Cell<Point<gpui::Pixels>>>,
    pressed: Option<gpui::MouseButton>,
    painted: std::rc::Rc<std::cell::RefCell<Option<std::sync::Arc<session::Surface>>>>,
    focus: gpui::FocusHandle,
    marked: String,
    secret: String,
    scroll: Point<f32>,
    actions: session::Sender,
    display: Display,
    grid: HostGeometry,
    blink: Option<gpui::Task<()>>,
    phase: u8,
    dismissed_startup: bool,
}

impl Desktop {
    fn new(window: &mut Window, cx: &mut Context<'_, Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        cx.observe_window_activation(window, |this, window, cx| {
            let active = window.is_window_active();
            if !active {
                this.marked.clear();
                cx.notify();
            }
            let _result = this
                .actions
                .send(Action::Dispatch(shepr_client::WindowAction::Focus(active)));
        })
        .detach();
        let grid = Grid::new(window).geometry(pane_size(window.viewport_size()));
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
                        if let Some(clipboard) = &display.clipboard
                            && let Ok(mut slot) = clipboard.lock()
                            && let Some(text) = slot.take()
                        {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                            cx.write_to_primary(gpui::ClipboardItem::new_string(text));
                        }
                        if display.surface.as_ref().map(|s| &s.destination)
                            != this.display.surface.as_ref().map(|s| &s.destination)
                        {
                            this.marked.clear();
                        }
                        if display.nav.reveal() != this.display.nav.reveal()
                            && let Some(index) = display.nav.reveal()
                        {
                            this.sidebar_scroll.scroll_to_item(index);
                        }
                        if this.display.dialog.as_ref().map(std::sync::Arc::as_ptr)
                            != display.dialog.as_ref().map(std::sync::Arc::as_ptr)
                        {
                            this.secret.clear();
                            this.marked.clear();
                            this.painted.replace(None);
                        }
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
            strip: Default::default(),
            sidebar_scroll: Default::default(),
            origin: Default::default(),
            pressed: None,
            painted: Default::default(),
            focus,
            marked: String::new(),
            secret: String::new(),
            scroll: Default::default(),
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
        let grid = metrics.geometry(pane_size(window.viewport_size()));
        if grid != self.grid {
            self.grid = grid;
            self.strip.resized();
            let _result = self.actions.send(Action::Resize(grid));
        }
        if let Some(dialog) = &self.display.dialog {
            return self.dialog(dialog, cx);
        }
        let panes = self.panes(metrics, cx);
        if self.display.nav.machines.is_empty() {
            return panes;
        }
        let viewport = window.viewport_size();
        // The master entry belongs before the sidebar in this column.
        let rail = div()
            .flex_none()
            .w(sidebar_width(viewport.width))
            .h_full()
            .bg(rgb(0x19212b))
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().child(self.sidebar()))
            .when(!self.display.accounts.is_empty(), |d| {
                d.child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .max_h(viewport.height * 0.7)
                        .child(usage::usage(&self.display.accounts)),
                )
            });
        div()
            .size_full()
            .font_family(terminal::FAMILY)
            .flex()
            .text_color(rgb(terminal::FOREGROUND))
            .child(rail)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_none()
                            .h(tab_height(viewport.height))
                            .child(self.tabs(cx)),
                    )
                    .child(div().flex_1().min_h_0().child(panes)),
            )
    }
}

impl Desktop {
    fn panes(&mut self, metrics: Grid, cx: &mut Context<'_, Self>) -> gpui::Div {
        let d = &self.display;
        let mut root = div()
            .size_full()
            .font_family(terminal::FAMILY)
            .bg(rgb(terminal::BACKGROUND))
            .text_color(rgb(terminal::FOREGROUND));
        if let Some(surface) = &d.surface {
            use shepr_protocol::PaneSurfaceSplitDirection as Split;
            if let Some(direction) = d.split_cursor {
                root = root.cursor(match direction {
                    Split::Horizontal => gpui::CursorStyle::ResizeColumn,
                    Split::Vertical => gpui::CursorStyle::ResizeRow,
                });
            }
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
            let focus = self.focus.clone();
            let entity = cx.entity();
            let actions = self.actions.clone();
            let painted = std::rc::Rc::clone(&self.painted);
            let origin = std::rc::Rc::clone(&self.origin);
            let cell = metrics.caret(&surface.frame);
            root = self
                .interactive(root, cx)
                .relative()
                .overflow_hidden()
                .child(
                    gpui::canvas(
                        |_, _, _| (),
                        move |bounds, (), window, cx| {
                            origin.set(bounds.origin);
                            window.handle_input(
                                &focus,
                                gpui::ElementInputHandler::new(bounds, entity),
                                cx,
                            );
                            metrics.paint(&surface.frame, bounds, surface.accent, phase, window);
                            if let Ok(mut receipt) = surface.receipt.lock()
                                && let Some(commit) = receipt.take()
                            {
                                let _result = actions.send(Action::Dispatch(
                                    shepr_client::WindowAction::Drawn(commit),
                                ));
                            }
                            painted.replace(Some(surface));
                        },
                    )
                    .size_full(),
                );
            if !self.marked.is_empty() {
                root = root.child(
                    div()
                        .absolute()
                        .left(cell.origin.x)
                        .top(cell.origin.y)
                        .bg(rgb(0x304353))
                        .underline()
                        .child(self.marked.clone()),
                );
            }
        } else {
            self.painted.replace(None);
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
        if !d.status.is_empty() || startup {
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
fn main() -> std::process::ExitCode {
    if let Some(result) = login::helper() {
        return if result.is_ok() {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::FAILURE
        };
    }
    gpui_platform::application().run(|cx: &mut App| {
        fonts::install(cx);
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
    std::process::ExitCode::SUCCESS
}
