//! Alt edges only. Never arm on the tail of a chord (Ctrl lifted
//! before Alt), and require a clean release after interruption.
use crate::limits::{SPEECH_CHORD_SETTLE, SPEECH_HOLD, SPEECH_TAP};
use gpui::Modifiers;
use std::time::Instant;

#[derive(Default)]
pub(crate) struct Gesture {
    alt: bool,
    chord: Option<Instant>,
    down: Option<(Instant, bool)>,
    tap: Option<(Instant, bool)>,
    stopping: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Edge {
    None,
    Start(bool),
    Retarget(bool),
    Cancel,
    Finish,
    Latch,
}

impl Gesture {
    // Mutter can clear and restore Mod1 around both edges of one
    // non-modifier key, even though physical Alt never moved.
    pub(crate) fn chord(&mut self, now: Instant) -> bool {
        self.chord = Some(now);
        self.interrupt()
    }

    pub(crate) fn interrupt(&mut self) -> bool {
        self.tap = None;
        self.stopping = false;
        self.down.take().is_some()
    }

    pub(crate) fn changed(
        &mut self,
        m: Modifiers,
        master: Option<bool>,
        hands_free: bool,
        now: Instant,
    ) -> Edge {
        let was_alt = std::mem::replace(&mut self.alt, m.alt);
        if m.control || m.platform || m.function {
            return if self.interrupt() {
                Edge::Cancel
            } else {
                Edge::None
            };
        }
        if !m.alt {
            if std::mem::take(&mut self.stopping) {
                return Edge::Finish;
            }
            let Some((start, target)) = self.down.take() else {
                return Edge::None;
            };
            if now.duration_since(start) >= SPEECH_HOLD {
                self.tap = None;
                return Edge::Finish;
            }
            if self.tap.take().is_some_and(|(last, prior)| {
                prior == target && start.duration_since(last) <= SPEECH_TAP
            }) {
                return Edge::Latch;
            }
            self.tap = Some((now, target));
            return Edge::Cancel;
        }
        if was_alt {
            // Releasing Shift first must not redirect a Master recording.
            if m.shift
                && let Some((start, target)) = &mut self.down
                && master != Some(*target)
            {
                if let Some(master) = master
                    && now.duration_since(*start) < SPEECH_HOLD
                {
                    *target = master;
                    return Edge::Retarget(master);
                }
                self.interrupt();
                return Edge::Cancel;
            }
            return Edge::None;
        }
        let Some(master) = master else {
            return Edge::None;
        };
        if self
            .chord
            .is_some_and(|last| now.duration_since(last) < SPEECH_CHORD_SETTLE)
        {
            return Edge::None;
        }
        if hands_free {
            self.stopping = true;
            return Edge::None;
        }
        self.down = Some((now, master));
        Edge::Start(master)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn synthetic_mod1_transitions_after_a_chord_never_latch() {
        let mut g = Gesture::default();
        let t = Instant::now();
        let alt = Modifiers::alt();
        let up = Modifiers::default();
        assert_eq!(g.changed(alt, Some(false), false, t), Edge::Start(false));
        assert!(g.chord(t));
        for _ in 0..2 {
            assert_eq!(g.changed(up, None, false, t), Edge::None);
            assert_eq!(g.changed(alt, Some(false), false, t), Edge::None);
        }
        assert_eq!(g.changed(up, None, false, t), Edge::None);
        assert_eq!(
            g.changed(alt, Some(false), false, t + SPEECH_CHORD_SETTLE),
            Edge::Start(false)
        );
    }

    #[test]
    fn hold_taps_and_chord_tails() {
        let mut g = Gesture::default();
        let t = Instant::now();
        let alt = Modifiers::alt();
        let up = Modifiers::default();
        let shift = Modifiers { shift: true, ..alt };
        assert_eq!(g.changed(alt, Some(false), false, t), Edge::Start(false));
        assert_eq!(g.changed(shift, Some(true), false, t), Edge::Retarget(true));
        assert_eq!(g.changed(alt, Some(false), false, t), Edge::None);
        assert_eq!(g.changed(up, None, false, t + SPEECH_HOLD), Edge::Finish);
        let t = t + SPEECH_HOLD;
        for edge in [Edge::Cancel, Edge::Latch] {
            assert_eq!(g.changed(alt, Some(false), false, t), Edge::Start(false));
            assert_eq!(g.changed(up, None, false, t), edge);
        }
        assert_eq!(g.changed(alt, Some(false), true, t), Edge::None);
        assert_eq!(g.changed(up, None, true, t), Edge::Finish);
        assert_eq!(
            g.changed(
                Modifiers {
                    control: true,
                    ..alt
                },
                None,
                false,
                t
            ),
            Edge::None
        );
        assert_eq!(g.changed(alt, Some(false), false, t), Edge::None);
        assert_eq!(g.changed(up, None, false, t), Edge::None);
        g.changed(alt, Some(false), false, t);
        assert!(g.interrupt());
        assert_eq!(g.changed(up, None, false, t + SPEECH_HOLD), Edge::None);
    }
}
