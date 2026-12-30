//! Resolve flexible lengths once for both terminal geometry and widget placement.
use gpui::{Bounds, Pixels, Size, point, px, size};
use shepr_layout::{Axis, Content, Layout, Node, Size as Length, Widget};

pub(super) const GUIDE: &str = include_str!("../../../docs/layout.md");
pub(super) const DEFAULT: &str = include_str!("default.lua");
pub(super) type Viewport = Size<Pixels>;
type Rect = Bounds<Pixels>;

pub(super) fn evaluate(source: &str, viewport: Viewport) -> Result<Layout, String> {
    checked(source, viewport).map_err(|e| e.to_string())
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "logical viewport pixels, saturated at zero"
)]
pub(super) fn checked(source: &str, viewport: Viewport) -> std::io::Result<Layout> {
    let worker = shepr_platform::launch_executable()?.with_file_name("shepr-layout");
    shepr_layout::evaluate(
        &worker,
        source,
        f32::from(viewport.width) as u32,
        f32::from(viewport.height) as u32,
    )
    .map_err(|failure| match failure {
        shepr_layout::Failure::Invalid(message) => {
            std::io::Error::new(std::io::ErrorKind::InvalidData, message)
        }
        shepr_layout::Failure::Unavailable(message) => std::io::Error::other(message),
    })
}

pub(super) struct Plan {
    pub panes: Rect,
    pub widgets: Vec<(Widget, Rect)>,
}

impl Plan {
    pub(super) fn has_usable_master(&self) -> bool {
        self.widgets.iter().any(|(widget, bounds)| {
            *widget == Widget::Master
                && bounds.size.width >= px(80.)
                && bounds.size.height >= px(28.)
        })
    }

    pub(super) fn new(layout: &Layout, viewport: Viewport, usage: bool, notices: bool) -> Self {
        Self::for_view(layout, viewport, usage, notices, false)
    }

    pub(super) fn for_view(
        layout: &Layout,
        viewport: Viewport,
        usage: bool,
        notices: bool,
        master: bool,
    ) -> Self {
        let full = Bounds::new(point(px(0.), px(0.)), viewport);
        let mut plan = Self {
            panes: full,
            widgets: Vec::new(),
        };
        plan.place(&layout.root, full, &|w| match w {
            // Old layouts may still name the retired dictation slot.
            Widget::Voice => false,
            Widget::Tabs => !master,
            Widget::Usage => usage,
            Widget::Notices => notices,
            _ => true,
        });
        if plan.panes.size.width < px(160.) || plan.panes.size.height < px(84.) {
            plan.panes = full;
            plan.widgets.clear();
        }
        plan
    }

    fn place(&mut self, node: &Node, rect: Rect, visible: &impl Fn(Widget) -> bool) {
        match &node.content {
            Content::Widget(Widget::Panes) => self.panes = rect,
            Content::Widget(w) => self.widgets.push((*w, rect)),
            Content::Group {
                axis,
                gap,
                children,
            } => {
                let horizontal = *axis == Axis::Row;
                let extent = if horizontal {
                    rect.size.width
                } else {
                    rect.size.height
                };
                let gap = px(f32::from(*gap));
                let mut free = extent + gap;
                let mut weight = 0u16;
                let active = children.iter().filter(|c| present(c, visible));
                for child in active.clone() {
                    free -= gap;
                    match child.size {
                        Length::Pixels(n) => free -= px(f32::from(n)),
                        Length::Weight(n) => weight += n,
                    }
                }
                // Give rounding residue to the pane branch, independent of
                // sibling order. Moving a list cannot cost a terminal column.
                let share =
                    |n: u16| (free.max(px(0.)) * f32::from(n) / f32::from(weight.max(1))).floor();
                let mut residue = free.max(px(0.));
                for child in active.clone() {
                    if let Length::Weight(n) = child.size {
                        residue -= share(n);
                    }
                }
                let mut offset = px(0.);
                for child in active {
                    let span = match child.size {
                        Length::Pixels(n) => px(f32::from(n)),
                        Length::Weight(n) => {
                            if present(child, &|w| w == Widget::Panes) {
                                share(n) + residue
                            } else {
                                share(n)
                            }
                        }
                    }
                    .min((extent - offset).max(px(0.)));
                    let mut bounds = rect;
                    if horizontal {
                        bounds.origin.x += offset;
                        bounds.size.width = span;
                    } else {
                        bounds.origin.y += offset;
                        bounds.size.height = span;
                    }
                    self.place(child, bounds, visible);
                    offset += span + gap;
                }
            }
        }
    }
}

fn present(node: &Node, visible: &impl Fn(Widget) -> bool) -> bool {
    match &node.content {
        Content::Widget(w) => visible(*w),
        Content::Group { children, .. } => children.iter().any(|c| present(c, visible)),
    }
}

/// Where the window opens at `zoom`, in its own zoomed pixels: centred, and no larger
/// than `display`, which is in the desktop's.
pub(super) fn opening_bounds(
    display: Option<gpui::Bounds<Pixels>>,
    zoom: f32,
) -> gpui::Bounds<Pixels> {
    let wanted = opening_size().map(|v| v * zoom);
    let bounds = display.map_or_else(
        || gpui::Bounds::new(Default::default(), wanted),
        |display| gpui::Bounds::centered_at(display.center(), wanted.min(&display.size)),
    );
    bounds.map(|v| v / zoom)
}

pub(super) fn opening_size() -> Viewport {
    size(px(960.), px(600.))
}

pub(super) fn initial() -> (Layout, Option<String>) {
    match evaluate(DEFAULT, opening_size()) {
        Ok(layout) => (layout, None),
        Err(e) => (
            Layout {
                root: Node {
                    size: Length::Weight(1),
                    content: Content::Widget(Widget::Panes),
                },
                style: Default::default(),
            },
            Some(e),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scaled_window_opens_centred_within_the_display() {
        let display = gpui::Bounds::new(point(px(100.), px(0.)), size(px(1600.), px(1000.)));
        for (zoom, width, height) in [(0.5, 480., 300.), (1., 960., 600.), (2., 1600., 1000.)] {
            let opened = opening_bounds(Some(display), zoom).map(|v| v * zoom);
            assert_eq!(opened.size, size(px(width), px(height)));
            assert_eq!(opened.center(), display.center());
        }
    }

    #[test]
    fn legacy_voice_and_hidden_tabs_collapse_with_their_gaps() {
        let layout = Layout {
            style: Default::default(),
            root: Node {
                size: Length::Weight(1),
                content: Content::Group {
                    axis: Axis::Column,
                    gap: 5,
                    children: vec![
                        Node {
                            size: Length::Pixels(28),
                            content: Content::Widget(Widget::Voice),
                        },
                        Node {
                            size: Length::Pixels(38),
                            content: Content::Widget(Widget::Tabs),
                        },
                        Node {
                            size: Length::Weight(1),
                            content: Content::Widget(Widget::Panes),
                        },
                    ],
                },
            },
        };
        let window = opening_size();
        assert_eq!(
            Plan::new(&layout, window, false, false).panes.top(),
            px(43.)
        );
        let chat = Plan::for_view(&layout, window, false, false, true);
        assert!(chat.widgets.is_empty());
        assert_eq!(chat.panes.size, window);
    }

    #[test]
    fn gaps_and_absent_widgets_do_not_steal_pane_space() {
        let leaf = |w, size| Node {
            size,
            content: Content::Widget(w),
        };
        let mut layout = Layout {
            style: Default::default(),
            root: Node {
                size: Length::Weight(1),
                content: Content::Group {
                    axis: Axis::Row,
                    gap: 6,
                    children: vec![
                        leaf(Widget::Usage, Length::Pixels(100)),
                        leaf(Widget::Panes, Length::Weight(2)),
                        leaf(Widget::Sidebar, Length::Weight(1)),
                    ],
                },
            },
        };
        let window = size(px(706.), px(600.));
        let left = Plan::new(&layout, window, true, false);
        assert_eq!(left.panes.origin.x, px(106.));
        assert_eq!(left.panes.size.width, px(396.));
        assert_eq!(
            Plan::new(&layout, window, false, false).panes.size.width,
            px(467.)
        );
        if let Content::Group { children, .. } = &mut layout.root.content {
            children.reverse();
        }
        assert_eq!(
            Plan::new(&layout, window, true, false).panes.size,
            left.panes.size
        );
        let tiny = size(px(190.), px(150.));
        assert_eq!(Plan::new(&layout, tiny, true, false).panes.size, tiny);
    }
}
