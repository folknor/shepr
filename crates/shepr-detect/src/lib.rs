//! Agent state detection: screen manifests matched against the pane's live
//! bottom-of-buffer text, process recognition over the platform's `/proc`
//! readers, and the per-pane ownership arbitration between screen detection
//! and integration reports (`ownership`, which never runs the manifest engine).

mod limits;
pub mod manifest;
pub mod ownership;
pub mod pane_owner;
mod process;
mod title_activity;

pub use process::{identify_agent_in_job, identify_agent_process};
use shepr_agent::{Agent, AgentState};
pub use title_activity::is_title_activity_glyph;

/// A screen state with evidence that can only belong to that state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detection {
    /// No recognized live state or visibility evidence.
    Unknown,
    /// Visible live idle chrome bypasses the working-to-idle confirmation hold.
    Idle { visible: bool },
    /// Working never overrides hooks, and carries no visibility.
    Working,
    /// Visible input controls may override a non-blocked integration report.
    Blocked { visible: bool },
}

impl Detection {
    /// `visible` is ignored for Working and Unknown, which carry no visibility.
    pub const fn new(state: AgentState, visible: bool) -> Self {
        match state {
            AgentState::Unknown => Self::Unknown,
            AgentState::Idle => Self::Idle { visible },
            AgentState::Working => Self::Working,
            AgentState::Blocked => Self::Blocked { visible },
        }
    }

    pub const fn state(self) -> AgentState {
        match self {
            Self::Unknown => AgentState::Unknown,
            Self::Idle { .. } => AgentState::Idle,
            Self::Working => AgentState::Working,
            Self::Blocked { .. } => AgentState::Blocked,
        }
    }

    pub const fn visible_idle(self) -> bool {
        matches!(self, Self::Idle { visible: true })
    }

    pub const fn visible_blocker(self) -> bool {
        matches!(self, Self::Blocked { visible: true })
    }
}

/// An agent-owned history viewer preserves the previous live state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentDetection {
    /// Transcript or history chrome carries no live state update.
    Skip,
    State(Detection),
}

impl AgentDetection {
    pub const fn detection(self) -> Option<Detection> {
        match self {
            Self::Skip => None,
            Self::State(detection) => Some(detection),
        }
    }

    pub const fn state(self) -> AgentState {
        match self {
            Self::Skip => AgentState::Unknown,
            Self::State(detection) => detection.state(),
        }
    }

    pub const fn skip_state_update(self) -> bool {
        matches!(self, Self::Skip)
    }

    pub const fn visible_idle(self) -> bool {
        matches!(self, Self::State(Detection::Idle { visible: true }))
    }

    pub const fn visible_blocker(self) -> bool {
        matches!(self, Self::State(Detection::Blocked { visible: true }))
    }
}

/// Detect state using screen content plus the OSC title and progress evidence,
/// each `None` when there is none.
pub fn detect_agent_with_osc(
    agent: Option<Agent>,
    screen_content: &str,
    osc_title: Option<&str>,
    osc_progress: Option<&str>,
) -> AgentDetection {
    let Some(agent) = agent else {
        return AgentDetection::State(Detection::Unknown);
    };
    manifest::detect_with_osc(
        agent,
        manifest::DetectionInput {
            screen: screen_content,
            osc_title,
            osc_progress,
        },
    )
}

/// Detect the state of an agent from the live terminal tail snapshot.
/// If `agent` is `None`, returns `Unknown`.
#[cfg(test)]
pub fn detect_state(agent: Option<Agent>, screen_content: &str) -> AgentState {
    detect_agent_with_osc(agent, screen_content, None, None).state()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mastracode_is_hook_authority_without_screen_manifest() {
        assert!(
            shepr_agent::ReportOrigin::official(Agent::Mastracode)
                .expect("MastraCode integration")
                .is_full_lifecycle()
        );
        assert!(manifest::bundled_manifest_source(Agent::Mastracode).is_none());
    }

    #[test]
    fn session_identity_integrations_leave_state_to_screen_detection() {
        let origin = shepr_agent::ReportOrigin::official(Agent::Antigravity)
            .expect("Antigravity integration");
        assert_eq!(
            origin.authority_class(),
            shepr_agent::HookAuthorityClass::SessionOnly
        );
        assert!(!origin.is_full_lifecycle());
        assert!(manifest::bundled_manifest_source(Agent::Antigravity).is_some());
    }

    #[test]
    fn no_agent_returns_unknown() {
        assert_eq!(detect_state(None, "anything"), AgentState::Unknown);
    }
}
