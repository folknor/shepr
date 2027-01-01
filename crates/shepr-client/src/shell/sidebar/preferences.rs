//! The sidebar chrome remembered across launches, and its file: an atomic
//! replace for each store and a write probe at startup. Failures stay typed
//! until they are presented: a failed store becomes the endpoint error banner,
//! a failed probe the launch error.

use std::{
    io::{self, Read},
    path::{Path, PathBuf},
};

use shepr_platform::publish_file::{PublishTarget, prepare_private, publish_private};

use serde::{Deserialize, Serialize};

use crate::limits::MAX_SIDEBAR_STATE_BYTES;
use crate::shell::state::{ClientShellInput, ClientShellState};

/// Sidebar chrome changed by hand, remembered by the client across launches.
/// One file per local server socket, whichever endpoint is presented.
///
/// Two of these values also have `[ui]` config keys (`sidebar_width`,
/// `sidebar_start_collapsed`). The documented key wins: a remembered value is
/// used only while its key is absent from client.toml, and is neither loaded
/// nor stored once the key is set. Manual changes still apply for the rest of
/// the session either way. The agent panel sort has no key; it is always
/// remembered.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(in crate::shell) struct ClientChromePreferences {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::shell) sidebar_width: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::shell) sidebar_section_split:
        Option<crate::shell::sidebar::sidebar_tokens::SectionSplit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::shell) sidebar_collapsed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::shell) agent_panel_sort:
        Option<crate::shell::sidebar::agent_sidebar::AgentPanelSort>,
    /// Which of the values above client.toml sets. Taken from the config at
    /// launch, never from the file.
    #[serde(skip)]
    pub(in crate::shell) configured: ConfiguredChrome,
}

/// Which remembered chrome values have a `[ui]` key set in client.toml.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::shell) struct ConfiguredChrome {
    pub(in crate::shell) sidebar_width: bool,
    pub(in crate::shell) sidebar_collapsed: bool,
}

impl ConfiguredChrome {
    pub(in crate::shell) fn from_validated_config(
        config: &shepr_config::ValidatedClientConfig,
    ) -> Self {
        let ui = config.ui();
        Self {
            sidebar_width: ui.sidebar_width_is_explicit(),
            sidebar_collapsed: ui.sidebar_start_collapsed_is_explicit(),
        }
    }
}

impl ClientChromePreferences {
    /// These preferences with every value client.toml owns dropped.
    pub(in crate::shell) fn without_configured(mut self, configured: ConfiguredChrome) -> Self {
        if configured.sidebar_width {
            self.sidebar_width = None;
        }
        if configured.sidebar_collapsed {
            self.sidebar_collapsed = None;
        }
        self.configured = configured;
        self
    }
}

/// Why the startup probe found the preferences location unusable.
#[derive(Debug)]
pub(crate) enum PreferencesProbeError {
    /// The path has no parent directory or no file name.
    InvalidPath {
        path: PathBuf,
    },
    CreateDirectory {
        directory: PathBuf,
        source: io::Error,
    },
    Destination {
        path: PathBuf,
        source: io::Error,
    },
    /// A file could not be written beside the state.
    Write {
        path: PathBuf,
        source: io::Error,
    },
}

impl PreferencesProbeError {
    fn kind(&self) -> io::ErrorKind {
        match self {
            Self::InvalidPath { .. } => io::ErrorKind::InvalidInput,
            Self::CreateDirectory { source, .. }
            | Self::Destination { source, .. }
            | Self::Write { source, .. } => source.kind(),
        }
    }
}

impl std::fmt::Display for PreferencesProbeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPath { path } => {
                write!(f, "invalid client shell state path: {}", path.display())
            }
            Self::CreateDirectory { directory, source } => write!(
                f,
                "failed to create client shell state directory {}: {source}",
                directory.display()
            ),
            Self::Destination { path, source } => {
                write!(
                    f,
                    "failed to inspect client shell state {}: {source}",
                    path.display()
                )
            }
            Self::Write { path, source } => write!(
                f,
                "failed to write beside client shell state {}: {source}",
                path.display()
            ),
        }
    }
}

// Display includes nested causes, so leave the source chain empty to avoid repeating them.
impl std::error::Error for PreferencesProbeError {}

/// The launch reports a probe failure as an IO failure of its kind.
impl From<PreferencesProbeError> for io::Error {
    fn from(error: PreferencesProbeError) -> Self {
        io::Error::new(error.kind(), error)
    }
}

/// Why remembered chrome could not be stored.
#[derive(Debug)]
pub(in crate::shell) enum PreferencesStoreError {
    /// The path has no parent directory or no file name.
    InvalidPath {
        path: PathBuf,
    },
    CreateDirectory(io::Error),
    Encode(serde_json::Error),
    Lock(io::Error),
    Read(io::Error),
    Publish(io::Error),
}

impl PreferencesStoreError {
    /// What was being done. With the kind it is what the log keeps; the path
    /// and the full error are only for the operator.
    fn stage(&self) -> &'static str {
        match self {
            Self::InvalidPath { .. } => "locate client shell state",
            Self::CreateDirectory(_) => "create client shell state directory",
            Self::Encode(_) => "encode client shell state",
            Self::Lock(_) => "lock client shell state directory",
            Self::Read(_) => "read client shell state",
            Self::Publish(_) => "replace client shell state",
        }
    }

    fn kind(&self) -> io::ErrorKind {
        match self {
            Self::InvalidPath { .. } => io::ErrorKind::InvalidInput,
            Self::Encode(_) => io::ErrorKind::InvalidData,
            Self::CreateDirectory(error)
            | Self::Lock(error)
            | Self::Read(error)
            | Self::Publish(error) => error.kind(),
        }
    }
}

impl std::fmt::Display for PreferencesStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let error: &dyn std::fmt::Display = match self {
            Self::InvalidPath { path } => {
                return write!(f, "invalid state path {}", path.display());
            }
            Self::Encode(error) => error,
            Self::CreateDirectory(error)
            | Self::Lock(error)
            | Self::Read(error)
            | Self::Publish(error) => error,
        };
        write!(f, "failed to {}: {error}", self.stage())
    }
}

// Display includes nested causes, so leave the source chain empty to avoid repeating them.
impl std::error::Error for PreferencesStoreError {}

pub(in crate::shell) fn path_for_local_endpoint(state_dir: &Path, socket_path: &Path) -> PathBuf {
    let hash =
        crate::shell::presentation::topology::fnv1a64(socket_path.to_string_lossy().as_bytes());
    state_dir
        .join("client-shell")
        .join(format!("local-{hash:016x}.json"))
}

pub(in crate::shell) fn load(path: &Path) -> Option<ClientChromePreferences> {
    match read_preferences(path) {
        Ok(value) => value,
        Err(error) => {
            shepr_platform::structured_log!(
                WARN, event = client.preferences_read, outcome = Error,
                error_kind = ?error.kind(),
                "failed to read client chrome preferences; using defaults"
            );
            None
        }
    }
}

fn regular(path: &Path) -> io::Result<Option<std::fs::File>> {
    match shepr_platform::open_regular_file(path) {
        Ok(Ok(file)) => Ok(Some(file)),
        Ok(Err(_)) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_preferences(path: &Path) -> io::Result<Option<ClientChromePreferences>> {
    let Some(file) = regular(path)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(MAX_SIDEBAR_STATE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SIDEBAR_STATE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "sidebar state is too large",
        ));
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

pub(in crate::shell) fn probe_writable(path: &Path) -> Result<(), PreferencesProbeError> {
    let invalid_path = || PreferencesProbeError::InvalidPath {
        path: path.to_path_buf(),
    };
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(invalid_path)?;
    std::fs::create_dir_all(parent).map_err(|source| PreferencesProbeError::CreateDirectory {
        directory: parent.to_path_buf(),
        source,
    })?;
    regular(path).map_err(|source| PreferencesProbeError::Destination {
        path: path.to_owned(),
        source,
    })?;
    // Prepared like a store and dropped before it is published.
    prepare_private(
        path,
        &mut io::empty(),
        0o600,
        PublishTarget::ReplaceExisting,
    )
    .map(drop)
    .map_err(|source| PreferencesProbeError::Write {
        path: path.to_owned(),
        source,
    })
}

fn merge_store(
    path: &Path,
    previous: &ClientChromePreferences,
    current: &ClientChromePreferences,
) -> Result<(), PreferencesStoreError> {
    use PreferencesStoreError as Error;
    let parent = path.parent().ok_or_else(|| Error::InvalidPath {
        path: path.to_owned(),
    })?;
    std::fs::create_dir_all(parent).map_err(Error::CreateDirectory)?;
    // The directory inode survives atomic replacement of any record inside it.
    let directory = std::fs::File::open(parent).map_err(Error::Lock)?;
    directory.lock().map_err(Error::Lock)?;
    let mut merged = match read_preferences(path) {
        Ok(value) => value.unwrap_or_default(),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            ClientChromePreferences::default()
        }
        Err(error) => return Err(Error::Read(error)),
    };
    if previous.sidebar_width != current.sidebar_width {
        merged.sidebar_width = current.sidebar_width;
    }
    if previous.sidebar_collapsed != current.sidebar_collapsed {
        merged.sidebar_collapsed = current.sidebar_collapsed;
    }
    if previous.sidebar_section_split != current.sidebar_section_split {
        merged.sidebar_section_split = current.sidebar_section_split;
    }
    if previous.agent_panel_sort != current.agent_panel_sort {
        merged.agent_panel_sort = current.agent_panel_sort;
    }
    let content = serde_json::to_vec_pretty(&merged.without_configured(current.configured))
        .map_err(Error::Encode)?;
    // Not reported when only the directory sync failed: the file is in place.
    publish_private(
        path,
        &mut content.as_slice(),
        0o600,
        PublishTarget::ReplaceExisting,
    )
    .map(drop)
    .map_err(Error::Publish)
}

impl ClientShellState {
    pub(in crate::shell) fn persist_chrome_preferences(&mut self, outcome: &mut ClientShellInput) {
        let Some(path) = self.config.preferences_path.as_deref() else {
            return;
        };
        let preferences = ClientChromePreferences {
            agent_panel_sort: self.agent_panel_sort_chrome.remembered_value(),
            ..self.chrome.preferences()
        }
        // A width or collapse state client.toml sets is only a session change:
        // storing it would bring it back if the key were later removed.
        .without_configured(self.config.preferences.configured);
        if let Err(error) = merge_store(path, &self.chrome.last_saved, &preferences) {
            shepr_platform::structured_log!(
                WARN, event = client.preferences_write, outcome = Error,
                stage = error.stage(), error_kind = ?error.kind(), "failed to save sidebar preferences"
            );
            let message = format!("{}: {error}", path.display());
            self.set_endpoint_error(message, self.now);
            outcome.repaint = true;
        } else {
            self.chrome.last_saved = preferences;
        }
    }
}

#[cfg(test)]
pub(in crate::shell) fn store(
    path: &Path,
    preferences: &ClientChromePreferences,
) -> Result<(), PreferencesStoreError> {
    merge_store(path, &ClientChromePreferences::default(), preferences)
}

#[cfg(test)]
mod tests {
    use super::Path;
    use super::{
        ClientChromePreferences, ConfiguredChrome, PreferencesProbeError, PreferencesStoreError,
        load, path_for_local_endpoint, probe_writable, store,
    };
    use shepr_test_fixtures::*;

    #[test]
    fn stale_clients_merge_independent_edits_and_resets() {
        let scratch = shepr_test_support::ScratchDir::new("prefs-merge");
        let path = scratch.join("state.json");
        let empty = ClientChromePreferences::default();
        let width = ClientChromePreferences {
            sidebar_width: Some(30),
            ..Default::default()
        };
        let split = crate::shell::sidebar::sidebar_tokens::SectionSplit::new(0.3);
        let order = ClientChromePreferences {
            agent_panel_sort: Some(crate::shell::sidebar::agent_sidebar::AgentPanelSort::Priority),
            sidebar_section_split: split,
            ..Default::default()
        };
        super::merge_store(&path, &empty, &order).expect("first client");
        super::merge_store(&path, &empty, &width).expect("second client");
        let saved = load(&path).expect("merged");
        assert_eq!(saved.sidebar_width, Some(30));
        assert_eq!(saved.agent_panel_sort, order.agent_panel_sort);
        assert_eq!(saved.sidebar_section_split, split);
        super::merge_store(&path, &width, &empty).expect("reset");
        let saved = load(&path).expect("reset state");
        assert_eq!(saved.sidebar_width, None);
        assert_eq!(saved.agent_panel_sort, order.agent_panel_sort);
    }

    #[test]
    fn oversized_and_nonregular_records_are_rejected_and_the_probe_leaves_nothing() {
        let scratch = shepr_test_support::ScratchDir::new("prefs-probe");
        let path = scratch.join("state.json");
        probe_writable(&path).expect("writable");
        assert_eq!(std::fs::read_dir(scratch.path()).expect("list").count(), 0);
        std::fs::write(&path, vec![b' '; 65536]).expect("oversized record");
        assert!(super::read_preferences(&path).is_err());
        assert!(probe_writable(scratch.path()).is_err());
        assert!(load(scratch.path()).is_none());
    }

    #[test]
    fn endpoint_paths_are_stable_and_distinct() {
        let scratch = shepr_test_support::ScratchDir::new("preferences");
        let first = path_for_local_endpoint(scratch.path(), Path::new("/run/shepr/one.sock"));
        let again = path_for_local_endpoint(scratch.path(), Path::new("/run/shepr/one.sock"));
        let second = path_for_local_endpoint(scratch.path(), Path::new("/run/shepr/two.sock"));
        assert_eq!(first, again);
        assert_ne!(first, second);
    }

    #[test]
    fn configured_chrome_drops_only_the_values_config_owns() {
        let remembered = || ClientChromePreferences {
            sidebar_width: Some(31),
            sidebar_section_split: crate::shell::sidebar::sidebar_tokens::SectionSplit::new(0.3),
            sidebar_collapsed: Some(true),
            agent_panel_sort: Some(crate::shell::sidebar::agent_sidebar::AgentPanelSort::Priority),
            configured: ConfiguredChrome::default(),
        };

        let untouched = remembered().without_configured(ConfiguredChrome::default());
        assert_eq!(untouched.sidebar_width, Some(31));
        assert_eq!(untouched.sidebar_collapsed, Some(true));

        let configured = ConfiguredChrome {
            sidebar_width: true,
            sidebar_collapsed: true,
        };
        let owned = remembered().without_configured(configured);
        assert_eq!(owned.sidebar_width, None);
        assert_eq!(owned.sidebar_collapsed, None);
        assert!(owned.agent_panel_sort.is_some());
        assert_eq!(
            owned
                .sidebar_section_split
                .map(crate::shell::sidebar::sidebar_tokens::SectionSplit::get),
            Some(0.3)
        );
        assert_eq!(owned.configured, configured);
    }

    #[test]
    fn configured_chrome_follows_config_value_provenance() {
        let default_config = shepr_config::ValidatedClientConfig::test_default();
        assert_eq!(
            ConfiguredChrome::from_validated_config(&default_config),
            ConfiguredChrome::default()
        );
        // Explicitness comes from the config value being set, so an explicit
        // `false` still counts as configured.
        let mut values = shepr_config::ClientConfig::default();
        values.ui.sidebar_start_collapsed = Some(false);
        let config = shepr_config::ValidatedClientConfig::test_from_config(
            values,
            Some("[ui]\nsidebar_start_collapsed = false\n"),
        );
        assert_eq!(
            ConfiguredChrome::from_validated_config(&config),
            ConfiguredChrome {
                sidebar_collapsed: true,
                ..ConfiguredChrome::default()
            }
        );
    }

    #[test]
    fn concurrent_stores_leave_complete_preferences() {
        let scratch = shepr_test_support::ScratchDir::new("prefs-concurrent");
        let path = scratch.join("preferences.json");
        let writers = (20..28)
            .map(|width| {
                let path = path.clone();
                std::thread::spawn(move || {
                    store(
                        &path,
                        &ClientChromePreferences {
                            sidebar_width: Some(width),
                            ..ClientChromePreferences::default()
                        },
                    )
                })
            })
            .collect::<Vec<_>>();
        for writer in writers {
            writer.join().expect("preference writer").expect("store");
        }
        assert!(
            load(&path)
                .and_then(|saved| saved.sidebar_width)
                .is_some_and(|width| (20..28).contains(&width))
        );
        std::fs::remove_file(path).expect("remove preferences");
    }

    #[test]
    fn repeated_store_replaces_existing_preferences() {
        let scratch = shepr_test_support::ScratchDir::new("prefs-replace");
        let path = scratch.join("preferences.json");
        store(
            &path,
            &ClientChromePreferences {
                sidebar_width: Some(24),
                ..ClientChromePreferences::default()
            },
        )
        .expect("first preference store");
        store(
            &path,
            &ClientChromePreferences {
                sidebar_width: Some(32),
                ..ClientChromePreferences::default()
            },
        )
        .expect("replacement preference store");
        assert_eq!(load(&path).and_then(|saved| saved.sidebar_width), Some(32));
        std::fs::remove_file(path).expect("remove preferences");
    }

    #[test]
    fn failures_stay_typed_and_format_only_when_presented() {
        let scratch = shepr_test_support::ScratchDir::new("prefs-typed-errors");
        let blocker = scratch.join("blocker");
        std::fs::write(&blocker, b"not a directory").expect("block the state directory");
        let path = blocker.join("preferences.json");

        let probe = probe_writable(&path).expect_err("a file stands where the directory goes");
        assert!(matches!(
            &probe,
            PreferencesProbeError::CreateDirectory { directory, .. } if *directory == blocker
        ));
        let launch_error = std::io::Error::from(probe);
        assert!(launch_error.to_string().starts_with(&format!(
            "failed to create client shell state directory {}: ",
            blocker.display()
        )));

        let stored = store(&path, &ClientChromePreferences::default())
            .expect_err("a file stands where the directory goes");
        assert!(matches!(stored, PreferencesStoreError::CreateDirectory(_)));
        assert!(
            stored
                .to_string()
                .starts_with("failed to create client shell state directory: ")
        );
    }
}
