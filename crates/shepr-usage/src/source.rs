//! Usage receives discovered directories. The server selects them from
//! registered environment values before handing them to the worker.

use std::path::PathBuf;

/// The agent whose subscription limits are tracked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Provider {
    Claude,
    Codex,
}

impl Provider {
    pub const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    /// The credentials file inside the config directory.
    pub(crate) fn credentials_file(self) -> &'static str {
        match self {
            Self::Claude => ".credentials.json",
            Self::Codex => "auth.json",
        }
    }

    pub(crate) fn tag(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub(crate) fn from_tag(tag: &str) -> Option<Self> {
        match tag {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            _ => None,
        }
    }
}

/// How a source was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SourceOrigin {
    /// From the server's own environment.
    Server,
    /// From a running agent's environment.
    Agent,
    /// Seen before and remembered on this host.
    Remembered,
}

/// One discovered credentials location. The path is kept as discovered,
/// never canonicalized, so a symlink retarget is observed as such.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceLocator {
    pub provider: Provider,
    pub directory: PathBuf,
}

impl SourceLocator {
    pub(crate) fn credentials_path(&self) -> PathBuf {
        self.directory.join(self.provider.credentials_file())
    }
}

/// A source with how it was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredSource {
    pub locator: SourceLocator,
    pub origin: SourceOrigin,
}

private_debug!(SourceLocator);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_omits_the_directory() {
        let locator = SourceLocator {
            provider: Provider::Claude,
            directory: "/private-sentinel".into(),
        };
        assert!(!format!("{locator:?}").contains("private-sentinel"));
    }
}
