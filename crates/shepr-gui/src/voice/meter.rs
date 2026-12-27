//! Like T3 Code's VoiceLevelLine, keep a short history on the recording
//! and draw centered bars only as new samples arrive. No timer or PCM here.
use crate::Desktop;
use gpui::{
    Bounds, Context, Entity, Pixels, Render, Window, canvas, div, fill, point, prelude::*, px, rgb,
    size,
};
use std::{cell::Cell, rc::Rc};
use tokio::sync::watch;

pub(super) type Levels = [f32; 96];

pub(super) struct Meter {
    slot: Rc<Cell<Option<Bounds<Pixels>>>>,
    levels: Levels,
}

impl Meter {
    pub(super) fn start(cx: &mut Context<'_, Desktop>) -> (Entity<Self>, watch::Sender<Levels>) {
        let (tx, mut rx) = watch::channel([0.; 96]);
        let view = cx.new(|cx: &mut Context<'_, Self>| {
            cx.spawn(async move |this, cx| {
                while rx.changed().await.is_ok() {
                    let levels = *rx.borrow_and_update();
                    if this
                        .update(cx, |meter, cx| {
                            meter.levels = levels;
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
                slot: Rc::default(),
                levels: [0.; 96],
            }
        });
        (view, tx)
    }

    pub(super) fn clear(&self) {
        self.slot.set(None);
    }

    pub(super) fn space(&self) -> impl IntoElement + use<> {
        let slot = Rc::clone(&self.slot);
        canvas(
            move |bounds, window, _| {
                let clipped = bounds.intersect(&window.content_mask().bounds);
                slot.set(
                    (clipped.size.height >= px(2.) && clipped.size.width > px(0.))
                        .then_some(clipped),
                );
            },
            |_, (), _, _| (),
        )
        .size_full()
    }
}

impl Render for Meter {
    fn render(&mut self, _: &mut Window, _: &mut Context<'_, Self>) -> impl IntoElement {
        let slot = Rc::clone(&self.slot);
        let levels = self.levels;
        canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                let Some(bounds) = slot.get() else { return };
                let step = bounds.size.width / 96.;
                let mut x = bounds.right() - step;
                for level in levels.into_iter().rev() {
                    if x < bounds.left() {
                        break;
                    }
                    let height = px(2.) + (bounds.size.height - px(2.)) * level;
                    let top = bounds.center().y - height * 0.5;
                    window.paint_quad(
                        fill(
                            Bounds::new(point(x, top), size((step * 0.6).max(px(1.)), height)),
                            rgb(0xe2f3ff).opacity(0.45 + 0.55 * level),
                        )
                        .corner_radii(px(1.)),
                    );
                    x -= step;
                }
            },
        )
        .absolute()
        .size_full()
    }
}

// GPUI dirties ancestors too. Keep the audio-driven canvas beside the
// cached desktop so a level update reuses the terminal and chat paint.
pub(crate) struct Root(pub(crate) Entity<Desktop>);

impl Render for Root {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let desktop = self.0.read(cx);
        let meter = desktop
            .voice
            .recording
            .as_ref()
            .filter(|r| !r.cancelled && desktop.display.dialog.is_none())
            .map(|r| {
                if desktop.master.open {
                    gpui::deferred(r.meter.clone())
                        .with_priority(2)
                        .into_any_element()
                } else {
                    r.meter.clone().into_any_element()
                }
            });
        div()
            .relative()
            .size_full()
            .child(
                self.0
                    .clone()
                    .cached(gpui::StyleRefinement::default().size_full()),
            )
            .children(meter)
    }
}
