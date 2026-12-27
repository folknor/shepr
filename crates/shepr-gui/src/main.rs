//! Desktop entry point. Keep GPUI and its event loop on this side of the client boundary.
mod fonts;
mod frame;
mod input;
mod layout;
mod limits;
mod live;
mod login;
mod master;
mod menus;
mod session;
mod sidebar;
mod tabs;
mod terminal;
mod usage;
mod voice;
use gpui::{
    App, Bounds, Context, Point, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb,
};
use session::{Action, Display};
use shepr_core::geometry::HostGeometry;
use shepr_launch::restart::RestartDecision;
use terminal::Grid;

use layout::Plan;
use shepr_layout::{Layout, Widget};

#[derive(Clone, Copy, Default)]
enum TitleGesture {
    #[default]
    Idle,
    Pressed(Point<gpui::Pixels>),
    Moving,
}

struct Desktop {
    title_gesture: std::rc::Rc<std::cell::Cell<TitleGesture>>,
    opening: Option<sidebar::Opening>,
    usage_detail: Option<usize>,
    usage_scroll: gpui::ScrollHandle,
    menus: menus::Menus,
    voice: voice::Dictation,
    master: master::Master,
    strip: tabs::Strip,
    scrolls: std::collections::HashMap<Widget, gpui::ScrollHandle>,
    layout: Layout,
    live: live::Live,
    origin: std::rc::Rc<std::cell::Cell<Point<gpui::Pixels>>>,
    pressed: Option<gpui::MouseButton>,
    painted: std::rc::Rc<std::cell::RefCell<Option<std::sync::Arc<session::Surface>>>>,
    pane_focused: bool,
    panes_visible: bool,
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
    fn sync_pane_focus(&mut self, active: bool) {
        let focused = active && self.pane_input();
        if self.pane_focused != focused {
            self.pane_focused = focused;
            let _result = self
                .actions
                .send(Action::Dispatch(shepr_client::WindowAction::Focus(focused)));
        }
    }

    fn pane_input(&self) -> bool {
        !self.master.open
            && self.usage_detail.is_none()
            && !self.menus.open()
            && self.display.dialog.is_none()
            && self.display.question.is_none()
    }

    fn new(
        startup: String,
        reaper: std::sync::mpsc::Sender<std::thread::JoinHandle<()>>,
        (layout, live, source): (Layout, live::Live, live::Source),
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        window
            .observe_button_layout_changed(|window, _| window.refresh())
            .detach();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        cx.observe_window_activation(window, |this, window, cx| {
            let active = window.is_window_active();
            if !active {
                this.voice.interrupted();
                this.marked.clear();
                cx.notify();
            }
            this.sync_pane_focus(active);
        })
        .detach();
        live::shot::listen(window, cx);
        Self::watch_layout(cx, source);
        let grid = Grid::new(window).geometry(
            window_plan(&layout, &frame::Frame::new(window), false, false)
                .panes
                .size,
        );
        let (actions, mut updates, worker) = session::start(grid, startup);
        cx.on_release(move |this, _| {
            this.voice.cancel();
            let _result = this.actions.send(Action::Close);
            let _result = reaper.send(worker);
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
                        for (&widget, handle) in &this.scrolls {
                            if display.nav.reveal(widget) != this.display.nav.reveal(widget)
                                && let Some(index) = display.nav.reveal(widget)
                            {
                                handle.scroll_to_item(index);
                            }
                        }
                        if this.display.dialog.as_ref().map(std::sync::Arc::as_ptr)
                            != display.dialog.as_ref().map(std::sync::Arc::as_ptr)
                        {
                            this.secret.clear();
                            this.voice.interrupted();
                            this.marked.clear();
                            this.painted.replace(None);
                        }
                        if let Some(index) = this.usage_detail
                            && !std::sync::Arc::ptr_eq(&this.display.accounts, &display.accounts)
                        {
                            this.usage_detail =
                                usage::relocate(index, &this.display.accounts, &display.accounts);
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
            voice: voice::Dictation::new(),
            title_gesture: Default::default(),
            opening: None,
            usage_detail: None,
            usage_scroll: Default::default(),
            menus: Default::default(),
            master: master::Master::new(cx),
            strip: Default::default(),
            scrolls: Default::default(),
            layout,
            live,
            origin: Default::default(),
            pressed: None,
            painted: Default::default(),
            pane_focused: true,
            panes_visible: true,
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

// Layouts without a usable voice slot share the title grip. Fullscreen
// and server decorations need a permanent row of their own instead.
fn window_plan(layout: &Layout, frame: &frame::Frame, usage: bool, notices: bool) -> Plan {
    let mut plan = Plan::new(layout, frame.size, usage, notices);
    let usable = plan.widgets.iter().any(|(w, r)| {
        *w == Widget::Voice && r.size.width >= px(180.) && r.size.height >= px(limits::TITLE_HEIGHT)
    });
    if usable {
        return plan;
    }
    if frame.has_title() {
        plan.widgets.retain(|(w, _)| *w != Widget::Voice);
        return plan;
    }
    let height = px(limits::TITLE_HEIGHT).min(frame.size.height);
    let mut size = frame.size;
    size.height -= height;
    plan = Plan::new(layout, size, usage, notices);
    plan.widgets.retain(|(w, _)| *w != Widget::Voice);
    plan.panes.origin.y += height;
    for (_, r) in &mut plan.widgets {
        r.origin.y += height;
    }
    plan.widgets.push((
        Widget::Voice,
        Bounds::new(
            gpui::point(px(0.), px(0.)),
            gpui::size(frame.size.width, height),
        ),
    ));
    plan
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        if self.display.detached {
            window.remove_window();
            return div();
        }
        let frame = frame::Frame::new(window);
        let compact = self
            .display
            .destination()
            .filter(|d| d.collapsed)
            .map(|_| menus::compact_layout(&self.layout));
        let plan = window_plan(
            compact.as_ref().unwrap_or(&self.layout),
            &frame,
            !self.display.accounts.is_empty(),
            !self.dismissed_startup && !self.display.startup.is_empty(),
        );
        let title_voice =
            !plan.widgets.iter().any(|(w, _)| *w == Widget::Voice) && self.display.dialog.is_none();
        let content = self.content(&frame, plan, window, cx);
        let title_voice = title_voice && !self.voice.idle();
        let title = frame.has_title().then(|| {
            Bounds::new(
                gpui::point(frame.origin.x, frame.origin.y - px(limits::TITLE_HEIGHT)),
                gpui::size(frame.size.width, px(limits::TITLE_HEIGHT)),
            )
        });
        let root = frame.draw(content, title_voice.then_some(self), window, cx);
        self.with_shot(root, cx).when_some(title, |root, title| {
            // Intercept the built-in grip's press before its immediate move.
            // Match Frame::draw's button slots and reserved name width.
            let buttons = cx
                .button_layout()
                .unwrap_or_else(gpui::WindowButtonLayout::linux_default);
            let controls = window.window_controls();
            let button_width = |side: &[Option<gpui::WindowButton>]| {
                side.iter()
                    .flatten()
                    .filter(|button| match button {
                        gpui::WindowButton::Maximize => controls.maximize,
                        gpui::WindowButton::Minimize => controls.minimize,
                        gpui::WindowButton::Close => true,
                    })
                    .fold(px(0.), |width, _| width + px(36.))
            };
            let start = title.left() + button_width(&buttons.left);
            let mut end = title.right() - button_width(&buttons.right);
            if title_voice {
                end = end.min(start + px(72.));
            }
            let grip = move |point: Point<gpui::Pixels>| point.x >= start && point.x < end;
            // The very first motion can already be outside the window.
            // Listen during capture without requiring a hovered hitbox.
            let gesture = std::rc::Rc::clone(&self.title_gesture);
            div()
                .size_full()
                .child(
                    gpui::canvas(
                        |_, _, _| (),
                        move |_, (), window, _| {
                            let down = std::rc::Rc::clone(&gesture);
                            window.on_mouse_event(move |e: &gpui::MouseDownEvent, phase, _, cx| {
                                if !phase.capture() || e.button != gpui::MouseButton::Left {
                                    return;
                                }
                                // Mutter can consume release after taking over a drag.
                                down.set(TitleGesture::Idle);
                                if title.contains(&e.position) {
                                    down.set(TitleGesture::Pressed(e.position));
                                    if grip(e.position) {
                                        cx.stop_propagation();
                                    }
                                }
                            });
                            let motion = std::rc::Rc::clone(&gesture);
                            window.on_mouse_event(move |e: &gpui::MouseMoveEvent, phase, w, cx| {
                                if phase.capture()
                                    && e.dragging()
                                    && let TitleGesture::Pressed(start) = motion.get()
                                    && start != e.position
                                {
                                    motion.set(TitleGesture::Moving);
                                    w.start_window_move();
                                    cx.stop_propagation();
                                }
                            });
                            window.on_mouse_event(move |e: &gpui::MouseUpEvent, phase, w, cx| {
                                if !phase.capture() || e.button != gpui::MouseButton::Left {
                                    return;
                                }
                                match gesture.take() {
                                    TitleGesture::Moving => cx.stop_propagation(),
                                    TitleGesture::Pressed(start) if grip(start) => {
                                        if controls.maximize
                                            && e.click_count == 2
                                            && start == e.position
                                        {
                                            w.zoom_window();
                                        }
                                        cx.stop_propagation();
                                    }
                                    _ => {}
                                }
                            });
                        },
                    )
                    .absolute(),
                )
                .child(root)
        })
    }
}

impl Desktop {
    fn content(
        &mut self,
        frame: &frame::Frame,
        mut plan: Plan,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> gpui::Div {
        if self.display.accounts.is_empty()
            || self.display.question.is_some()
            || self.display.dialog.is_some()
        {
            self.usage_detail = None;
        }
        let message = self.check_chat_pane(cx);
        self.sync_pane_focus(window.is_window_active());
        // Open pane waits for a paired frame before yielding chat input.
        let visible = self.display.dialog.is_none()
            && (!self.master.open || self.opening.as_ref().is_some_and(|o| !o.failed));
        if visible != self.panes_visible {
            self.panes_visible = visible;
            self.painted.replace(None);
            self.blink = None;
            let _result = self.actions.send(Action::Panes(visible));
        }
        let metrics = Grid::new(window);
        let viewport = frame.size;
        self.live.viewport = viewport;
        let grid = metrics.geometry(plan.panes.size);
        if grid != self.grid {
            self.grid = grid;
            let _result = self.actions.send(Action::Resize(grid));
        }
        if let Some(dialog) = &self.display.dialog {
            return self.dialog(dialog, cx);
        }
        let prompt = (self.display.nav.machines.is_empty() && !self.master.open)
            || self.display.question.is_some();
        let style = self.layout.style;
        let mut root = div()
            .size_full()
            .relative()
            .overflow_hidden()
            .font_family(terminal::FAMILY)
            .bg(rgb(terminal::BACKGROUND))
            .text_color(rgb(style.text))
            .text_size(px(style.font.into()));
        let slot = |bounds: Bounds<gpui::Pixels>| {
            div()
                .absolute()
                .left(bounds.origin.x)
                .top(bounds.origin.y)
                .w(bounds.size.width)
                .h(bounds.size.height)
                .overflow_hidden()
                .bg(rgb(style.chrome))
        };
        // Approval and connection prompts replace the Lua tree, including
        // any custom voice placement. Keep a fixed row above their content.
        if prompt || (self.master.open && self.reviewing()) {
            plan.widgets.retain(|(w, _)| *w == Widget::Voice);
            plan.panes = Bounds::new(gpui::point(px(0.), px(0.)), viewport);
            if let Some((_, bounds)) = plan.widgets.first_mut() {
                let height = px(limits::TITLE_HEIGHT).min(viewport.height);
                *bounds = Bounds::new(plan.panes.origin, gpui::size(viewport.width, height));
                plan.panes.origin.y += height;
                plan.panes.size.height -= height;
            }
        }
        let mut startup = true;
        for (widget, bounds) in plan.widgets {
            if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
                continue;
            }
            let d = slot(bounds);
            let child = match widget {
                Widget::Sidebar | Widget::Agents | Widget::Machines | Widget::Workspaces => {
                    let scroll = self.scrolls.entry(widget).or_default().clone();
                    d.child(self.sidebar(cx, widget, &scroll))
                }
                Widget::Voice => d.child(self.voice_strip(bounds.size.width, cx)),
                Widget::Tabs => d.child(self.tabs(bounds.size.width, cx)),
                Widget::Usage => d.child(usage::usage(
                    &self.display.accounts,
                    style,
                    self.scrolls.entry(widget).or_default(),
                    cx,
                )),
                Widget::Status => d
                    .px_2()
                    .truncate()
                    .child(self.display.nav.status(&self.display.status)),
                Widget::Notices => {
                    startup = false;
                    d.child(
                        div()
                            .id("notices")
                            .size_full()
                            .overflow_y_scroll()
                            .child(self.notice(cx)),
                    )
                }
                Widget::Master => d.child(self.master_entry(cx)),
                Widget::Panes => continue,
            };
            root = root.child(child);
        }
        if prompt {
            root = root.child(slot(plan.panes).child(self.panes(metrics, cx, true)));
            return self.with_voice(self.with_layout_error(root, viewport), cx);
        }
        if self.master.open {
            root = root.child(slot(plan.panes).child(self.chat(
                frame.origin + plan.panes.origin,
                true,
                plan.panes.size,
                cx,
            )));
            if let Some(text) = message {
                root = root.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .p_2()
                        .bg(rgb(0x203c43))
                        .text_color(rgb(0xffffff))
                        .child(text),
                );
            }
        } else {
            root = root.child(slot(plan.panes).child(self.panes(metrics, cx, startup)));
        }
        let root = self.with_menus(root, cx);
        let root = self.with_voice(self.with_layout_error(root, viewport), cx);
        self.usage_panel(root, cx)
    }
}

impl Desktop {
    fn with_layout_error(&self, mut root: gpui::Div, viewport: layout::Viewport) -> gpui::Div {
        if let Some(error) = &self.live.error {
            root = root.child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .p_2()
                    .bg(rgb(0x652633))
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(rgb(0xffffff))
                    .child(
                        div()
                            .id("layout-error")
                            .max_h(viewport.height * 0.45)
                            .overflow_y_scroll()
                            .child("Layout rejected. Ctrl+Shift+L restores the default.")
                            .child(div().child(error.clone())),
                    ),
            );
        }
        root
    }

    fn notice(&self, cx: &Context<'_, Self>) -> gpui::Div {
        div()
            .flex()
            .gap_2()
            .child(
                div()
                    .id("dismiss-startup")
                    .cursor_pointer()
                    .text_color(rgb(0x78d5bd))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dismissed_startup = true;
                        cx.notify();
                    }))
                    .child("Dismiss"),
            )
            .child(self.display.startup.clone())
    }
    fn panes(&mut self, metrics: Grid, cx: &mut Context<'_, Self>, overlay: bool) -> gpui::Div {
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
            if !self.marked.is_empty()
                && self.usage_detail.is_none()
                && !self.menus.open()
                && d.surface
                    .as_ref()
                    .is_none_or(|s| s.destination.panel.is_none())
            {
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
            // Master and layout recovery must work before the first frame
            // and during a disconnect. Keep restart decisions modal.
            if d.question.is_none() {
                root = self.keys(root, cx);
            } else {
                root = root.track_focus(&self.focus);
            }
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
        let startup = overlay && !self.dismissed_startup && !d.startup.is_empty();
        if startup {
            messages = messages.child(self.notice(cx));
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
fn main() -> Result<std::process::ExitCode, Box<dyn std::error::Error>> {
    if let Some(result) = login::helper() {
        return Ok(if result.is_ok() {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::FAILURE
        });
    }
    if let Some(code) = live::cli() {
        return Ok(code);
    }
    let log = shepr_paths::AppPaths::resolve()?
        .gui_directory()
        .join("shepr-gui.log");
    let startup = shepr_platform::logging::init_file_logging(&log)?
        .unavailable
        .map_or_else(String::new, |failure| {
            format!(
                "Cannot log to {}: {}",
                failure.path.display(),
                failure.reason
            )
        });
    let initial = live::initial();
    let (reaper, workers) = std::sync::mpsc::channel();
    gpui_platform::application().run(move |cx: &mut App| {
        fonts::install(cx);
        let bounds = Bounds::centered(None, layout::opening_size(), cx);
        let opening = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                app_id: Some("shepr-gui".into()),
                window_min_size: Some(gpui::size(px(360.), px(240.))),
                ..WindowOptions::default()
            },
            move |window, cx| {
                window.set_window_title("shepr");
                let desktop = cx.new(|cx| Desktop::new(startup, reaper, initial, window, cx));
                cx.new(|_| voice::Root(desktop))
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
    for worker in workers.try_iter() {
        let _result = worker.join();
    }
    Ok(std::process::ExitCode::SUCCESS)
}
