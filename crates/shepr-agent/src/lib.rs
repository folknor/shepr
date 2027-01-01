//! Agent identity and facts that must agree across detection, integrations,
//! resume and presentation.

mod limits;
mod report;
pub mod resume;
mod state;

pub use report::{HookAuthorityClass, ReportOrigin, ReportOriginError};
pub use state::{AgentState, PresentedAgentState, StateChangeSeq};

use std::collections::HashMap;
use std::fmt;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize, de::Visitor};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionRefPolicy {
    Id,
    IdOrPath,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeArgs {
    FlagValue(&'static str),
    InlineFlag(&'static str),
    Subcommand(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResumeSupport {
    pub session_ref_policy: SessionRefPolicy,
    pub resume_args: ResumeArgs,
}

impl ResumeSupport {
    pub const fn new(session_ref_policy: SessionRefPolicy, resume_args: ResumeArgs) -> Self {
        Self {
            session_ref_policy,
            resume_args,
        }
    }
}

const CONVERSATION_FLAG: &str = "--conversation";

/// Session transitions and report requirements of an integration's event vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookSessionPolicy {
    pub replacement_starts: &'static [resume::AgentSessionStartSource],
    pub replace_without_start: bool,
    /// Whether state events from this integration are invalid without a session reference.
    pub state_requires_session_ref: bool,
    pub state_requires_current_session: bool,
    pub unsequenced_selection: bool,
}

impl HookSessionPolicy {
    const DEFAULT: Self = Self {
        replacement_starts: &[],
        replace_without_start: false,
        state_requires_session_ref: false,
        state_requires_current_session: false,
        unsequenced_selection: false,
    };
    // Claude's SessionStart sources are this list plus `startup`, and the
    // integration's hook matcher is built from it (shepr-integration's
    // `registration`), so the
    // sources Claude reports and the sources that replace stay one list.
    // Startup can name the first session of a tenure. A subsequent
    // startup cannot replace it. Other sources change the session in the
    // pane process. Both `--fork-session` and `/branch` switch it into the
    // fork (Claude Code reported these as `resume` before it added `fork`).
    // The payload does not say which kind of fork it is: a `/fork` background
    // copy, which leaves the original in the pane, and a conversation moved to
    // the background also report `fork`. Those run as background sessions
    // under Claude's supervisor, whose environment is built from the
    // dispatching shell's and so can carry the pane's variables. Claude marks
    // every background session process with `CLAUDE_JOB_DIR` and
    // `CLAUDE_CODE_SESSION_KIND=bg`, and the hook asset reports nothing when
    // `CLAUDE_JOB_DIR` is set or the session kind is `bg` or one of the
    // supervisor's own, so a `fork` that reaches this policy came from the
    // pane's own process. Panes scrub both variables, so a server started
    // from inside a background session does not silence its panes' hooks.
    const CLAUDE: Self = Self {
        replacement_starts: &[
            resume::AgentSessionStartSource::Resume,
            resume::AgentSessionStartSource::Clear,
            resume::AgentSessionStartSource::Compact,
            resume::AgentSessionStartSource::Fork,
        ],
        ..Self::DEFAULT
    };
    const CODEX: Self = Self {
        replacement_starts: &[
            resume::AgentSessionStartSource::Startup,
            resume::AgentSessionStartSource::Clear,
            resume::AgentSessionStartSource::Resume,
            resume::AgentSessionStartSource::Compact,
        ],
        state_requires_session_ref: true,
        state_requires_current_session: true,
        ..Self::DEFAULT
    };
    const MASTRACODE: Self = Self {
        replacement_starts: &[resume::AgentSessionStartSource::Startup],
        state_requires_session_ref: true,
        ..Self::DEFAULT
    };
    const KILO: Self = Self {
        replacement_starts: &[resume::AgentSessionStartSource::Startup],
        state_requires_session_ref: true,
        ..Self::DEFAULT
    };
    const OPENCODE: Self = Self {
        replacement_starts: &[resume::AgentSessionStartSource::Select],
        unsequenced_selection: true,
        state_requires_session_ref: true,
        ..Self::DEFAULT
    };
    const PI: Self = Self {
        replacement_starts: &[
            resume::AgentSessionStartSource::New,
            resume::AgentSessionStartSource::Resume,
            resume::AgentSessionStartSource::Fork,
        ],
        state_requires_session_ref: true,
        ..Self::DEFAULT
    };
    const GROK: Self = Self {
        replacement_starts: &[
            resume::AgentSessionStartSource::New,
            resume::AgentSessionStartSource::Load,
        ],
        ..Self::DEFAULT
    };
    const OMP: Self = Self {
        replacement_starts: &[
            resume::AgentSessionStartSource::Startup,
            resume::AgentSessionStartSource::New,
            resume::AgentSessionStartSource::Resume,
            resume::AgentSessionStartSource::Fork,
        ],
        state_requires_session_ref: true,
        ..Self::DEFAULT
    };
    const ANTIGRAVITY: Self = Self {
        replace_without_start: true,
        ..Self::DEFAULT
    };
    // A recognized Kimi SessionStart is an explicit selection, never a state
    // report claiming a different session in the same live process.
    const KIMI: Self = Self {
        replacement_starts: &[
            resume::AgentSessionStartSource::Startup,
            resume::AgentSessionStartSource::New,
            resume::AgentSessionStartSource::Clear,
            resume::AgentSessionStartSource::Resume,
            resume::AgentSessionStartSource::Fork,
            resume::AgentSessionStartSource::Compact,
        ],
        state_requires_session_ref: true,
        ..Self::DEFAULT
    };
    pub fn allows_replacement(self, start: resume::ReportedSessionStart) -> bool {
        match start {
            resume::ReportedSessionStart::Omitted => self.replace_without_start,
            resume::ReportedSessionStart::Known(start) => self.replacement_starts.contains(&start),
            resume::ReportedSessionStart::Unrecognized => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentDescriptor {
    /// The agent-owned override for its config directory.
    pub config_dir_override: Option<shepr_core::env::EnvVar>,
    /// Markers of an enclosing agent session, removed from fresh panes.
    pub session_markers: &'static [shepr_core::env::ChildEnv],
    pub agent: Agent,
    pub label: &'static str,
    pub aliases: &'static [&'static str],
    pub executable: &'static str,
    pub integration: Option<IntegrationDescriptor>,
    pub resume_support: Option<ResumeSupport>,
}

// The row order defines both discriminants and descriptor indices. Each
// optional target declares its inverse and exact wire spelling here too.
// Executable aliases and config labels never participate in source parsing.
macro_rules! agents {
    ($($agent:ident $(=> $target:ident($source:literal, $cap:ident, $policy:ident))?
        { $($field:ident: $value:expr,)* }
    )*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[repr(usize)]
        pub enum Agent { $($agent,)* }

        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum IntegrationTarget { $($($target,)?)* }

        impl IntegrationTarget {
            pub const fn agent(self) -> Agent {
                match self { $($(Self::$target => Agent::$agent,)?)* }
            }

            pub const fn source(self) -> &'static str {
                match self { $($(Self::$target => $source,)?)* }
            }

            pub const fn integration(self) -> IntegrationDescriptor {
                match self {
                    $($(Self::$target => IntegrationDescriptor {
                        target: self,
                        capability: IntegrationCapability::$cap,
                        session_policy: HookSessionPolicy::$policy,
                    },)?)*
                }
            }
        }

        pub const AGENTS: [AgentDescriptor; [$(Agent::$agent,)*].len()] = [
            $(AgentDescriptor {
                agent: Agent::$agent,
                integration: agents!(@integration $($target)?),
                $($field: $value,)*
            },)*
        ];
    };
    (@integration) => { None };
    (@integration $target:ident) => { Some(IntegrationTarget::$target.integration()) };
}

agents! {
    Pi => Pi("shepr:pi", FullLifecycle, PI) {
        config_dir_override: Some(shepr_core::env::EnvVar::PiCodingAgentDir),
        session_markers: &[],
        label: "pi",
        aliases: &[],
        executable: "pi",
        resume_support: Some(ResumeSupport::new(
            SessionRefPolicy::IdOrPath,
            ResumeArgs::FlagValue("--session"),
        )),
    }
    Claude => Claude("shepr:claude", ScreenOwnedSession, CLAUDE) {
        config_dir_override: Some(shepr_core::env::ConfigRoot::Claude.variable()),
        session_markers: &[
            shepr_core::env::ChildEnv::ClaudeCode,
            shepr_core::env::ChildEnv::ClaudeCodeChildSession,
            shepr_core::env::ChildEnv::ClaudeCodeSessionId,
            shepr_core::env::ChildEnv::ClaudeCodeMessagingToken,
            shepr_core::env::ChildEnv::ClaudeJobDir,
            shepr_core::env::ChildEnv::ClaudeCodeSessionKind,
        ],
        label: "claude",
        aliases: &["claude-code"],
        executable: "claude",
        resume_support: Some(ResumeSupport::new(
            SessionRefPolicy::Id,
            ResumeArgs::FlagValue("--resume"),
        )),
    }
    Codex => Codex("shepr:codex", PartialState, CODEX) {
        config_dir_override: Some(shepr_core::env::ConfigRoot::Codex.variable()),
        session_markers: &[shepr_core::env::ChildEnv::CodexThreadId],
        label: "codex",
        aliases: &[],
        executable: "codex",
        resume_support: Some(ResumeSupport::new(
            SessionRefPolicy::Id,
            ResumeArgs::Subcommand("resume"),
        )),
    }
    Gemini {
        config_dir_override: None,
        session_markers: &[],
        label: "gemini",
        aliases: &[],
        executable: "gemini",
        resume_support: None,
    }
    Cursor => Cursor("shepr:cursor", ScreenOwnedSession, DEFAULT) {
        config_dir_override: Some(shepr_core::env::EnvVar::CursorConfigDir),
        session_markers: &[],
        label: "cursor",
        aliases: &["cursor-agent"],
        executable: "cursor-agent",
        resume_support: Some(ResumeSupport::new(
            SessionRefPolicy::Id,
            ResumeArgs::FlagValue("--resume"),
        )),
    }
    Devin => Devin("shepr:devin", ScreenOwnedSession, DEFAULT) {
        config_dir_override: None,
        session_markers: &[],
        label: "devin",
        aliases: &["devin-cli", "devin cli"],
        executable: "devin",
        resume_support: Some(ResumeSupport::new(
            SessionRefPolicy::Id,
            ResumeArgs::FlagValue("--resume"),
        )),
    }
    Antigravity => AntigravityCli("shepr:agy", IdentityOnly, ANTIGRAVITY) {
        config_dir_override: Some(shepr_core::env::EnvVar::AntigravityCliConfigDir),
        session_markers: &[],
        label: "agy",
        aliases: &["antigravity", "antigravity-cli"],
        executable: "agy",
        resume_support: Some(ResumeSupport::new(
            SessionRefPolicy::Id,
            ResumeArgs::FlagValue(CONVERSATION_FLAG),
        )),
    }
    Cline {
        config_dir_override: None,
        session_markers: &[],
        label: "cline",
        aliases: &[".cline"],
        executable: "cline",
        resume_support: None,
    }
    Omp => Omp("shepr:omp", FullLifecycle, OMP) {
        config_dir_override: Some(shepr_core::env::EnvVar::PiConfigDir),
        session_markers: &[shepr_core::env::ChildEnv::Ompcode],
        label: "omp",
        aliases: &[],
        executable: "omp",
        resume_support: Some(ResumeSupport::new(
            SessionRefPolicy::IdOrPath,
            ResumeArgs::InlineFlag("--resume="),
        )),
    }
    Mastracode => Mastracode("shepr:mastracode", FullLifecycle, MASTRACODE) {
        config_dir_override: None,
        session_markers: &[],
        label: "mastracode",
        aliases: &["mastra-code", "mastra code"],
        executable: "mastracode",
        resume_support: Some(ResumeSupport::new(
            SessionRefPolicy::Id,
            ResumeArgs::FlagValue("--thread"),
        )),
    }
    OpenCode => Opencode("shepr:opencode", FullLifecycle, OPENCODE) {
        config_dir_override: Some(shepr_core::env::EnvVar::OpencodeConfigDir),
        session_markers: &[],
        label: "opencode",
        aliases: &["opencode2", "open-code"],
        executable: "opencode",
        resume_support: Some(ResumeSupport::new(
            SessionRefPolicy::Id,
            ResumeArgs::FlagValue("--session"),
        )),
    }
    GithubCopilot => Copilot("shepr:copilot", ScreenOwnedSession, DEFAULT) {
        config_dir_override: Some(shepr_core::env::EnvVar::CopilotHome),
        session_markers: &[],
        label: "copilot",
        aliases: &["github-copilot", "ghcs"],
        executable: "copilot",
        resume_support: Some(ResumeSupport::new(
            SessionRefPolicy::Id,
            ResumeArgs::InlineFlag("--resume="),
        )),
    }
    Kimi => Kimi("shepr:kimi", FullLifecycle, KIMI) {
        config_dir_override: Some(shepr_core::env::EnvVar::KimiCodeHome),
        session_markers: &[],
        label: "kimi",
        aliases: &["kimi-code", "kimi code"],
        executable: "kimi",
        resume_support: Some(ResumeSupport::new(
            SessionRefPolicy::Id,
            ResumeArgs::FlagValue("--session"),
        )),
    }
    Kiro {
        config_dir_override: None,
        session_markers: &[],
        label: "kiro",
        aliases: &["kiro-cli"],
        executable: "kiro-cli",
        resume_support: None,
    }
    Droid => Droid("shepr:droid", ScreenOwnedSession, DEFAULT) {
        config_dir_override: None,
        session_markers: &[],
        label: "droid",
        aliases: &[],
        executable: "droid",
        resume_support: Some(ResumeSupport::new(
            SessionRefPolicy::Id,
            ResumeArgs::FlagValue("--resume"),
        )),
    }
    Amp {
        config_dir_override: None,
        session_markers: &[],
        label: "amp",
        aliases: &["amp-local"],
        executable: "amp",
        resume_support: None,
    }
    Grok => Grok("shepr:grok", ScreenOwnedSession, GROK) {
        config_dir_override: Some(shepr_core::env::EnvVar::GrokHome),
        session_markers: &[],
        label: "grok",
        aliases: &["grok-build"],
        executable: "grok",
        resume_support: Some(ResumeSupport::new(
            SessionRefPolicy::Id,
            ResumeArgs::FlagValue("--resume"),
        )),
    }
    Kilo => Kilo("shepr:kilo", FullLifecycle, KILO) {
        config_dir_override: None,
        session_markers: &[],
        label: "kilo",
        aliases: &["kilo-code", "kilo code"],
        executable: "kilo",
        resume_support: Some(ResumeSupport::new(
            SessionRefPolicy::Id,
            ResumeArgs::FlagValue("--session"),
        )),
    }
    Qodercli {
        config_dir_override: Some(shepr_core::env::EnvVar::QoderConfigDir),
        session_markers: &[],
        label: "qodercli",
        aliases: &["qoderclicn", "qoder", "qodercn"],
        executable: "qodercli",
        resume_support: None,
    }
    Qwen {
        config_dir_override: Some(shepr_core::env::EnvVar::QwenHome),
        session_markers: &[],
        label: "qwen",
        aliases: &["qwen-code", "qwen code"],
        executable: "qwen",
        resume_support: None,
    }
    Letta {
        config_dir_override: None,
        session_markers: &[],
        label: "letta",
        aliases: &["letta-code", "letta code"],
        executable: "letta",
        resume_support: None,
    }
    Maki {
        config_dir_override: None,
        session_markers: &[],
        label: "maki",
        aliases: &[],
        executable: "maki",
        resume_support: None,
    }
    Muse {
        config_dir_override: None,
        session_markers: &[],
        label: "muse",
        aliases: &["muse-code", "muse-cli"],
        executable: "muse",
        resume_support: None,
    }
}

/// The four installed integration classes; absence is the fifth capability class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntegrationCapability {
    ScreenOwnedSession,
    IdentityOnly,
    PartialState,
    FullLifecycle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntegrationDescriptor {
    target: IntegrationTarget,
    pub capability: IntegrationCapability,
    session_policy: HookSessionPolicy,
}

impl AgentDescriptor {
    pub const fn hook_session_policy(&self) -> HookSessionPolicy {
        match self.integration {
            Some(integration) => integration.session_policy,
            None => HookSessionPolicy::DEFAULT,
        }
    }
}

impl Agent {
    pub fn all() -> impl ExactSizeIterator<Item = Self> {
        AGENTS.iter().map(|descriptor| descriptor.agent)
    }

    pub const fn descriptor(self) -> &'static AgentDescriptor {
        &AGENTS[self as usize]
    }

    pub const fn label(self) -> &'static str {
        self.descriptor().label
    }

    pub const fn executable(self) -> &'static str {
        self.descriptor().executable
    }

    /// Whether a dictation into this agent's empty composer may end in Enter.
    /// Independent of the interrupt key and the display name. The window's
    /// hint and the server's admission use this ceiling. Detection must still
    /// locate the live composer on the particular screen, and a server test
    /// holds its composers and this list together.
    pub const fn supports_dictation_enter(self) -> bool {
        matches!(self, Self::Claude | Self::Codex)
    }

    pub const fn integration_target(self) -> Option<IntegrationTarget> {
        match self.descriptor().integration {
            Some(integration) => Some(integration.target),
            None => None,
        }
    }

    pub const fn integration_source(self) -> Option<&'static str> {
        match self.integration_target() {
            Some(target) => Some(target.source()),
            None => None,
        }
    }

    pub fn parse_label(value: &str) -> Option<Self> {
        // `parse_agent_label` normalizes case and executable suffixes before
        // reaching this lookup. Avoid another allocation on the /proc process
        // probe path.
        let value = value.trim();
        let value = value
            .rsplit('/')
            .find(|component| !component.is_empty())
            .unwrap_or(value);
        agent_name_lookup()
            .get(value)
            .copied()
            .or_else(|| muse_versioned_binary(value).then_some(Self::Muse))
    }

    pub fn parse_canonical_label(value: &str) -> Option<Self> {
        Self::all().find(|agent| agent.label() == value)
    }

    pub fn parse_source(value: &str) -> Option<Self> {
        Self::all().find(|agent| agent.integration_source() == Some(value))
    }
}

/// Shared suffixes accepted by agent lookup and runtime classification.
pub const AGENT_EXECUTABLE_SUFFIXES: &[&str] = &[".exe", ".js"];

/// The agent a label, alias or executable name names, ignoring case,
/// surrounding whitespace, leading path components and an `.exe` or `.js`
/// suffix. [`Agent::parse_canonical_label`] accepts canonical labels only.
pub fn parse_agent_label(agent: &str) -> Option<Agent> {
    let name = normalized_agent_lookup_name(agent);
    Agent::parse_label(&name)
}

/// The lookup spelling of an agent name: trimmed, lowercased and without an
/// `.exe` or `.js` suffix.
pub fn normalized_agent_lookup_name(name: &str) -> String {
    let mut name = name.trim().to_lowercase();
    // opencode's npm package names its native binary `opencode.exe` on every platform.
    for suffix in AGENT_EXECUTABLE_SUFFIXES.iter().copied() {
        if name.ends_with(suffix) {
            name.truncate(name.len() - suffix.len());
            break;
        }
    }
    name
}

fn agent_name_lookup() -> &'static HashMap<&'static str, Agent> {
    static LOOKUP: OnceLock<HashMap<&'static str, Agent>> = OnceLock::new();
    LOOKUP.get_or_init(|| {
        let mut names = HashMap::new();
        for agent in Agent::all() {
            let descriptor = agent.descriptor();
            names.insert(descriptor.label, agent);
            for alias in descriptor.aliases {
                names.insert(*alias, agent);
            }
        }
        names
    })
}

fn muse_versioned_binary(value: &str) -> bool {
    value
        .strip_prefix("muse-bin-")
        .is_some_and(|version| version.starts_with(|c: char| c.is_ascii_digit()))
}

impl IntegrationTarget {
    pub fn all() -> impl Iterator<Item = Self> {
        Agent::all().filter_map(Agent::integration_target)
    }

    pub const fn label(self) -> &'static str {
        self.agent().label()
    }
}

/// The reporting identity of a bundled integration: its `shepr:`-prefixed
/// source string, which names exactly one agent. shepr accepts reports and
/// saved session identities from no other source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AgentSource(IntegrationTarget);

impl AgentSource {
    pub const fn new(target: IntegrationTarget) -> Self {
        Self(target)
    }

    /// The bundled integration whose source string is exactly `value`.
    pub fn parse(value: &str) -> Option<Self> {
        Agent::parse_source(value)
            .and_then(Agent::integration_target)
            .map(Self)
    }

    pub const fn as_str(self) -> &'static str {
        self.0.source()
    }

    pub const fn target(self) -> IntegrationTarget {
        self.0
    }

    pub const fn agent(self) -> Agent {
        self.0.agent()
    }
}

impl fmt::Display for Agent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

impl fmt::Display for AgentSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for Agent {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.label())
    }
}

impl<'de> Deserialize<'de> for Agent {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct AgentVisitor;
        impl Visitor<'_> for AgentVisitor {
            type Value = Agent;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a canonical agent label")
            }
            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Agent::parse_canonical_label(value)
                    .ok_or_else(|| E::custom(format!("unknown agent label: {value}")))
            }
        }
        deserializer.deserialize_str(AgentVisitor)
    }
}

impl Serialize for AgentSource {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for AgentSource {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct SourceVisitor;
        impl Visitor<'_> for SourceVisitor {
            type Value = AgentSource;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a bundled integration source string")
            }
            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                AgentSource::parse(value)
                    .ok_or_else(|| E::custom(format!("unsupported agent source: {value}")))
            }
        }
        deserializer.deserialize_str(SourceVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_sources_round_trip_with_nonempty_names() {
        for target in IntegrationTarget::all() {
            let source = AgentSource::new(target);
            assert_eq!(target.source(), format!("shepr:{}", target.label()));
            assert!(!source.as_str().is_empty());
            assert_eq!(AgentSource::parse(source.as_str()), Some(source));
            assert_eq!(target.agent().integration_source(), Some(target.source()));
            let json = serde_json::to_string(&source).expect("serialize source");
            assert_eq!(
                serde_json::from_str::<AgentSource>(&json).expect("deserialize source"),
                source
            );
        }
    }

    #[test]
    fn descriptors_are_the_domain_source_for_agent_views() {
        let agents = Agent::all().collect::<Vec<_>>();
        assert_eq!(AGENTS.len(), agents.len());
        for (index, descriptor) in AGENTS.iter().enumerate() {
            let agent = agents[index];
            assert_eq!(descriptor.agent, agent);
            assert_eq!(agent.descriptor(), descriptor);
            assert_eq!(Agent::parse_canonical_label(descriptor.label), Some(agent));
            assert_eq!(Agent::parse_label(descriptor.label), Some(agent));
            if let Some(target) = agent.integration_target() {
                assert_eq!(target.agent(), agent);
                assert_eq!(target.label(), descriptor.label);
                assert!(agent.integration_source().is_some());
            }
            // Official sources identify installable integration targets.
            if let Some(source) = agent.integration_source() {
                assert_eq!(
                    AgentSource::parse(source),
                    agent.integration_target().map(AgentSource::new)
                );
            }
        }
        assert_eq!(
            IntegrationTarget::all().count(),
            Agent::all()
                .filter(|agent| agent.integration_target().is_some())
                .count()
        );
    }

    #[test]
    fn integration_classes_preserve_authority_for_every_agent() {
        use IntegrationCapability::{
            FullLifecycle, IdentityOnly, PartialState, ScreenOwnedSession,
        };
        let expected = [
            (Agent::Pi, Some(FullLifecycle)),
            (Agent::Claude, Some(ScreenOwnedSession)),
            (Agent::Codex, Some(PartialState)),
            (Agent::Gemini, None),
            (Agent::Cursor, Some(ScreenOwnedSession)),
            (Agent::Devin, Some(ScreenOwnedSession)),
            (Agent::Antigravity, Some(IdentityOnly)),
            (Agent::Cline, None),
            (Agent::Omp, Some(FullLifecycle)),
            (Agent::Mastracode, Some(FullLifecycle)),
            (Agent::OpenCode, Some(FullLifecycle)),
            (Agent::GithubCopilot, Some(ScreenOwnedSession)),
            (Agent::Kimi, Some(FullLifecycle)),
            (Agent::Kiro, None),
            (Agent::Droid, Some(ScreenOwnedSession)),
            (Agent::Amp, None),
            (Agent::Grok, Some(ScreenOwnedSession)),
            (Agent::Kilo, Some(FullLifecycle)),
            (Agent::Qodercli, None),
            (Agent::Qwen, None),
            (Agent::Letta, None),
            (Agent::Maki, None),
            (Agent::Muse, None),
        ];
        assert_eq!(expected.len(), AGENTS.len());
        for descriptor in &AGENTS {
            let expected = expected
                .iter()
                .find_map(|(agent, capability)| (*agent == descriptor.agent).then_some(*capability))
                .expect("every agent has an expected integration capability");
            assert_eq!(
                descriptor
                    .integration
                    .map(|integration| integration.capability),
                expected
            );
            let authority = match expected {
                Some(ScreenOwnedSession | IdentityOnly) => Some(HookAuthorityClass::SessionOnly),
                Some(FullLifecycle) => Some(HookAuthorityClass::FullLifecycle),
                Some(PartialState) => Some(HookAuthorityClass::PartialState),
                None => None,
            };
            assert_eq!(
                descriptor
                    .integration
                    .map(|integration| integration.authority_class()),
                authority,
                "{}",
                descriptor.label
            );
        }
    }

    #[test]
    fn agent_specific_policies_follow_the_descriptor() {
        assert_eq!(
            Agent::Antigravity.integration_target(),
            Some(IntegrationTarget::AntigravityCli)
        );
        assert_eq!(Agent::Antigravity.label(), "agy");
        assert_eq!(Agent::Antigravity.integration_source(), Some("shepr:agy"));
    }

    #[test]
    fn parse_known_agent_labels() {
        // Canonical labels are covered for every agent by the round-trip test below.
        assert_eq!(parse_agent_label("pi"), Some(Agent::Pi));
        assert_eq!(parse_agent_label("claude"), Some(Agent::Claude));
        assert_eq!(parse_agent_label("cursor-agent"), Some(Agent::Cursor));
        assert_eq!(parse_agent_label("devin-cli"), Some(Agent::Devin));
        assert_eq!(parse_agent_label("agy"), Some(Agent::Antigravity));
        assert_eq!(parse_agent_label("antigravity"), Some(Agent::Antigravity));
        assert_eq!(parse_agent_label("omp"), Some(Agent::Omp));
        assert_eq!(parse_agent_label("mastracode"), Some(Agent::Mastracode));
        assert_eq!(parse_agent_label("mastra code"), Some(Agent::Mastracode));
        assert_eq!(parse_agent_label("opencode.exe"), Some(Agent::OpenCode));
        assert_eq!(parse_agent_label("copilot"), Some(Agent::GithubCopilot));
        assert_eq!(parse_agent_label("kimi-code"), Some(Agent::Kimi));
        assert_eq!(
            parse_agent_label("github-copilot"),
            Some(Agent::GithubCopilot)
        );
        assert_eq!(parse_agent_label("amp-local"), Some(Agent::Amp));
        assert_eq!(parse_agent_label("kiro-cli"), Some(Agent::Kiro));
        assert_eq!(parse_agent_label("grok-build"), Some(Agent::Grok));
        assert_eq!(parse_agent_label("qwen-code"), Some(Agent::Qwen));
        assert_eq!(parse_agent_label("letta-code"), Some(Agent::Letta));
        assert_eq!(parse_agent_label("maki"), Some(Agent::Maki));
        assert_eq!(parse_agent_label("kilo-code"), Some(Agent::Kilo));
    }

    #[test]
    fn every_agent_label_round_trips_through_canonical_and_alias_parsers() {
        for agent in Agent::all() {
            let label = agent.label();
            assert_eq!(Agent::parse_canonical_label(label), Some(agent));
            assert_eq!(parse_agent_label(label), Some(agent));
        }
    }

    #[test]
    fn every_agent_has_a_canonical_interactive_executable() {
        let expected = [
            (Agent::Pi, "pi"),
            (Agent::Claude, "claude"),
            (Agent::Codex, "codex"),
            (Agent::Gemini, "gemini"),
            (Agent::Cursor, "cursor-agent"),
            (Agent::Devin, "devin"),
            (Agent::Antigravity, "agy"),
            (Agent::Cline, "cline"),
            (Agent::Omp, "omp"),
            (Agent::Mastracode, "mastracode"),
            (Agent::OpenCode, "opencode"),
            (Agent::GithubCopilot, "copilot"),
            (Agent::Kimi, "kimi"),
            (Agent::Kiro, "kiro-cli"),
            (Agent::Droid, "droid"),
            (Agent::Amp, "amp"),
            (Agent::Grok, "grok"),
            (Agent::Kilo, "kilo"),
            (Agent::Qodercli, "qodercli"),
            (Agent::Qwen, "qwen"),
            (Agent::Letta, "letta"),
            (Agent::Maki, "maki"),
            (Agent::Muse, "muse"),
        ];
        assert_eq!(expected.len(), Agent::all().len());
        for (agent, executable) in expected {
            assert_eq!(agent.executable(), executable);
        }
    }

    #[test]
    fn canonical_agent_labels_are_strict() {
        assert_eq!(Agent::parse_canonical_label("claude-code"), None);
        assert_eq!(Agent::parse_canonical_label("Pi"), None);
        assert_eq!(Agent::parse_canonical_label(" pi "), None);
        assert_eq!(Agent::parse_canonical_label("opencode.exe"), None);
    }
}
