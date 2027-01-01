use super::*;

#[derive(Clone, Copy)]
pub(super) struct DatedDetection {
    pub(super) verdict: Detection,
    pub(super) observed_at: Instant,
}

/// Only owner changes can report an agent exit in production. Screens
/// (including an unidentified screen) never release a process.
#[derive(Clone, Copy)]
pub(super) enum Observation {
    Presence(Agent),
    Screen(Option<Agent>, Detection),
    Withdrawal,
    Exit(Agent),
}

impl Observation {
    pub(super) fn agent(self) -> Option<Agent> {
        match self {
            Self::Presence(agent) | Self::Exit(agent) => Some(agent),
            Self::Screen(agent, _) => agent,
            Self::Withdrawal => None,
        }
    }

    pub(super) fn verdict(self) -> Detection {
        match self {
            Self::Presence(_) | Self::Withdrawal => Detection::Unknown,
            Self::Screen(_, verdict) => verdict,
            Self::Exit(_) => Detection::Idle { visible: false },
        }
    }
}

impl AgentOwnership {
    pub fn set_detected_agent_process_at(
        &mut self,
        agent: Agent,
        now: Instant,
    ) -> AgentOwnershipMutation {
        self.observe_at(Observation::Presence(agent), now)
    }

    pub fn observe_screen_at(
        &mut self,
        agent: Option<Agent>,
        verdict: Detection,
        now: Instant,
    ) -> AgentOwnershipMutation {
        self.observe_at(Observation::Screen(agent, verdict), now)
    }

    pub fn withdraw_detection_at(&mut self, now: Instant) -> AgentOwnershipMutation {
        self.observe_at(Observation::Withdrawal, now)
    }

    pub(super) fn observe_at(
        &mut self,
        observation: Observation,
        now: Instant,
    ) -> AgentOwnershipMutation {
        self.transition_hook_event(HookEvent::Detection { observation, now })
            .unwrap_or_default()
    }

    /// Hook activation invalidates older screens. An earlier exit still
    /// releases its process without moving the screen watermark backwards.
    pub(super) fn set_fallback(&mut self, verdict: Detection, now: Instant) {
        self.fallback = Some(DatedDetection {
            verdict,
            observed_at: self.fallback.map_or(now, |old| old.observed_at.max(now)),
        });
    }

    /// A pane exit ends hook authority, but a pane whose exit `needs_checkpoint`
    /// must retain its resume identity for the checkpoint taken before layout
    /// removal: the one it holds, or one a detector release removed within the
    /// grace before `ended_at`, the time the pane's ending was recorded.
    /// Detector releases are only applied while the pane child is live; once
    /// it exits, this transition decides with the caller's checkpoint answer.
    pub fn set_pane_process_exit_at(
        &mut self,
        needs_checkpoint: bool,
        ended_at: Instant,
    ) -> AgentOwnershipMutation {
        self.transition_hook_event(HookEvent::PaneExited {
            needs_checkpoint,
            now: ended_at,
        })
        .unwrap_or_default()
    }
}
