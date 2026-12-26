//! Resize handles and press gestures adapted from Sheprd's titlebar.rs and
//! titlebar/decorations.rs. Copyright 2026 Fabien Penso, Apache-2.0.
//! This product includes software developed as part of the Sheprd project
//! (formerly Herdr UI). See LICENSE. Modified for shepr's opaque frame,
//! native viewport, desktop button order and Linux-only window controls.
use gpui::{
    CursorStyle, Decorations, Div, MouseButton, ResizeEdge, Tiling, Window, WindowButton,
    WindowButtonLayout, div, prelude::*, px, rgb,
};

use crate::limits::{FRAME_EDGE as INSET, TITLE_HEIGHT as HEIGHT};

pub(super) struct Frame {
    tiling: Option<Tiling>,
    pub origin: gpui::Point<gpui::Pixels>,
    pub size: crate::layout::Viewport,
}

impl Frame {
    pub(super) fn new(window: &Window) -> Self {
        let mut size = window.viewport_size();
        let mut origin = gpui::point(px(0.), px(0.));
        let tiling = match window.window_decorations() {
            Decorations::Client { tiling } if !window.is_fullscreen() => {
                let edge = |tiled| px(if tiled { 0. } else { INSET });
                origin.x = edge(tiling.left);
                origin.y = edge(tiling.top) + px(HEIGHT);
                size.width = (size.width - origin.x - edge(tiling.right)).max(px(0.));
                size.height = (size.height - origin.y - edge(tiling.bottom)).max(px(0.));
                Some(tiling)
            }
            _ => None,
        };
        Self {
            tiling,
            origin,
            size,
        }
    }

    pub(super) fn has_title(&self) -> bool {
        self.tiling.is_some()
    }

    pub(super) fn draw(
        self,
        content: Div,
        voice: Option<&crate::Desktop>,
        window: &Window,
        cx: &gpui::Context<'_, crate::Desktop>,
    ) -> Div {
        let Some(t) = self.tiling else {
            return content;
        };
        let controls = window.window_controls();
        let layout = cx
            .button_layout()
            .unwrap_or_else(WindowButtonLayout::linux_default);
        let button = |kind: WindowButton| {
            let square = || div().size(px(10.)).border_1().border_color(rgb(0xbad1e6));
            let symbol = match kind {
                WindowButton::Minimize if controls.minimize => {
                    div().w(px(11.)).h(px(1.)).bg(rgb(0xbad1e6))
                }
                WindowButton::Maximize if controls.maximize => {
                    if window.is_maximized() {
                        div()
                            .relative()
                            .size(px(13.))
                            .child(square().absolute().right_0().top_0())
                            .child(square().absolute().bottom_0().left_0().bg(rgb(0x1c2938)))
                    } else {
                        square()
                    }
                }
                WindowButton::Close => div().text_size(px(19.)).child("\u{d7}"),
                _ => return None,
            };
            Some(
                div()
                    .id(kind.id())
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(36.))
                    .h_full()
                    .hover(move |s| {
                        s.bg(rgb(if kind == WindowButton::Close {
                            0xa43e4c
                        } else {
                            0x33465a
                        }))
                    })
                    .child(symbol)
                    .on_click(move |_, w, _| match kind {
                        WindowButton::Close => w.remove_window(),
                        WindowButton::Minimize => w.minimize_window(),
                        WindowButton::Maximize => w.zoom_window(),
                    }),
            )
        };
        let grip = div()
            .flex_1()
            .h_full()
            .flex()
            .items_center()
            .px_3()
            .child("shepr")
            .on_mouse_down(MouseButton::Left, move |e, w, _| {
                if e.click_count == 2 && controls.maximize {
                    w.zoom_window();
                } else {
                    w.start_window_move();
                }
            })
            .on_mouse_down(MouseButton::Right, move |e, w, _| {
                if controls.window_menu {
                    w.show_window_menu(e.position);
                }
            });
        let left = layout
            .left
            .into_iter()
            .flatten()
            .filter_map(button)
            .collect::<Vec<_>>();
        let right = layout
            .right
            .into_iter()
            .flatten()
            .filter_map(button)
            .collect::<Vec<_>>();
        let tools = voice.map(|desktop| {
            let buttons = left.iter().chain(&right).fold(px(0.), |n, _| n + px(36.));
            let width = (self.size.width - buttons - px(72.)).max(px(0.));
            let width = if desktop.voice.idle() {
                width.min(px(300.))
            } else {
                width
            };
            div().w(width).h_full().child(desktop.voice_bar(width, cx))
        });
        let bar = div()
            .flex()
            .h(px(HEIGHT))
            .bg(rgb(0x1c2938))
            .text_color(rgb(0xbad1e6))
            .text_size(px(14.))
            .font_family(crate::terminal::FAMILY)
            .children(left)
            .child(grip)
            .children(tools)
            .children(right);
        div()
            .size_full()
            .relative()
            .bg(rgb(0x293849))
            .child(
                div()
                    .absolute()
                    .left(self.origin.x)
                    .top(self.origin.y - px(HEIGHT))
                    .w(self.size.width)
                    .child(bar),
            )
            .child(
                div()
                    .absolute()
                    .left(self.origin.x)
                    .top(self.origin.y)
                    .w(self.size.width)
                    .h(self.size.height)
                    .overflow_hidden()
                    .child(content),
            )
            .children(handles(t))
    }
}
fn handles(tiling: Tiling) -> impl Iterator<Item = Div> {
    let inset = px(INSET);
    [
        (ResizeEdge::Top, !tiling.top),
        (ResizeEdge::Bottom, !tiling.bottom),
        (ResizeEdge::Left, !tiling.left),
        (ResizeEdge::Right, !tiling.right),
        (ResizeEdge::TopLeft, !(tiling.top || tiling.left)),
        (ResizeEdge::TopRight, !(tiling.top || tiling.right)),
        (ResizeEdge::BottomLeft, !(tiling.bottom || tiling.left)),
        (ResizeEdge::BottomRight, !(tiling.bottom || tiling.right)),
    ]
    .into_iter()
    .filter(|(_, untiled)| *untiled)
    .map(move |(edge, _)| {
        let handle = div().absolute().cursor(cursor(edge)).on_mouse_down(
            MouseButton::Left,
            move |_, window, cx| {
                cx.stop_propagation();
                window.start_window_resize(edge);
            },
        );
        match edge {
            ResizeEdge::Top => handle.top_0().left(inset).right(inset).h(inset),
            ResizeEdge::Bottom => handle.bottom_0().left(inset).right(inset).h(inset),
            ResizeEdge::Left => handle.left_0().top(inset).bottom(inset).w(inset),
            ResizeEdge::Right => handle.right_0().top(inset).bottom(inset).w(inset),
            ResizeEdge::TopLeft => handle.top_0().left_0().size(inset),
            ResizeEdge::TopRight => handle.top_0().right_0().size(inset),
            ResizeEdge::BottomLeft => handle.bottom_0().left_0().size(inset),
            ResizeEdge::BottomRight => handle.bottom_0().right_0().size(inset),
        }
    })
}
fn cursor(edge: ResizeEdge) -> CursorStyle {
    match edge {
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}
