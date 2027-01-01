//! Event vocabulary shared by hook registration and the bundled decoders.

use shepr_agent::IntegrationTarget;

/// The action word an integration associates with an event before its bundled
/// decoder writes a report directly to the server socket. It is
/// not an `AgentState`: `Session` reports only a session id and carries no
/// state, and `Working`, `Blocked` and `Idle` are names of the hook-report
/// vocabulary that the server interprets (and may park or reject by arbitration),
/// not a presented or detected state. The overlap in spelling is deliberate and
/// there is no conversion to `AgentState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IntegrationHookAction {
    Session,
    Working,
    Blocked,
    Idle,
}

impl IntegrationHookAction {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Working => "working",
            Self::Blocked => "blocked",
            Self::Idle => "idle",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct IntegrationHookEvent {
    pub(crate) event: &'static str,
    pub(crate) matcher: Option<&'static str>,
    pub(crate) action: Option<IntegrationHookAction>,
}

const fn hook_event(
    event: &'static str,
    matcher: Option<&'static str>,
    action: Option<IntegrationHookAction>,
) -> IntegrationHookEvent {
    IntegrationHookEvent {
        event,
        matcher,
        action,
    }
}

pub(crate) const KIMI_OTHER_TOOL_MATCHER: &str = "^(?!AskUserQuestion$).*$";
pub(crate) const KIMI_ASK_USER_QUESTION_MATCHER: &str = "^AskUserQuestion$";
const KIMI_HOOK_EVENTS: &[IntegrationHookEvent] = &[
    hook_event("SessionStart", None, Some(IntegrationHookAction::Session)),
    hook_event(
        "UserPromptSubmit",
        None,
        Some(IntegrationHookAction::Working),
    ),
    hook_event(
        "PreToolUse",
        Some(KIMI_OTHER_TOOL_MATCHER),
        Some(IntegrationHookAction::Working),
    ),
    hook_event(
        "PreToolUse",
        Some(KIMI_ASK_USER_QUESTION_MATCHER),
        Some(IntegrationHookAction::Blocked),
    ),
    hook_event(
        "PostToolUse",
        Some(KIMI_ASK_USER_QUESTION_MATCHER),
        Some(IntegrationHookAction::Working),
    ),
    hook_event(
        "PostToolUseFailure",
        Some(KIMI_ASK_USER_QUESTION_MATCHER),
        Some(IntegrationHookAction::Working),
    ),
    hook_event("SubagentStart", None, Some(IntegrationHookAction::Working)),
    hook_event("PreCompact", None, Some(IntegrationHookAction::Working)),
    hook_event(
        "PermissionRequest",
        None,
        Some(IntegrationHookAction::Blocked),
    ),
    hook_event(
        "PermissionResult",
        None,
        Some(IntegrationHookAction::Working),
    ),
    hook_event("Stop", None, Some(IntegrationHookAction::Idle)),
    hook_event("Interrupt", None, Some(IntegrationHookAction::Idle)),
];
const COPILOT_HOOK_EVENTS: &[IntegrationHookEvent] = &[hook_event("SessionStart", None, None)];
const CLAUDE_SESSION_START_EVENT: IntegrationHookEvent =
    hook_event("SessionStart", None, Some(IntegrationHookAction::Session));
const CLAUDE_HOOK_EVENTS: &[IntegrationHookEvent] = &[CLAUDE_SESSION_START_EVENT];
const CODEX_HOOK_EVENTS: &[IntegrationHookEvent] = &[
    hook_event("SessionStart", None, Some(IntegrationHookAction::Session)),
    hook_event(
        "UserPromptSubmit",
        None,
        Some(IntegrationHookAction::Working),
    ),
    hook_event("Stop", None, Some(IntegrationHookAction::Idle)),
    hook_event("Interrupt", None, Some(IntegrationHookAction::Idle)),
];
const DEVIN_HOOK_EVENTS: &[IntegrationHookEvent] = &[
    hook_event("SessionStart", None, Some(IntegrationHookAction::Session)),
    hook_event(
        "UserPromptSubmit",
        None,
        Some(IntegrationHookAction::Session),
    ),
];
const DROID_HOOK_EVENTS: &[IntegrationHookEvent] = &[hook_event(
    "SessionStart",
    None,
    Some(IntegrationHookAction::Session),
)];
const GROK_HOOK_EVENTS: &[IntegrationHookEvent] = &[hook_event(
    "SessionStart",
    None,
    Some(IntegrationHookAction::Session),
)];
const CURSOR_HOOK_EVENTS: &[IntegrationHookEvent] = &[hook_event(
    "sessionStart",
    None,
    Some(IntegrationHookAction::Session),
)];
const ANTIGRAVITY_HOOK_EVENTS: &[IntegrationHookEvent] = &[
    // PreInvocation supplies conversationId. Other events cannot report a safe
    // lifecycle state, and Stop denotes end of turn rather than process exit.
    hook_event("PreInvocation", None, Some(IntegrationHookAction::Session)),
];
const MASTRACODE_HOOK_EVENTS: &[IntegrationHookEvent] = &[
    hook_event("SessionStart", None, Some(IntegrationHookAction::Session)),
    hook_event(
        "UserPromptSubmit",
        None,
        Some(IntegrationHookAction::Working),
    ),
    hook_event("AgentStart", None, Some(IntegrationHookAction::Working)),
    hook_event("PreToolUse", None, Some(IntegrationHookAction::Working)),
    hook_event(
        "PermissionRequest",
        None,
        Some(IntegrationHookAction::Blocked),
    ),
    hook_event(
        "PermissionResult",
        None,
        Some(IntegrationHookAction::Working),
    ),
    hook_event("SubagentStart", None, Some(IntegrationHookAction::Working)),
    hook_event("SubagentEnd", None, Some(IntegrationHookAction::Working)),
    hook_event("Interrupt", None, Some(IntegrationHookAction::Idle)),
    hook_event("AgentEnd", None, Some(IntegrationHookAction::Idle)),
    hook_event("Stop", None, Some(IntegrationHookAction::Idle)),
];

pub(crate) const fn hook_events(target: IntegrationTarget) -> &'static [IntegrationHookEvent] {
    match target {
        IntegrationTarget::Pi
        | IntegrationTarget::Omp
        | IntegrationTarget::Kilo
        | IntegrationTarget::Opencode => &[],
        IntegrationTarget::Claude => CLAUDE_HOOK_EVENTS,
        IntegrationTarget::Codex => CODEX_HOOK_EVENTS,
        IntegrationTarget::Cursor => CURSOR_HOOK_EVENTS,
        IntegrationTarget::Devin => DEVIN_HOOK_EVENTS,
        IntegrationTarget::AntigravityCli => ANTIGRAVITY_HOOK_EVENTS,
        IntegrationTarget::Mastracode => MASTRACODE_HOOK_EVENTS,
        IntegrationTarget::Copilot => COPILOT_HOOK_EVENTS,
        IntegrationTarget::Kimi => KIMI_HOOK_EVENTS,
        IntegrationTarget::Droid => DROID_HOOK_EVENTS,
        IntegrationTarget::Grok => GROK_HOOK_EVENTS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devin_registers_only_session_identity_events() {
        assert_eq!(
            hook_events(IntegrationTarget::Devin)
                .iter()
                .map(|event| event.event)
                .collect::<Vec<_>>(),
            ["SessionStart", "UserPromptSubmit"]
        );
    }
}
