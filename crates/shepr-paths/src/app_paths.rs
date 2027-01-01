use std::io;
use std::path::{Path, PathBuf};

use shepr_core::absolute_path::AbsolutePath;
use shepr_core::env::{EnvVar, SHARED_APP_DIR_NAME};

use crate::profile::{PaneMarker, PaneOwner};
use crate::{
    BuildProfile, PathsError, ServerAddress, boot_log_path, client_log_path, data_dir_lease_path,
    launch_lock_path, server_log_path, session_backup_directory, session_file_path,
    session_snapshot_directory, ssh_metadata_directory,
};

/// Runtime paths and the local target resolved once at the process boundary
/// and passed to consumers. The config directory is resolved only for
/// processes that read a config file. Production constructors reject
/// unresolved path inputs that would put files relative to the working
/// directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    config_dir: Option<PathBuf>,
    state_dir: PathBuf,
    data_dir: PathBuf,
    client_state_dir: PathBuf,
    xdg_runtime_dir: PathBuf,
    runtime_dir: PathBuf,
    home_dir: Option<AbsolutePath>,
    current_dir: Option<AbsolutePath>,
    /// `current_dir`, or the root when there is none: kept so
    /// [`fallback_cwd`](Self::fallback_cwd) can lend it.
    fallback_cwd: AbsolutePath,
    startup_cwd: Option<AbsolutePath>,
    server_address: ServerAddress,
}

impl AppPaths {
    /// The XDG config directory, resolved only for a process that reads one of
    /// shepr's config files.
    /// Returns `None` when this process resolved paths without reading config.
    pub fn config_dir(&self) -> Option<&Path> {
        self.config_dir.as_deref()
    }

    /// The state directory shared by every build profile. It holds the
    /// client's sidebar preferences (keyed by server socket), which for a
    /// release build sit inside the server's leased
    /// [`data_dir`](Self::data_dir) because the two are the same directory. The
    /// client log and the SSH metadata cache are per profile and live elsewhere
    /// (see [`client_log`](Self::client_log)). The saved layout and its
    /// recovery files live in [`data_dir`](Self::data_dir).
    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// The directory for the saved layout, its recovery files, the server log,
    /// and the lease that keeps one server per directory. For a
    /// release build it is [`state_dir`](Self::state_dir) itself; a dev build
    /// gets a `shepr-dev` sibling of it.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// The client's remembered remote-executable cache for this profile.
    pub fn ssh_metadata_directory(&self) -> PathBuf {
        ssh_metadata_directory(&self.client_state_dir)
    }

    /// The server log in this build profile's data directory.
    pub fn server_log(&self) -> PathBuf {
        server_log_path(self.data_dir())
    }

    /// Machine-local native layout and per-window reports. They follow the
    /// client profile, independently of the target server and shared TOML.
    pub fn gui_directory(&self) -> PathBuf {
        self.client_state_dir.join("gui")
    }

    pub fn gui_log(&self) -> PathBuf {
        self.gui_directory().join(crate::layout::GUI_LOG_FILE_NAME)
    }

    /// The client log in this build profile's client-owned state directory.
    pub fn client_log(&self) -> PathBuf {
        client_log_path(&self.client_state_dir)
    }

    /// The lease file inside [`data_dir`](Self::data_dir): the server that holds
    /// an exclusive lock on it owns the directory. It is never removed, so every
    /// contender locks the same inode.
    pub fn data_dir_lease_path(&self) -> PathBuf {
        data_dir_lease_path(self.data_dir())
    }

    /// The saved layout file in this build profile's data directory.
    pub fn session_file_path(&self) -> PathBuf {
        session_file_path(self.data_dir())
    }

    /// The usage tracker's remembered credential directories.
    pub fn usage_sources_path(&self) -> PathBuf {
        crate::usage_sources_path(self.data_dir())
    }

    /// The directory for recovery snapshots of the saved layout.
    pub fn session_snapshot_directory(&self) -> PathBuf {
        session_snapshot_directory(self.data_dir())
    }

    /// The directory for preserving a saved layout that could not be fully
    /// restored.
    pub fn session_backup_directory(&self) -> PathBuf {
        session_backup_directory(self.data_dir())
    }

    /// The launch lock in this build profile's runtime directory.
    pub fn launch_lock_path(&self) -> PathBuf {
        launch_lock_path(self.runtime_dir())
    }

    /// The temporary stderr log in this build profile's runtime directory.
    pub fn boot_log_path(&self) -> PathBuf {
        boot_log_path(self.runtime_dir())
    }

    /// The startup lock sidecar for this process's selected server socket.
    pub fn server_socket_startup_lock_path(&self) -> PathBuf {
        self.server_address.startup_lock_path()
    }

    /// The XDG runtime root before the application-specific directory is added.
    pub fn xdg_runtime_dir(&self) -> &Path {
        &self.xdg_runtime_dir
    }

    /// The build profile's runtime directory: `shepr` under the XDG runtime
    /// directory for a release build, `shepr-dev` for a dev build.
    pub fn runtime_dir(&self) -> &Path {
        &self.runtime_dir
    }

    /// The client config path, when this process resolved config paths.
    pub fn client_config_file(&self) -> Option<PathBuf> {
        self.config_dir
            .as_ref()
            .map(|path| path.join("client.toml"))
    }

    /// The server config path, when this process resolved config paths.
    pub fn server_config_file(&self) -> Option<PathBuf> {
        self.config_dir
            .as_ref()
            .map(|path| path.join("server.toml"))
    }

    /// `HOME`, absolute: a launch with a relative one fails where these paths
    /// are resolved.
    pub fn home_dir(&self) -> Option<&AbsolutePath> {
        self.home_dir.as_ref()
    }

    /// The launch working directory, absolute, or `None` when it could not be
    /// read at launch.
    pub fn current_dir(&self) -> Option<&AbsolutePath> {
        self.current_dir.as_ref()
    }

    /// Last-resort server cwd, captured at launch without later filesystem IO:
    /// [`current_dir`](Self::current_dir), else the root.
    pub fn fallback_cwd(&self) -> &AbsolutePath {
        &self.fallback_cwd
    }

    /// The absolute `SHEPR_STARTUP_CWD` handed to the server, when present.
    /// The server's own working directory is not a startup handoff.
    pub fn startup_cwd(&self) -> Option<&AbsolutePath> {
        self.startup_cwd.as_ref()
    }

    pub fn server_address(&self) -> &ServerAddress {
        &self.server_address
    }

    /// Resolve runtime and state directories and the local socket target once
    /// from the inherited process environment, for this build's profile.
    /// `XDG_CONFIG_HOME` is deliberately left unread.
    pub fn resolve() -> Result<Self, PathsError> {
        resolve_paths_from_env(BuildProfile::current(), CurrentDirOrigin::Process, false)
    }

    /// Resolve paths for a local CLI operation that reads `client.toml`.
    /// Ordinary CLI operations use [`resolve`](Self::resolve), which does not
    /// inspect or validate `XDG_CONFIG_HOME`.
    pub fn resolve_with_config() -> Result<Self, PathsError> {
        resolve_paths_from_env(BuildProfile::current(), CurrentDirOrigin::Process, true)
    }

    /// Clients and `stop --all` refuse a same-profile pane (`None`) before
    /// loading config. The same marker read decides both that refusal and
    /// whether to ignore a foreign pane's socket override.
    pub fn resolve_for_client() -> Result<Option<Self>, PathsError> {
        let profile = BuildProfile::current();
        let marker = PaneMarker::read()?;
        if marker.owner(profile) == PaneOwner::SameProfile {
            return Ok(None);
        }
        resolve_paths_from_env_with_marker(
            profile,
            CurrentDirOrigin::Process,
            marker.owner_profile,
            Vec::new(),
            true,
        )
        .map(Some)
    }

    /// Resolve paths for the headless server process. The server daemon runs
    /// in the home directory so it never pins the directory it was launched
    /// from, but its current directory is still the one the user launched
    /// `shepr` from: the spawning client hands that over as
    /// `SHEPR_STARTUP_CWD`, and it is what `terminal.new_cwd = "current"`, a
    /// relative `terminal.new_cwd` and the new-terminal fallback resolve
    /// against. A server started without the handoff (by hand, from a shell)
    /// uses its own working directory.
    pub fn resolve_for_server() -> Result<Self, PathsError> {
        resolve_paths_from_env(
            BuildProfile::current(),
            CurrentDirOrigin::StartupHandoff,
            true,
        )
    }

    /// Paths laid out under one directory: `config`, `state` and `runtime`
    /// below `root`, with `root` as the XDG runtime directory, the saved
    /// layout in the state directory (the release profile's layout, whatever
    /// profile built the caller) and every value's source the default. The
    /// environment is not read and no directory is touched on disk, so the
    /// caller passes absolute paths; this is how a caller that is not a
    /// launch, which resolves from the environment, places a config somewhere
    /// it chose. The checks are lexical: a root too long for
    /// `runtime/shepr.sock` to name a Unix socket is refused, and so is a home
    /// or current directory that is not absolute, each as `InvalidInput`.
    pub fn rooted_at(
        root: &Path,
        home_dir: Option<&Path>,
        current_dir: Option<&Path>,
    ) -> io::Result<Self> {
        let absolute = |path: &Path| {
            AbsolutePath::new(path)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
        };
        let home_dir = home_dir.map(absolute).transpose()?;
        let current_dir = current_dir.map(absolute).transpose()?;
        Ok(Self {
            config_dir: Some(root.join("config")),
            state_dir: root.join("state"),
            data_dir: root.join("state"),
            client_state_dir: root.join("state-client"),
            xdg_runtime_dir: root.to_path_buf(),
            runtime_dir: root.join("runtime"),
            home_dir,
            fallback_cwd: fallback_cwd(current_dir.as_ref()),
            current_dir,
            startup_cwd: None,
            server_address: ServerAddress::for_runtime_dir(&root.join("runtime"), None)?,
        })
    }
}

fn fallback_cwd(current_dir: Option<&AbsolutePath>) -> AbsolutePath {
    current_dir.cloned().unwrap_or_else(AbsolutePath::root)
}

fn socket_path_override(variable: EnvVar, problems: &mut Vec<String>) -> Option<PathBuf> {
    shepr_core::env::read_path(variable).unwrap_or_else(|error| {
        problems.push(error.to_string());
        None
    })
}

/// Where a process's resolved current directory comes from.
#[derive(Clone, Copy)]
enum CurrentDirOrigin {
    /// The process's own working directory.
    Process,
    /// The launch directory a spawning client handed the server as
    /// `SHEPR_STARTUP_CWD`, falling back to the process's own directory when
    /// the variable is unset.
    StartupHandoff,
}

/// The resolved current directory and, for a server, the startup handoff it
/// came from. A process directory that cannot be read is `None`; one that is
/// read but not absolute fails the launch, like a relative handoff.
fn resolve_current_dir(
    origin: CurrentDirOrigin,
) -> Result<(Option<AbsolutePath>, Option<AbsolutePath>), String> {
    let process = || match std::env::current_dir() {
        Ok(path) => AbsolutePath::new(path)
            .map(Some)
            .map_err(|error| format!("the current directory is not absolute: {error}")),
        Err(_) => Ok(None),
    };
    match origin {
        CurrentDirOrigin::Process => Ok((process()?, None)),
        CurrentDirOrigin::StartupHandoff => {
            match shepr_core::env::read_path(EnvVar::SheprStartupCwd) {
                Ok(Some(path)) => match AbsolutePath::new(path) {
                    Ok(path) => Ok((Some(path.clone()), Some(path))),
                    Err(error) => Err(format!(
                        "{} must be an absolute path, got {}",
                        EnvVar::SheprStartupCwd,
                        error.path().display()
                    )),
                },
                Ok(None) => Ok((process()?, None)),
                Err(error) => Err(error.to_string()),
            }
        }
    }
}

fn resolve_paths_from_env(
    profile: BuildProfile,
    current_dir_origin: CurrentDirOrigin,
    resolve_config_dir: bool,
) -> Result<AppPaths, PathsError> {
    let mut target_env_problems = Vec::new();
    let owner_profile = PaneMarker::read_profile(&mut target_env_problems);
    resolve_paths_from_env_with_marker(
        profile,
        current_dir_origin,
        owner_profile,
        target_env_problems,
        resolve_config_dir,
    )
}

fn resolve_paths_from_env_with_marker(
    profile: BuildProfile,
    current_dir_origin: CurrentDirOrigin,
    owner_profile: Option<BuildProfile>,
    mut target_env_problems: Vec<String>,
    resolve_config_dir: bool,
) -> Result<AppPaths, PathsError> {
    // A foreign pane's selector is irrelevant even when malformed.
    // Without a marker a user or script may select either profile's target.
    let socket_override = if owner_profile.is_none_or(|owner| owner == profile) {
        socket_path_override(EnvVar::SheprSocketPath, &mut target_env_problems)
    } else {
        None
    };
    if !target_env_problems.is_empty() {
        return Err(PathsError::new(target_env_problems));
    }

    let home_dir =
        shepr_core::pathutil::home_dir().map_err(|error| PathsError::one(error.to_string()))?;
    let home_dir = AbsolutePath::new(home_dir)
        .map_err(|error| PathsError::one(format!("HOME is not absolute: {error}")))?;
    let (current_dir, startup_cwd) =
        resolve_current_dir(current_dir_origin).map_err(PathsError::one)?;
    let read_base = |variable| {
        if variable == EnvVar::Home {
            Ok(Some(home_dir.as_path().to_path_buf()))
        } else {
            shepr_core::env::read_path(variable).map_err(io::Error::from)
        }
    };
    let config_dir = if resolve_config_dir {
        Some(
            shepr_core::env::xdg_config_home_with(read_base)
                .map(|path| path.join(SHARED_APP_DIR_NAME)),
        )
    } else {
        None
    };
    let state_dir =
        shepr_core::env::xdg_state_home_with(read_base).map(|path| path.join(SHARED_APP_DIR_NAME));
    let xdg_runtime_dir = xdg_runtime_dir_with(read_base);
    let runtime_dir = xdg_runtime_dir
        .as_ref()
        .map(|path| path.join(profile.app_dir_name()))
        .map_err(|error| io::Error::other(error.to_string()));
    let xdg_runtime_dir = xdg_runtime_dir.ok();

    let mut problems = Vec::new();
    let config_dir = match config_dir {
        Some(Ok(path)) => Some(path),
        Some(Err(error)) => {
            problems.push(format!("config directory error: {error}"));
            None
        }
        None => None,
    };

    let state_dir = match state_dir {
        Ok(path) => Some(path),
        Err(error) => {
            problems.push(format!("state directory error: {error}"));
            None
        }
    };
    let runtime_dir = match runtime_dir {
        Ok(path) => Some(path),
        Err(error) => {
            problems.push(format!("runtime directory error: {error}"));
            None
        }
    };

    match (state_dir, xdg_runtime_dir, runtime_dir) {
        (Some(state_dir), Some(xdg_runtime_dir), Some(runtime_dir)) if problems.is_empty() => {
            // Fail before socket setup when either selected endpoint is too long.
            let server_address =
                ServerAddress::for_runtime_dir(&runtime_dir, socket_override.as_deref()).map_err(
                    |error| PathsError::one(format!("server socket path error: {error}")),
                )?;
            // The saved layout sits beside the shared state directory under the
            // profile's directory name: the state directory itself for release.
            let data_dir = state_dir.with_file_name(profile.app_dir_name());
            let client_state_dir =
                state_dir.with_file_name(format!("{}-client", profile.app_dir_name()));
            Ok(AppPaths {
                config_dir,
                state_dir,
                data_dir,
                client_state_dir,
                xdg_runtime_dir,
                runtime_dir,
                home_dir: Some(home_dir),
                fallback_cwd: fallback_cwd(current_dir.as_ref()),
                current_dir,
                startup_cwd,
                server_address,
            })
        }
        _ => Err(PathsError::new(problems)),
    }
}

/// The XDG runtime root as `read` gives it. The environment policy refuses a
/// relative XDG_RUNTIME_DIR. Unset or empty falls back to the directory
/// logind makes for the user.
pub fn xdg_runtime_dir_with(
    read: impl FnOnce(EnvVar) -> io::Result<Option<PathBuf>>,
) -> io::Result<PathBuf> {
    read(EnvVar::XdgRuntimeDir)?
        .map_or_else(|| logind_runtime_dir(Path::new(LOGIND_RUNTIME_ROOT)), Ok)
}

/// Where logind creates each user's runtime directory, named by uid.
const LOGIND_RUNTIME_ROOT: &str = "/run/user";

/// The runtime directory logind made for this user under `root`, for a
/// session that never exported XDG_RUNTIME_DIR: one that skipped
/// `pam_systemd`, such as Tailscale SSH. It is used only when it is a private
/// directory owned by this user, as logind makes it, since shepr's sockets go
/// below it.
fn logind_runtime_dir(root: &Path) -> io::Result<PathBuf> {
    let path = root.join(shepr_platform::effective_uid().to_string());
    let refusal = |reason: &dyn std::fmt::Display| {
        io::Error::other(format!(
            "XDG_RUNTIME_DIR is not set and {} is not usable instead: {reason}",
            path.display()
        ))
    };
    match shepr_platform::require_private_directory(&path) {
        Ok(()) => Ok(path),
        Err(shepr_platform::PrivateDirError::Io(error)) => Err(refusal(&error)),
        Err(shepr_platform::PrivateDirError::Policy) => Err(refusal(
            &"it is not a directory private to this user (owned by it, mode 0700, not a symlink)",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_config_paths_use_the_xdg_config_directory() {
        let env = shepr_test_support::IsolatedEnv::new();
        let paths = AppPaths::resolve_with_config().expect("default paths resolve");
        let directory = env.home().join(".config").join(SHARED_APP_DIR_NAME);
        assert_eq!(
            paths.client_config_file(),
            Some(directory.join("client.toml"))
        );
        assert_eq!(
            paths.server_config_file(),
            Some(directory.join("server.toml"))
        );
    }

    #[test]
    fn profile_file_accessors_cover_the_data_and_runtime_layout() {
        let paths = AppPaths::rooted_at(Path::new("/r"), None, None)
            .expect("short root has a valid layout");

        assert_eq!(
            paths.data_dir_lease_path().as_path(),
            Path::new("/r/state/session.lock")
        );
        assert_eq!(
            paths.server_log().as_path(),
            Path::new("/r/state/shepr-server.log")
        );
        assert_eq!(
            paths.gui_log().as_path(),
            Path::new("/r/state-client/gui/shepr-gui.log")
        );
        assert_eq!(
            paths.client_log().as_path(),
            Path::new("/r/state-client/shepr-client.log")
        );
        assert_eq!(
            paths.session_file_path().as_path(),
            Path::new("/r/state/session.json")
        );
        assert_eq!(
            paths.session_snapshot_directory().as_path(),
            Path::new("/r/state/session-snapshots")
        );
        assert_eq!(
            paths.session_backup_directory().as_path(),
            Path::new("/r/state/session-backups")
        );
        assert_eq!(
            paths.launch_lock_path().as_path(),
            Path::new("/r/runtime/launch.lock")
        );
        assert_eq!(
            paths.boot_log_path().as_path(),
            Path::new("/r/runtime/server-boot.log")
        );
        assert_eq!(
            paths.server_socket_startup_lock_path().as_path(),
            Path::new("/r/runtime/shepr.sock.lock")
        );
    }

    #[test]
    fn a_root_too_long_for_the_server_socket_is_refused() {
        let root =
            PathBuf::from("/").join("x".repeat(shepr_core::socket_path::UNIX_SOCKET_PATH_MAX));
        let error = AppPaths::rooted_at(&root, None, None)
            .expect_err("the runtime socket cannot fit below this root");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        let paths = AppPaths::rooted_at(Path::new("/r"), None, None).expect("short root");
        assert_eq!(
            paths.server_address().socket(),
            Path::new("/r/runtime/shepr.sock")
        );
        assert!(paths.server_address().is_runtime_address());
        assert_eq!(paths.fallback_cwd(), Path::new("/"));
    }

    #[test]
    fn a_rooted_layout_refuses_a_relative_home_or_current_directory() {
        let root = Path::new("/r");
        for (home, current) in [
            (Some(Path::new("home")), None),
            (None, Some(Path::new("launch"))),
        ] {
            let error = AppPaths::rooted_at(root, home, current)
                .expect_err("a relative directory is refused");
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }
        let paths = AppPaths::rooted_at(root, Some(Path::new("/h")), Some(Path::new("/c")))
            .expect("absolute directories are accepted");
        assert_eq!(paths.fallback_cwd(), Path::new("/c"));
    }

    #[test]
    fn server_current_dir_is_the_handed_over_launch_directory() {
        let env = shepr_test_support::IsolatedEnv::new();
        let launch = env.path().join("launch");
        std::fs::create_dir_all(&launch).expect("create launch directory");
        let process_dir = std::env::current_dir().ok();
        assert_ne!(process_dir.as_deref(), Some(launch.as_path()));

        // Without the handoff the server uses its own working directory.
        let paths = AppPaths::resolve_for_server().expect("server paths resolve");
        assert_eq!(
            paths.current_dir().map(AbsolutePath::as_path),
            process_dir.as_deref()
        );
        assert_eq!(paths.startup_cwd(), None);

        env.set(EnvVar::SheprStartupCwd, &launch);
        let paths = AppPaths::resolve_for_server().expect("server paths resolve");
        assert_eq!(
            paths.current_dir().map(AbsolutePath::as_path),
            Some(launch.as_path())
        );
        assert_eq!(
            paths.startup_cwd().map(AbsolutePath::as_path),
            Some(launch.as_path())
        );
        assert_eq!(paths.fallback_cwd(), launch.as_path());
        // Only the server reads the handoff; any other process keeps its own.
        let cli = AppPaths::resolve().expect("CLI paths resolve");
        assert_eq!(
            cli.current_dir().map(AbsolutePath::as_path),
            process_dir.as_deref()
        );
        assert_eq!(cli.startup_cwd(), None);

        env.set(EnvVar::SheprStartupCwd, "relative/launch");
        let errors = AppPaths::resolve_for_server().expect_err("a relative handoff is refused");
        assert!(
            errors
                .messages()
                .iter()
                .any(|error| error.contains("SHEPR_STARTUP_CWD") && error.contains("absolute")),
            "{errors:?}"
        );
    }

    #[test]
    fn invalid_socket_environment_fails_resolution() {
        let env = shepr_test_support::IsolatedEnv::new();
        let variable = EnvVar::SheprSocketPath;
        for (value, expected) in [
            ("", "set but empty"),
            ("rel.sock", "absolute path"),
            (" /abs.sock", "whitespace"),
        ] {
            env.set(variable, value);
            let errors = AppPaths::resolve().expect_err("invalid socket override");
            assert!(
                errors
                    .messages()
                    .iter()
                    .any(|error| error.contains(variable.name()) && error.contains(expected)),
                "{variable}={value:?}: {errors:?}"
            );
        }
        env.remove(variable);
    }

    #[test]
    fn release_profile_keeps_the_default_locations_and_dev_gets_its_own() {
        let env = shepr_test_support::IsolatedEnv::new();
        let release =
            resolve_paths_from_env(BuildProfile::Release, CurrentDirOrigin::Process, true)
                .expect("release paths resolve");
        let dev = resolve_paths_from_env(BuildProfile::Dev, CurrentDirOrigin::Process, true)
            .expect("dev paths resolve");
        let state = env.home().join(".local/state");
        let runtime = env.socket_root().join("runtime");

        // Release: exactly the locations every release install has used.
        assert_eq!(release.data_dir(), state.join("shepr"));
        assert_eq!(release.data_dir(), release.state_dir());
        assert_eq!(
            release.ssh_metadata_directory(),
            state.join("shepr-client/ssh-metadata")
        );
        assert_eq!(
            release.client_log(),
            state.join("shepr-client/shepr-client.log")
        );
        assert_eq!(release.runtime_dir(), runtime.join("shepr"));
        assert_eq!(
            release.server_address().socket(),
            runtime.join("shepr/shepr.sock")
        );

        // Dev: its own runtime and saved layout, distinct sockets.
        assert_eq!(dev.data_dir(), state.join("shepr-dev"));
        assert_eq!(
            dev.ssh_metadata_directory(),
            state.join("shepr-dev-client/ssh-metadata")
        );
        assert_eq!(
            dev.client_log(),
            state.join("shepr-dev-client/shepr-client.log")
        );
        assert_eq!(dev.runtime_dir(), runtime.join("shepr-dev"));
        assert_eq!(
            dev.server_address().socket(),
            runtime.join("shepr-dev/shepr.sock")
        );

        // Both config files, the shared state directory and the XDG runtime
        // root are the same in both profiles.
        assert_eq!(release.config_dir(), dev.config_dir());
        assert_eq!(release.client_config_file(), dev.client_config_file());
        assert_eq!(release.server_config_file(), dev.server_config_file());
        assert_eq!(release.state_dir(), dev.state_dir());
        assert_eq!(release.xdg_runtime_dir(), dev.xdg_runtime_dir());
    }

    #[test]
    fn a_socket_override_beats_the_profile_runtime_directory() {
        let env = shepr_test_support::IsolatedEnv::new();
        env.set(EnvVar::SheprSocketPath, env.socket_root().join("api.sock"));
        for profile in [BuildProfile::Release, BuildProfile::Dev] {
            let paths = resolve_paths_from_env(profile, CurrentDirOrigin::Process, false)
                .expect("override resolves");
            assert_eq!(
                paths.server_address().socket(),
                env.socket_root().join("api.sock")
            );
            assert_eq!(
                paths.runtime_dir().file_name(),
                Some(std::ffi::OsStr::new(profile.app_dir_name()))
            );
        }
    }

    #[test]
    fn a_socket_override_with_a_matching_marker_wins() {
        let env = shepr_test_support::IsolatedEnv::new();
        env.set(EnvVar::SheprSocketPath, env.socket_root().join("api.sock"));
        for profile in [BuildProfile::Release, BuildProfile::Dev] {
            env.set(EnvVar::SheprBuildProfile, profile.marker());
            let paths = resolve_paths_from_env(profile, CurrentDirOrigin::Process, false)
                .expect("override resolves");
            assert_eq!(
                paths.server_address().socket(),
                env.socket_root().join("api.sock")
            );
        }
    }

    #[test]
    fn a_socket_override_with_another_profiles_marker_is_ignored() {
        let env = shepr_test_support::IsolatedEnv::new();
        env.set(EnvVar::SheprSocketPath, env.socket_root().join("api.sock"));
        for (profile, owner) in [
            (BuildProfile::Dev, BuildProfile::Release),
            (BuildProfile::Release, BuildProfile::Dev),
        ] {
            env.set(EnvVar::SheprBuildProfile, owner.marker());
            let paths = resolve_paths_from_env(profile, CurrentDirOrigin::Process, false)
                .expect("paths resolve");
            let runtime = env
                .socket_root()
                .join("runtime")
                .join(profile.app_dir_name());
            assert_eq!(
                paths.server_address().socket(),
                crate::server_socket_path(&runtime)
            );
        }
    }

    #[test]
    fn only_a_foreign_marker_exempts_a_malformed_socket_selector() {
        use std::os::unix::ffi::OsStrExt as _;

        let env = shepr_test_support::IsolatedEnv::new();
        for value in [b"".as_slice(), b"relative", b" /padded", b"/bad\xff"] {
            env.set(EnvVar::SheprSocketPath, std::ffi::OsStr::from_bytes(value));
            let resolve =
                || resolve_paths_from_env(BuildProfile::Dev, CurrentDirOrigin::Process, false);
            env.remove(EnvVar::SheprBuildProfile);
            assert!(resolve().is_err());
            env.set(EnvVar::SheprBuildProfile, BuildProfile::Dev.marker());
            assert!(resolve().is_err());
            env.set(EnvVar::SheprBuildProfile, BuildProfile::Release.marker());
            assert!(
                resolve()
                    .expect("foreign selector")
                    .server_address()
                    .is_runtime_address()
            );
        }
    }

    #[test]
    fn an_unknown_profile_marker_fails_resolution() {
        let env = shepr_test_support::IsolatedEnv::new();
        env.set(EnvVar::SheprBuildProfile, "staging");
        let errors = resolve_paths_from_env(BuildProfile::Dev, CurrentDirOrigin::Process, false)
            .expect_err("an unknown marker is refused");
        assert!(
            errors
                .messages()
                .iter()
                .any(|error| error.contains("SHEPR_BUILD_PROFILE") && error.contains("staging")),
            "{errors:?}"
        );
    }

    #[test]
    fn xdg_paths_use_separate_roots_ignore_empty_and_refuse_relative_base_dirs() {
        let env = shepr_test_support::IsolatedEnv::new();
        let paths = AppPaths::resolve_with_config().expect("default paths resolve");
        assert_eq!(
            paths.config_dir().expect("config paths were resolved"),
            env.home().join(".config").join(SHARED_APP_DIR_NAME)
        );
        assert_eq!(
            paths.state_dir(),
            env.home().join(".local/state").join(SHARED_APP_DIR_NAME)
        );
        assert_eq!(paths.xdg_runtime_dir(), env.socket_root().join("runtime"));
        assert_eq!(
            paths.runtime_dir(),
            env.socket_root()
                .join("runtime")
                .join(BuildProfile::current().app_dir_name())
        );

        for (key, suffix) in [
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_STATE_HOME", ".local/state"),
        ] {
            let is_config = key == "XDG_CONFIG_HOME";
            env.set(key, "");
            let paths = if is_config {
                AppPaths::resolve_with_config().expect("an empty XDG base reads as unset")
            } else {
                AppPaths::resolve().expect("an empty XDG base reads as unset")
            };
            let expected = env.home().join(suffix).join(SHARED_APP_DIR_NAME);
            let actual = if is_config {
                paths.config_dir().expect("config paths were resolved")
            } else {
                paths.state_dir()
            };
            assert_eq!(actual, expected, "{key} empty");
            for refused in ["relative/path", " /padded"] {
                env.set(key, refused);
                if is_config {
                    let ordinary_paths = AppPaths::resolve()
                        .expect("ordinary path resolution ignores XDG_CONFIG_HOME");
                    assert!(ordinary_paths.config_dir().is_none());
                }
                let errors = if is_config {
                    AppPaths::resolve_with_config()
                        .expect_err("a config reader refuses an invalid XDG base")
                } else {
                    AppPaths::resolve().expect_err("an invalid XDG base is refused")
                };
                assert!(
                    errors.messages().iter().any(|error| error.contains(key)),
                    "{key}={refused:?}: {errors:?}"
                );
            }
            env.set(key, env.path().join(key));
            let paths = if is_config {
                AppPaths::resolve_with_config().expect("absolute XDG base is accepted")
            } else {
                AppPaths::resolve().expect("absolute XDG base is accepted")
            };
            let expected = env.path().join(key).join(SHARED_APP_DIR_NAME);
            let actual = if is_config {
                paths.config_dir().expect("config paths were resolved")
            } else {
                paths.state_dir()
            };
            assert_eq!(actual, expected);
            env.remove(key);
        }

        env.set("XDG_RUNTIME_DIR", "relative/path");
        let errors = AppPaths::resolve().expect_err("a relative runtime dir is refused");
        assert!(
            errors
                .messages()
                .iter()
                .any(|error| error.contains("XDG_RUNTIME_DIR") && error.contains("relative path")),
            "{errors:?}"
        );
        env.remove("XDG_RUNTIME_DIR");
        for invalid in ["", "relative/home"] {
            env.set("HOME", invalid);
            assert!(AppPaths::resolve().is_err());
        }
        env.remove("HOME");
        assert!(AppPaths::resolve().is_err());
    }

    #[test]
    fn only_config_readers_resolve_and_validate_the_config_directory() {
        let env = shepr_test_support::IsolatedEnv::new();
        env.set(EnvVar::XdgConfigHome, "relative/config");

        let paths = AppPaths::resolve().expect("ordinary paths ignore XDG_CONFIG_HOME");
        assert!(paths.config_dir().is_none());
        assert!(paths.client_config_file().is_none());
        assert!(paths.server_config_file().is_none());

        for result in [
            AppPaths::resolve_with_config().map(|_| ()),
            AppPaths::resolve_for_client().map(|_| ()),
            AppPaths::resolve_for_server().map(|_| ()),
        ] {
            let errors = result.expect_err("a config reader refuses a relative config directory");
            assert!(
                errors
                    .messages()
                    .iter()
                    .any(|message| message.contains("XDG_CONFIG_HOME")),
                "{errors:?}"
            );
        }
    }

    #[test]
    fn an_unset_runtime_dir_falls_back_only_to_a_private_logind_directory() {
        use std::os::unix::fs::PermissionsExt;

        let root = shepr_test_support::ScratchDir::new("logind-runtime");
        let user_dir = root.join(shepr_platform::effective_uid().to_string());
        let error = logind_runtime_dir(&root).expect_err("a missing directory is refused");
        assert!(
            error.to_string().contains("XDG_RUNTIME_DIR is not set"),
            "{error}"
        );

        std::fs::create_dir(&user_dir).expect("create user dir");
        std::fs::set_permissions(&user_dir, std::fs::Permissions::from_mode(0o755))
            .expect("open mode");
        let error = logind_runtime_dir(&root).expect_err("a shared mode is refused");
        assert!(error.to_string().contains("mode 0700"), "{error}");

        std::fs::set_permissions(&user_dir, std::fs::Permissions::from_mode(0o700))
            .expect("private mode");
        assert_eq!(
            logind_runtime_dir(&root).expect("a private directory is used"),
            user_dir
        );

        std::fs::remove_dir(&user_dir).expect("remove user dir");
        std::os::unix::fs::symlink(root.join("elsewhere"), &user_dir).expect("symlink");
        std::fs::create_dir(root.join("elsewhere")).expect("create target");
        std::fs::set_permissions(
            root.join("elsewhere"),
            std::fs::Permissions::from_mode(0o700),
        )
        .expect("private target");
        logind_runtime_dir(&root).expect_err("a symlink is refused");
    }
}
