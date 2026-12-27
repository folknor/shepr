use super::*;
use crate::input::gesture::Edge;
use std::time::Instant;

impl Desktop {
    // Final decoding can outlast a visible permission request. A veto
    // here survives that delay. The server alone can authorize Enter.
    pub(super) fn finish_voice(&mut self) {
        if let Some(r) = self.voice.recording.as_mut()
            && !r.ending
        {
            r.can_submit = matches!(&r.target, Target::Pane(Some(dest), _) if self.display.nav.prompt_agent(dest));
            r.stop(false);
        }
    }

    pub(crate) fn toggle_speech(&mut self, master: bool, cx: &mut Context<'_, Self>) {
        if self.voice.can_start() {
            self.start_voice(master, false, cx);
        } else if self
            .voice
            .recording
            .as_ref()
            .is_some_and(|r| !r.held && !r.ending)
        {
            self.finish_voice();
        }
    }

    fn abandon_hold(&mut self) {
        if let Some(r) = self.voice.recording.take() {
            r.control.cancel();
        }
        self.voice.text.clear();
    }

    pub(super) fn chord(&mut self, mouse: bool, cx: &mut Context<'_, Self>) {
        if mouse
            && self
                .voice
                .recording
                .as_ref()
                .is_some_and(|r| r.held && !r.hidden)
        {
            return;
        }
        if self.voice.gesture.chord(Instant::now())
            && self.voice.recording.as_ref().is_some_and(|r| r.held)
        {
            self.abandon_hold();
            cx.notify();
        }
    }

    pub(super) fn modifiers_changed(
        &mut self,
        m: gpui::Modifiers,
        window: &gpui::Window,
        cx: &mut Context<'_, Self>,
    ) {
        if !window.is_window_active() {
            self.consumed_keys.clear();
            self.voice.inactive();
            return;
        }
        let master = self
            .display
            .nav
            .bindings
            .as_ref()
            .and_then(|keys| keys.modifier_speech(m.shift));
        let hands_free = self
            .voice
            .recording
            .as_ref()
            .is_some_and(|r| !r.held && !r.ending);
        match self
            .voice
            .gesture
            .changed(m, master, hands_free, Instant::now())
        {
            Edge::None => return,
            Edge::Start(master) => {
                if !self.voice.can_start()
                    || self.speech_destination(master).is_none()
                    || self.menus.open()
                    || self.usage_detail.is_some()
                    || self.voice.picker.is_some()
                {
                    self.voice.gesture.interrupt();
                    return;
                }
                self.start_voice(master, true, cx);
                let Some(r) = self.voice.recording.as_mut() else {
                    return;
                };
                r.hidden = true;
                let control = Arc::clone(&r.control);
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(crate::limits::SPEECH_HOLD)
                        .await;
                    let _shown = this.update(cx, |d, cx| {
                        if let Some(r) = d.voice.recording.as_mut()
                            && Arc::ptr_eq(&r.control, &control)
                        {
                            r.hidden = false;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            Edge::Retarget(master) => {
                let target = self.speech_destination(master);
                if let Some(target) = target
                    && let Some(r) = self.voice.recording.as_mut()
                {
                    r.route = self.display.nav.name_route(match &target {
                        Target::Pane(d, _) => d.as_ref(),
                        _ => None,
                    });
                    r.master_key = master;
                    r.target = target;
                } else {
                    self.abandon_hold();
                }
            }
            Edge::Cancel => self.abandon_hold(),
            Edge::Finish => self.finish_voice(),
            Edge::Latch => {
                if let Some(r) = self.voice.recording.as_mut() {
                    r.held = false;
                    r.hidden = false;
                }
            }
        }
        cx.notify();
    }
}
