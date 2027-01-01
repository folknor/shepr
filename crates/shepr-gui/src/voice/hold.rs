use super::*;
use crate::input::{Owner, gesture::Edge};
use std::time::Instant;

// Modifier events bypass keyboard routing. Filter the binding before both
// the initial press and a Shift retarget. A background wake has its own
// rules for a covered Master.
fn hold_binding(
    owner: Owner,
    picking: bool,
    binding: Option<SpeechDestination>,
) -> Option<SpeechDestination> {
    binding.filter(|_| !owner.covers() && !picking)
}

impl Desktop {
    // Final decoding can outlast a visible permission request. A veto
    // here survives that delay. The server alone can authorize Enter.
    pub(super) fn finish_voice(&mut self) {
        if let Some(r) = self.voice.recording.as_mut()
            && !r.ending
        {
            r.release = r.target.pane_intent(&self.display.nav);
            r.stop(false);
        }
    }

    pub(crate) fn toggle_speech(
        &mut self,
        destination: SpeechDestination,
        cx: &mut Context<'_, Self>,
    ) {
        if self.voice.can_start() {
            self.start_voice(destination, false, cx);
        } else if self
            .voice
            .recording
            .as_ref()
            .is_some_and(|r| !r.held && !r.ending)
        {
            self.finish_voice();
        }
    }

    // Stay out of sight until the press has lasted long enough to be a hold.
    fn start_hold(&mut self, destination: SpeechDestination, cx: &mut Context<'_, Self>) {
        self.start_voice(destination, true, cx);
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
        let binding = self
            .display
            .nav
            .bindings
            .as_ref()
            .and_then(|keys| keys.modifier_speech(m.shift));
        let binding = hold_binding(self.input_owner(), self.voice.picking(), binding);
        let hands_free = self
            .voice
            .recording
            .as_ref()
            .is_some_and(|r| !r.held && !r.ending);
        match self
            .voice
            .gesture
            .changed(m, binding, hands_free, Instant::now())
        {
            Edge::None => return,
            Edge::Start(destination) => {
                if !self.voice.can_start() || self.checked_destination(destination).is_none() {
                    self.voice.gesture.interrupt();
                    return;
                }
                self.start_hold(destination, cx);
            }
            Edge::Retarget(destination) => {
                let target = self.checked_destination(destination);
                let route = target.as_ref().and_then(|t| self.route(t));
                let recording = self.voice.recording.as_mut();
                let restart =
                    target.is_some() && recording.as_ref().is_some_and(|r| r.route != route);
                if let Some(target) = target
                    && let Some(r) = recording
                    && !restart
                {
                    r.destination = destination;
                    r.target = target;
                } else {
                    self.abandon_hold();
                    // The decoder cannot take back the names of the first
                    // destination. Start over with those of the new one. Only
                    // the sound between Alt and Shift is lost, and a plain Alt
                    // press keeps its names from the first word.
                    if restart {
                        self.start_hold(destination, cx);
                    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cover_withholds_both_modifier_bindings() {
        for binding in [SpeechDestination::Master, SpeechDestination::Here].map(Some) {
            for owner in [
                Owner::Settings,
                Owner::Prompt,
                Owner::Popup,
                Owner::Usage(0),
                Owner::Commands,
            ] {
                assert_eq!(hold_binding(owner, false, binding), None);
            }
            assert_eq!(hold_binding(Owner::Master, true, binding), None);
            assert_eq!(hold_binding(Owner::Master, false, binding), binding);
            assert_eq!(hold_binding(Owner::Pane, false, binding), binding);
        }
    }
}
