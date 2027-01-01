//! Desktop entry point. Keep GPUI and its event loop on this side of the client boundary.
mod builds;
mod chrome;
mod fonts;
mod frame;
mod input;
mod layout;
mod limits;
mod live;
mod login;
mod master;
mod menus;
mod meters;
mod preferences;
mod refusal;
mod runs;
mod session;
mod settings;
mod sidebar;
mod tabs;
mod terminal;
mod usage;
mod voice;
use gpui::{
    App, Bounds, Context, Point, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb,
};
use session::{Action, Display, Panes};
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

struct Preferences {
    initial: settings::Initial,
    problems: preferences::Problems,
    voice: voice::Dictation,
    writer: preferences::Writer,
    reports: preferences::Reports,
}

fn write_clipboard(display: &Display, cx: &App) {
    if let Some(text) = display.take_clipboard() {
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            gpui::ClipboardItem::new_string(text.clone()),
        );
        cx.write_clipboard(
            gpui::ClipboardKind::Primary,
            gpui::ClipboardItem::new_string(text),
        );
    }
}

struct Desktop {
    prefix: bool,
    // Consume repeats through key-up, including X11 synthetic presses.
    consumed_keys: std::collections::HashMap<String, bool>,
    title_gesture: std::rc::Rc<std::cell::Cell<TitleGesture>>,
    opening: Option<sidebar::Opening>,
    usage_detail: Option<usize>,
    usage_scroll: gpui::ScrollHandle,
    menus: menus::Menus,
    voice: voice::Dictation,
    settings: settings::Settings,
    meters: Option<meters::Meters>,
    builds: builds::Panel,
    master: master::Master,
    runs: runs::Runs,
    strip: tabs::Strip,
    scrolls: std::collections::HashMap<Widget, gpui::ScrollHandle>,
    layout: Layout,
    live: live::Live,
    pressed: Option<gpui::MouseButton>,
    painted: std::rc::Rc<std::cell::RefCell<Option<terminal::PaintedTerminal>>>,
    pane_focused: bool,
    panes: Panes,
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
    fn reset_gesture(&mut self) {
        self.scroll = Default::default();
        self.pressed = None;
    }

    fn sync_pane_focus(&mut self, active: bool) {
        let focused = active && self.pane_input();
        if self.pane_focused != focused {
            if !focused {
                self.reset_gesture();
            }
            self.pane_focused = focused;
            let _result = self
                .actions
                .send(Action::Dispatch(shepr_client::WindowAction::Focus(focused)));
        }
    }

    fn new(
        startup: String,
        preferences: Preferences,
        config: shepr_config::ValidatedClientConfig,
        reaper: &std::sync::mpsc::Sender<Result<(session::Sender, Worker), String>>,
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
                this.prefix = false;
                this.consumed_keys.clear();
                this.voice.inactive();
                this.marked.clear();
                cx.notify();
            }
            this.sync_pane_focus(active);
        })
        .detach();
        live::shot::listen(window, cx);
        Self::watch_layout(cx, source);
        let Preferences {
            initial,
            problems,
            voice,
            writer,
            mut reports,
        } = preferences;
        let meters = initial.meters.then(meters::Meters::default);
        let builds = builds::Panel::new(initial.builds);
        let settings = settings::Settings::load(cx, initial, writer, problems);
        settings.apply_text(cx);
        cx.spawn(async move |this, cx| {
            while let Some(saved) = reports.recv().await {
                if this
                    .update(cx, |this, cx| {
                        this.preference_saved(saved, cx);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let mut layout = layout;
        settings.apply(&mut layout.style);
        let mut viewport = frame::Frame::new(window).size;
        viewport.width -= builds.width(viewport.width, &settings);
        let grid = Grid::new(window, settings.terminal())
            .geometry(Plan::new(&layout, viewport, false, false).panes.size);
        let (actions, mut updates, worker) = session::start(grid, startup, config);
        if worker.is_err() {
            window.remove_window();
        }
        let _result = reaper.send(
            worker
                .map(|worker| (actions.clone(), worker))
                .map_err(|e| format!("Starting window session: {e}")),
        );
        cx.on_release(move |this, _| {
            this.voice.cancel();
            let _result = this.actions.send(Action::Close);
        })
        .detach();
        let display = updates.borrow_and_update().clone();
        write_clipboard(&display, cx);
        cx.spawn(async move |this, cx| {
            while updates.changed().await.is_ok() {
                let display = updates.borrow_and_update().clone();
                if this
                    .update(cx, |this, cx| {
                        write_clipboard(&display, cx);
                        let next = display.surface.as_ref().map(|s| &s.destination);
                        let shown = this.display.surface.as_ref().map(|s| &s.destination);
                        if next != shown {
                            // A press can itself focus another pane or close a dialog.
                            // Its drag and release still belong to the same server.
                            let held = next
                                .zip(shown)
                                .is_some_and(|(next, shown)| next.same_connection(shown));
                            if !held {
                                this.pressed = None;
                            }
                            this.scroll = Default::default();
                            this.marked.clear();
                        }
                        // The limits take their room from the list above them.
                        let squeezed = usage::rows(&display.accounts, display.codex_reset)
                            > usage::rows(&this.display.accounts, this.display.codex_reset);
                        for (&widget, handle) in &this.scrolls {
                            if (squeezed
                                || display.nav.reveal(widget) != this.display.nav.reveal(widget))
                                && let Some(index) = display.nav.reveal(widget)
                            {
                                chrome::reveal(handle, index);
                            }
                        }
                        if this.display.dialog.as_ref().map(std::sync::Arc::as_ptr)
                            != display.dialog.as_ref().map(std::sync::Arc::as_ptr)
                        {
                            this.secret.clear();
                            this.prefix = false;
                            this.consumed_keys.clear();
                            this.voice.dialog_changed(this.master.idle_for_speech());
                            this.reset_gesture();
                            this.marked.clear();
                            this.painted.replace(None);
                        }
                        if let Some(index) = this.usage_detail
                            && !std::sync::Arc::ptr_eq(&this.display.accounts, &display.accounts)
                        {
                            this.usage_detail =
                                usage::relocate(index, &this.display.accounts, &display.accounts);
                        }
                        if display.question != this.display.question {
                            this.marked.clear();
                        }
                        this.check_jump_connection(&display);
                        this.display = display;
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
            // Channel closure also wakes the UI if the worker unwinds.
            if this.upgrade().is_some() {
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        Self {
            prefix: false,
            consumed_keys: Default::default(),
            voice,
            meters,
            builds,
            settings,
            title_gesture: Default::default(),
            opening: None,
            usage_detail: None,
            usage_scroll: Default::default(),
            menus: Default::default(),
            master: master::Master::new(cx),
            runs: runs::Runs::new(cx),
            strip: Default::default(),
            scrolls: Default::default(),
            layout,
            live,
            pressed: None,
            painted: Default::default(),
            pane_focused: true,
            panes: Panes::Visible,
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
        if self.display.detached {
            window.remove_window();
            return div();
        }
        self.listen_events(window, cx);
        let frame = frame::Frame::new(window);
        let compact = self
            .display
            .collapsed
            .then(|| menus::compact_layout(&self.layout));
        // One panel at a time stands at the right. Settings is drawn over the
        // room it takes here, together with the title bar.
        let settings = self.settings.width(frame.size.width);
        let builds = if self.settings.open {
            px(0.)
        } else {
            self.builds.width(frame.size.width, &self.settings)
        };
        let mut viewport = frame.size;
        viewport.width -= builds + settings;
        let plan = Plan::for_view(
            compact.as_ref().unwrap_or(&self.layout),
            viewport,
            usage::shown(&self.display.accounts, self.display.codex_reset),
            !self.dismissed_startup && !self.display.startup.is_empty(),
            self.panes_covered(),
        );
        let content = self.content(viewport, plan, window, cx);
        let title = frame.has_title().then(|| {
            Bounds::new(
                gpui::point(frame.origin.x, frame.origin.y - px(limits::TITLE_HEIGHT)),
                gpui::size(frame.size.width, px(limits::TITLE_HEIGHT)),
            )
        });
        let content = self.with_meters(content, frame.size.height, window, cx);
        let content = self.with_builds(content, (viewport.width, builds), cx);
        let root = frame.draw(content, &self.settings, window, cx);
        // Cover the whole frame so an outside press cannot drag the
        // title, resize the window or click a control behind a popup.
        let owner = self.input_owner();
        // Settings and a popup leave the panes in view, so notices and shell
        // dialogs stay drawn below them. Only the keyboard has moved.
        let replaced = self.display.dialog.is_some()
            || self.display.question.is_some()
            || self.usage_detail.is_some();
        let root = if replaced {
            root
        } else {
            self.with_menus(root, window, cx)
        };
        let root = self.with_popups(root, window, cx);
        let root = self.with_settings(root, window, cx);
        let root = self.listen_indicator(root, cx);
        let modal = owner.modal();
        // Capture before a child can consume a click or a drag. GPUI
        // also translates external drops into drag and mouse-up events.
        let input = cx.listener(|d, _: &(), _, _| d.owner_input());
        let root = div()
            .size_full()
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |_, (), window, _| {
                        let input = std::rc::Rc::new(input);
                        let down = std::rc::Rc::clone(&input);
                        window.on_mouse_event(move |_: &gpui::MouseDownEvent, phase, w, cx| {
                            if phase.capture() {
                                down(&(), w, cx);
                            }
                        });
                        let drag = std::rc::Rc::clone(&input);
                        window.on_mouse_event(move |e: &gpui::MouseMoveEvent, phase, w, cx| {
                            if phase.capture() && e.pressed_button.is_some() {
                                drag(&(), w, cx);
                            }
                        });
                        window.on_mouse_event(move |_: &gpui::MouseUpEvent, phase, w, cx| {
                            if phase.capture() && cx.has_active_drag() {
                                input(&(), w, cx);
                            }
                        });
                    },
                )
                .absolute(),
            )
            .child(root);
        self.with_shot(root, cx)
            .when_some(title.filter(|_| !modal), |root, title| {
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
                                window.on_mouse_event(
                                    move |e: &gpui::MouseDownEvent, phase, _, _| {
                                        if !phase.capture() || e.button != gpui::MouseButton::Left {
                                            return;
                                        }
                                        // Mutter can consume release after taking over a drag.
                                        down.set(TitleGesture::Idle);
                                        if title.contains(&e.position) {
                                            down.set(TitleGesture::Pressed(e.position));
                                        }
                                    },
                                );
                                let motion = std::rc::Rc::clone(&gesture);
                                window.on_mouse_event(
                                    move |e: &gpui::MouseMoveEvent, phase, w, cx| {
                                        if phase.capture()
                                            && e.dragging()
                                            && let TitleGesture::Pressed(start) = motion.get()
                                            && start != e.position
                                        {
                                            motion.set(TitleGesture::Moving);
                                            w.start_window_move();
                                            cx.stop_propagation();
                                        }
                                    },
                                );
                                window.on_mouse_event(
                                    move |e: &gpui::MouseUpEvent, phase, _, cx| {
                                        if !phase.capture() || e.button != gpui::MouseButton::Left {
                                            return;
                                        }
                                        if matches!(gesture.take(), TitleGesture::Moving) {
                                            cx.stop_propagation();
                                        }
                                    },
                                );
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
        viewport: layout::Viewport,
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
        if self.jump_interrupted() {
            self.master.interrupt_jump();
        }
        let message = self.check_chat_pane(window, cx);
        self.sync_pane_focus(window.is_window_active());
        // Open pane waits for a paired frame before yielding chat input.
        let panes = if self.display.dialog.is_some() {
            Panes::Hidden
        } else if !self.panes_covered() {
            Panes::Visible
        } else if self.opening.as_ref().is_some_and(|o| !o.failed) {
            Panes::Opening
        } else {
            Panes::Hidden
        };
        if panes != self.panes {
            self.panes = panes;
            self.painted.replace(None);
            self.blink = None;
            let _result = self.actions.send(Action::Panes(panes));
        }
        let metrics = Grid::new(window, self.settings.terminal());
        self.live.viewport = viewport;
        let grid = metrics.geometry(plan.panes.size);
        if panes != Panes::Hidden && grid != self.grid {
            self.grid = grid;
            let _result = self.actions.send(Action::Resize(grid));
        }
        // A reset opens chat unless this frame leaves a way to it.
        self.live.master_visible = false;
        if let Some(dialog) = &self.display.dialog {
            return self.dialog(dialog, cx);
        }
        let prompt = (self.display.nav.machines.is_empty() && !self.panes_covered())
            || self.display.question.is_some();
        let style = self.layout.style;
        let mut root = div()
            .size_full()
            .relative()
            .overflow_hidden()
            .font_family(self.settings.body())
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
        if prompt {
            plan.widgets.clear();
            plan.panes = Bounds::new(gpui::point(px(0.), px(0.)), viewport);
        }
        self.live.master_visible = plan.has_usable_master();
        let feedback = self.dictation_feedback(plan.panes, &metrics, cx);
        let mut startup = true;
        // In the default column let GPUI measure the wrapped limits and
        // give the remaining height to the list. An exported copy gets the same sizing.
        let stacked = self.live.uses_default_rail()
            && usage::shown(&self.display.accounts, self.display.codex_reset);
        for (widget, mut bounds) in plan.widgets {
            if stacked && widget == Widget::Usage {
                continue;
            }
            if stacked && widget == Widget::Sidebar {
                bounds.size.height = viewport.height - bounds.top();
            }
            if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
                continue;
            }
            let d = slot(bounds);
            let child = match widget {
                Widget::Sidebar | Widget::Agents | Widget::Machines | Widget::Workspaces => {
                    let scroll = self.scrolls.entry(widget).or_default().clone();
                    let list = self.sidebar(cx, widget, &scroll);
                    if widget == Widget::Sidebar {
                        let rail = d
                            .when(self.live.uses_default_rail(), |d| {
                                d.pb(self.indicator_height())
                            })
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_h(px(68.))
                                    .child(list)
                                    .child(chrome::more(scroll, style)),
                            )
                            .when(stacked, |rail| {
                                rail.child(usage::usage(
                                    &self.display.accounts,
                                    self.display.codex_reset,
                                    style,
                                    self.scrolls.entry(Widget::Usage).or_default(),
                                    cx,
                                ))
                            });
                        rail.child(self.tools(cx))
                    } else {
                        d.child(list)
                    }
                }
                Widget::Tabs => d.child(self.tabs(bounds.size.width, cx)),
                Widget::Usage => d.child(usage::usage(
                    &self.display.accounts,
                    self.display.codex_reset,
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
            return self.with_voice(
                self.with_layout_error(root.children(feedback), viewport),
                cx,
            );
        }
        if self.master.open {
            let chat = self.chat(plan.panes.size, window.is_a11y_active(), cx);
            root = root.child(slot(plan.panes).child(self.chat_feedback(chat, feedback)));
            if let Some(text) = message.or_else(|| self.master.session_hint()) {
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
        } else if self.runs.is_open() {
            root = root
                .child(slot(plan.panes).child(self.conversation(cx)))
                .children(feedback);
        } else {
            root = root
                .child(slot(plan.panes).child(self.panes(metrics, cx, startup)))
                .children(feedback);
        }
        let root = self.with_voice(self.with_layout_error(root, viewport), cx);
        self.usage_panel(root, cx)
    }
}

impl Desktop {
    fn with_layout_error(&self, mut root: gpui::Div, viewport: layout::Viewport) -> gpui::Div {
        let error = self.live.error.as_ref().map(|error| {
            let heading = self.live.rejected.then(|| {
                let key = self.shortcut_label(shepr_config::WindowKey::ResetLayout);
                if key.is_empty() {
                    "Layout rejected. Use Restore default layout in Commands.".to_owned()
                } else {
                    format!("Layout rejected. {key} restores the default.")
                }
            });
            (heading, error)
        });
        // Losing the report blinds only the layout commands. Whether the
        // layout itself was accepted is a separate matter.
        let report = self.live.report_error.as_ref().map(|error| {
            let heading = "Cannot report this window to the layout commands.".to_owned();
            (Some(heading), error)
        });
        if error.is_some() || report.is_some() {
            root = root.child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .p_2()
                    .bg(rgb(0x652633))
                    .text_size(self.settings.ui(13.))
                    .line_height(self.settings.ui(18.))
                    .text_color(rgb(0xffffff))
                    .child(
                        div()
                            .id("layout-error")
                            .max_h(viewport.height * 0.45)
                            .overflow_y_scroll()
                            .children(error.into_iter().chain(report).map(|(heading, text)| {
                                div().children(heading).child(div().child(text.clone()))
                            })),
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
            .font_family(self.settings.body())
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
            let marked = (!self.marked.is_empty() && self.pane_input()).then(|| {
                let face = self.settings.terminal();
                div()
                    .font_family(face.family.clone())
                    .text_size(px(face.size.into()))
                    .bg(rgb(0x304353))
                    .underline()
                    .child(self.marked.clone())
            });
            let canvas = gpui::canvas(
                move |bounds, window, cx| {
                    let transform =
                        metrics.place(&surface.frame, bounds.origin, window.content_mask().bounds);
                    let marked = marked.map(|label| {
                        let cell = transform.caret(&surface.frame);
                        let mut label = label.line_height(cell.size.height).into_any_element();
                        label.prepaint_as_root(
                            cell.origin,
                            bounds.size.map(|_| gpui::AvailableSpace::MaxContent),
                            window,
                            cx,
                        );
                        label
                    });
                    (terminal::PaintedTerminal { surface, transform }, marked)
                },
                move |bounds, (shown, marked), window, cx| {
                    window.handle_input(&focus, gpui::ElementInputHandler::new(bounds, entity), cx);
                    shown.paint(phase, window);
                    if let Some(mut label) = marked {
                        label.paint(window, cx);
                    }
                    if let Some(commit) = shown.take_receipt()
                        && actions
                            .send(Action::Dispatch(shepr_client::WindowAction::Drawn(commit)))
                            .is_err()
                    {
                        shepr_platform::structured_log!(
                            WARN,
                            event = surface.paint_receipt,
                            outcome = Error,
                            "could not queue the painted surface receipt"
                        );
                    }
                    painted.replace(Some(shown));
                },
            );
            root = self
                .interactive(root, cx)
                .relative()
                .overflow_hidden()
                .child(canvas.size_full());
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
        let refused = self.actions.refused();
        if refused {
            messages = messages.child(
                div()
                    .id("input-refused")
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.actions.clear_refusal();
                        cx.notify();
                    }))
                    .child(
                        "Window input refused. Check the pane before continuing. Click to dismiss.",
                    ),
            );
        }
        if !d.status.is_empty() {
            messages = messages.child(d.status.clone());
        }
        if d.reattach {
            messages = messages.child(
                div()
                    .id("reattach-local")
                    .role(gpui::Role::Button)
                    .aria_label("Reattach to running server")
                    .cursor_pointer()
                    .p_2()
                    .rounded_md()
                    .bg(rgb(0x304353))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.display.reattach {
                            this.display.reattach = false;
                            let _result =
                                this.actions.send(Action::Reattach(this.grid, this.panes));
                            cx.notify();
                        }
                    }))
                    .child("Reattach to running server"),
            );
        }
        let startup = overlay && !self.dismissed_startup && !d.startup.is_empty();
        if startup {
            messages = messages.child(self.notice(cx));
        }
        if !d.status.is_empty() || startup || refused {
            root = root.child(messages);
        }
        if let Some(question) = &d.question {
            root = root.child(question.message().to_owned());
            let mut row = div().flex().gap_3();
            for (label, decision) in [
                ("Keep running", RestartDecision::Keep),
                ("Restart", RestartDecision::Restart),
            ] {
                let prompt = question.clone();
                row = row.child(
                    div()
                        .id(label)
                        .role(gpui::Role::Button)
                        .aria_label(label)
                        .cursor_pointer()
                        .p_2()
                        .rounded_md()
                        .bg(rgb(0x304353))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.display.question.as_ref() == Some(&prompt) {
                                if this
                                    .actions
                                    .send(Action::Decide(prompt.clone(), decision))
                                    .is_ok()
                                {
                                    this.display.question = None;
                                }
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

type Worker = std::thread::JoinHandle<Result<(), String>>;

fn finish(worker: Result<Worker, String>) -> Result<(), String> {
    worker?.join().map_err(|_| "Window session panicked")?
}

fn main() -> Result<std::process::ExitCode, Box<dyn std::error::Error>> {
    if let Some(result) = login::helper() {
        return Ok(if result.is_ok() {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::FAILURE
        });
    }
    if refusal::helper() {
        return Ok(std::process::ExitCode::SUCCESS);
    }
    if let Some(code) = live::cli() {
        return Ok(code);
    }
    // A launch from the desktop menu has no terminal, and a window that only
    // disappears explains nothing.
    run().inspect_err(|error| refusal::show(&error.to_string()))
}

fn run() -> Result<std::process::ExitCode, Box<dyn std::error::Error>> {
    let paths = shepr_paths::AppPaths::resolve_for_client()?
        .ok_or("Cannot attach from a pane of the same profile")?;
    let config = shepr_config::load_client_validated(&paths).map_err(|errors| {
        errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    let log = paths.gui_log();
    let startup = shepr_platform::logging::init_file_logging(&log)?
        .unavailable
        .map_or_else(String::new, |failure| {
            format!(
                "Cannot log to {}: {}",
                failure.path.display(),
                failure.reason
            )
        });
    let mut store = preferences::Store::new(paths.gui_directory());
    let settings = settings::Initial::read(&mut store);
    let voice = voice::Dictation::new(&mut store);
    let problems = std::mem::take(&mut store.problems);
    let (writer, reports, saves) = preferences::Writer::start(store)?;
    let preferences = Preferences {
        initial: settings,
        problems,
        voice,
        writer: writer.clone(),
        reports,
    };
    let initial = live::initial();
    let (reaper, workers) = std::sync::mpsc::channel();
    gpui_platform::application().run(move |cx: &mut App| {
        if let Err(error) = fonts::install(cx) {
            let _result = reaper.send(Err(error));
            cx.quit();
            return;
        }
        let failed = reaper.clone();
        let zoom = preferences.initial.zoom();
        let display = cx.primary_display().map(|display| display.bounds());
        let bounds = layout::opening_bounds(display, zoom);
        let opening = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                app_id: Some("shepr-gui".into()),
                window_min_size: Some(gpui::size(px(360.), px(240.))),
                zoom,
                ..WindowOptions::default()
            },
            move |window, cx| {
                window.set_window_title("shepr");
                let desktop = cx.new(|cx| {
                    Desktop::new(startup, preferences, config, &reaper, initial, window, cx)
                });
                cx.new(|_| voice::Root(desktop))
            },
        );
        cx.spawn(async move |cx| {
            if let Err(error) = opening.await {
                let _result = failed.send(Err(format!("Opening the shepr window: {error}")));
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
    });
    let sessions = workers.try_iter().try_for_each(|session| {
        // The event loop can end without releasing the window, so ask again
        // here or the join could wait for good.
        let worker = session.map(|(actions, worker)| {
            let _result = actions.send(Action::Close);
            worker
        });
        finish(worker)
    });
    // Drain edits even if the session failed, whose error matters more. A slow
    // state directory must not hold up the Close above.
    let saved = writer.finish(saves);
    sessions?;
    saved?;
    Ok(std::process::ExitCode::SUCCESS)
}

#[cfg(test)]
mod launch_tests {
    use super::finish;

    #[test]
    fn startup_and_session_errors_reach_process_exit() {
        for message in ["Opening window", "Starting session"] {
            assert_eq!(finish(Err(message.into())), Err(message.into()));
        }
        let worker = std::thread::Builder::new()
            .spawn(|| Err("session exited".into()))
            .map_err(|error| error.to_string());
        assert_eq!(finish(worker), Err("session exited".into()));
    }
}
