//! Shepr-owned description of the shell to launch inside a pane PTY.
//!
//! `PtyCommand` starts from the server's own environment (see `base_env` for
//! why it is inherited whole) and lets callers set, remove, and inspect
//! variables before spawn, so pane launch policy (terminal identity, stripped
//! host and agent variables, integration variables) is plain data that tests
//! can assert on without spawning anything.

use std::collections::BTreeMap;
use std::ffi::{CString, OsStr, OsString};
use std::io;
use std::os::unix::ffi::OsStrExt;

use crate::limits::{
    PASSWD_BUFFER_GROWTH_FACTOR, PASSWD_BUFFER_INITIAL_BYTES, PASSWD_BUFFER_MAX_BYTES,
};

use shepr_core::absolute_path::AbsolutePath;
use shepr_core::env::{ChildEnv, EnvVar, RegisteredEnv};

#[derive(Clone, PartialEq, Eq)]
pub struct PtyCommand {
    program: shepr_core::shell::ResolvedShell,
    login: bool,
    agent: Option<(String, Vec<String>)>,
    envs: BTreeMap<OsString, OsString>,
    cwd: Option<AbsolutePath>,
    cwd_required: bool,
}

// Agent arguments can carry prompts and the inherited environment can contain credentials.
impl std::fmt::Debug for PtyCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PtyCommand")
            .field("login", &self.login)
            .field("agent", &self.agent.is_some())
            .field("cwd_required", &self.requires_cwd())
            .finish_non_exhaustive()
    }
}

/// Where the child may start, in order, with the environment for each: `PWD`
/// names the directory the child actually entered.
pub(crate) struct LaunchCandidate {
    pub(crate) path: AbsolutePath,
    pub(crate) dir: CString,
    pub(crate) envp: Vec<CString>,
}

/// Every byte the forked child needs, built before the fork: the child may
/// not allocate.
pub(crate) struct LaunchSpec {
    pub(crate) programs: Vec<CString>,
    pub(crate) argv: Vec<CString>,
    pub(crate) candidates: Vec<LaunchCandidate>,
}

impl PtyCommand {
    /// Run the shell selected and resolved while the server loaded its config,
    /// with the server's environment as it is now (see `base_env`).
    pub fn interactive_shell(
        default_shell: &shepr_core::shell::ResolvedShell,
        login: bool,
    ) -> Self {
        Self {
            program: default_shell.clone(),
            login,
            agent: None,
            envs: base_env(),
            cwd: None,
            cwd_required: false,
        }
    }

    /// Select another shell while preserving the inherited environment snapshot.
    pub fn with_shell(
        mut self,
        default_shell: &shepr_core::shell::ResolvedShell,
        login: bool,
    ) -> Self {
        self.program = default_shell.clone();
        self.login = login;
        self
    }

    /// Supply an explicit inherited environment snapshot before applying
    /// registered launch edits. This is also the seam for testing arbitrary
    /// inherited variables without making them shepr-owned names.
    pub fn with_inherited_env(mut self, environment: BTreeMap<OsString, OsString>) -> Self {
        self.envs = environment;
        self
    }

    /// The requested executable name or path, independent of the child's `SHELL` value.
    pub fn program(&self) -> &OsStr {
        match &self.agent {
            Some((name, _)) => OsStr::new(name),
            None => self.program.path().as_os_str(),
        }
    }

    /// Set a registered value; arbitrary inherited names belong to the snapshot.
    pub fn env<K, V>(&mut self, key: K, value: V)
    where
        K: Into<RegisteredEnv>,
        V: AsRef<OsStr>,
    {
        self.envs
            .insert(key.into().as_ref().to_owned(), value.as_ref().to_owned());
    }

    pub fn env_remove<K: Into<RegisteredEnv>>(&mut self, key: K) {
        self.envs.remove(key.into().as_ref());
    }

    pub fn get_env<K: AsRef<OsStr>>(&self, key: K) -> Option<&OsStr> {
        self.envs.get(key.as_ref()).map(OsString::as_os_str)
    }

    /// Replace the shell with a direct exec. Resolve only absolute PATH
    /// entries, and only try them in the child, after the required chdir.
    pub fn agent(&mut self, name: &str, args: Vec<String>) {
        self.agent = Some((name.to_owned(), args));
    }

    /// Working directory. Unless [`Self::require_cwd`] is set, a directory the
    /// child cannot enter falls back to `HOME`, then the passwd home, then
    /// `/`. The child decides, by chdir; nothing is checked before the fork.
    /// The directory is absolute by type, so no relative path can reach the
    /// child to resolve against the server's own working directory; whether it
    /// exists is still the child's chdir to say.
    pub fn cwd(&mut self, dir: &AbsolutePath) {
        self.cwd = Some(dir.clone());
    }

    /// Start only in the requested directory: if the child cannot enter it,
    /// the launch fails instead of starting in `HOME`. Restored panes and
    /// agent resumes use this so they never run in a different directory.
    pub fn require_cwd(&mut self) {
        self.cwd_required = true;
    }

    /// A direct exec always belongs to its project, even in a fresh pane.
    pub fn requires_cwd(&self) -> bool {
        self.agent.is_some() || self.cwd_required
    }

    /// The directories the child tries, in order, deduplicated. Each is
    /// absolute: a relative `HOME` or passwd home is skipped, so whichever the
    /// child enters can be reported back as an `AbsolutePath`.
    fn cwd_candidates(&self, passwd_home: Option<&OsStr>) -> io::Result<Vec<AbsolutePath>> {
        if self.requires_cwd() {
            let requested = self.cwd.clone().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "required pty working directory was not set",
                )
            })?;
            return Ok(vec![requested]);
        }
        let mut candidates: Vec<AbsolutePath> = Vec::new();
        let home = shepr_core::pathutil::home_dir_from_env_value(self.get_env(EnvVar::Home))
            .ok()
            .and_then(|home| AbsolutePath::new(home).ok());
        let passwd_home = passwd_home.and_then(|home| AbsolutePath::new(home).ok());
        for candidate in [
            self.cwd.clone(),
            home,
            passwd_home,
            Some(AbsolutePath::root()),
        ]
        .into_iter()
        .flatten()
        {
            if !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
        }
        Ok(candidates)
    }

    /// An explicit absolute launcher already identifies the executable.
    /// For names, never search the project through relative or empty PATH
    /// entries. Only the child tries these paths, after entering the project.
    fn agent_programs(&self, name: &str) -> io::Result<Vec<CString>> {
        if std::path::Path::new(name).is_absolute() {
            return Ok(vec![c_string(OsStr::new(name), "agent path")?]);
        }
        let programs = std::env::split_paths(self.get_env(EnvVar::Path).unwrap_or_default())
            .filter(|path| path.is_absolute())
            .map(|path| c_string(path.join(name).as_os_str(), "agent path"))
            .collect::<io::Result<Vec<_>>>()?;
        if programs.is_empty() {
            return Err(io::Error::other("no absolute PATH entry for agent"));
        }
        Ok(programs)
    }

    /// The launch as the forked child runs it: the absolute shell path, its
    /// argv (a login shell gets `-name` as argv0 and no arguments), and for
    /// each cwd candidate exactly this command's environment with `PWD` set to
    /// that directory, `OLDPWD` dropped and `SHELL` the program itself.
    pub(crate) fn launch_spec(&self, passwd_home: Option<&OsStr>) -> io::Result<LaunchSpec> {
        let program_path = self.program.path();
        let program = c_string(program_path.as_os_str(), "pane shell path")?;
        let argv0 = if self.login {
            let basename = program_path.file_name().unwrap_or(program_path.as_os_str());
            let mut argv0 = OsString::from("-");
            argv0.push(basename);
            argv0
        } else {
            program_path.as_os_str().to_owned()
        };
        let (programs, argv) = if let Some((name, args)) = &self.agent {
            let programs = self.agent_programs(name)?;
            let argv = std::iter::once(name)
                .chain(args)
                .map(|arg| c_string(OsStr::new(arg), "agent argument"))
                .collect::<io::Result<Vec<_>>>()?;
            (programs, argv)
        } else {
            (vec![program], vec![c_string(&argv0, "pane shell argv0")?])
        };
        let mut base = self.envs.clone();
        base.remove(ChildEnv::Oldpwd.as_ref());
        base.insert(
            OsString::from(ChildEnv::Shell.name()),
            program_path.as_os_str().to_owned(),
        );
        let candidates = self
            .cwd_candidates(passwd_home)?
            .into_iter()
            .map(|path| {
                let mut env = base.clone();
                // `PWD` belongs to the directory the child entered.
                env.insert(
                    OsString::from(ChildEnv::Pwd.name()),
                    path.as_os_str().to_owned(),
                );
                let envp = env
                    .iter()
                    .map(|(key, value)| {
                        let mut entry = key.clone();
                        entry.push("=");
                        entry.push(value);
                        c_string(&entry, "pane environment entry")
                    })
                    .collect::<io::Result<Vec<_>>>()?;
                Ok(LaunchCandidate {
                    dir: c_string(path.as_os_str(), "pane working directory")?,
                    path,
                    envp,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        Ok(LaunchSpec {
            programs,
            argv,
            candidates,
        })
    }
}

/// The server's environment, copied whole. A pane is the user's shell, so it
/// inherits what the session that started the server set up, as a shell under
/// tmux does: the agent socket, the display, the locale, `PATH`
/// additions and whatever else the user's login exports. shepr cannot know that
/// set, so an allowlist would silently break tools that read variables it never
/// heard of. What must not reach a pane is the smaller, closed set shepr does
/// know (its own handoffs, the outer terminal's identity, an outer agent
/// session's markers), and the pane launch layer removes exactly those, one
/// decision per registered variable. Shell selection and validation happen once
/// when server config is loaded.
///
/// Pane launchers snapshot this once per server instance. Standalone commands
/// sample it on construction. A process-global snapshot would freeze the first
/// initializing test's isolated environment for every later test in its binary.
#[expect(
    clippy::disallowed_methods,
    reason = "a pane child inherits the server's environment verbatim; it is copied, not interpreted, and pane launch policy then edits the copy"
)]
fn base_env() -> BTreeMap<OsString, OsString> {
    std::env::vars_os().collect()
}

/// The current user's passwd home directory, read once per process.
pub(crate) fn passwd_home() -> Option<OsString> {
    let mut buf: Vec<libc::c_char> = vec![0; PASSWD_BUFFER_INITIAL_BYTES];
    loop {
        // SAFETY: an all-zero passwd value has null pointers and zero scalars,
        // all valid initial values for getpwuid_r to overwrite.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: `entry`, `buf`, and `result` are writable values of the
        // sizes required by getpwuid_r; the function does not retain them.
        let status = unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                &mut entry,
                buf.as_mut_ptr(),
                buf.len(),
                &mut result,
            )
        };
        if status == libc::ERANGE && buf.len() < PASSWD_BUFFER_MAX_BYTES {
            buf.resize(buf.len() * PASSWD_BUFFER_GROWTH_FACTOR, 0);
            continue;
        }
        if status != 0 || result.is_null() || entry.pw_dir.is_null() {
            return None;
        }
        // SAFETY: after a successful getpwuid_r call, pw_dir is a
        // NUL-terminated string inside the still-live result buffer.
        let bytes = unsafe { std::ffi::CStr::from_ptr(entry.pw_dir) }.to_bytes();
        return Some(OsStr::from_bytes(bytes).to_owned());
    }
}

/// A NUL-terminated copy of `value`, refusing an interior NUL.
pub(crate) fn c_string(value: &OsStr, what: &str) -> io::Result<CString> {
    CString::new(value.as_bytes()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{what} contains a NUL byte"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_test_support::fixture;
    use shepr_test_support::fixture::resolved_shell as test_shell;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    fn candidate_paths(spec: &LaunchSpec) -> Vec<&Path> {
        spec.candidates.iter().map(|c| c.path.as_path()).collect()
    }

    fn env_of(candidate: &LaunchCandidate) -> BTreeMap<OsString, OsString> {
        candidate
            .envp
            .iter()
            .map(|entry| {
                let bytes = entry.as_bytes();
                let split = bytes
                    .iter()
                    .position(|byte| *byte == b'=')
                    .expect("environment entry has a separator");
                (
                    OsStr::from_bytes(&bytes[..split]).to_owned(),
                    OsStr::from_bytes(&bytes[split + 1..]).to_owned(),
                )
            })
            .collect()
    }

    fn abs(path: impl AsRef<Path>) -> AbsolutePath {
        AbsolutePath::new(path.as_ref()).expect("test cwd is absolute")
    }

    #[test]
    fn padded_or_relative_home_is_not_a_cwd_fallback() {
        let _env = shepr_test_support::IsolatedEnv::new();
        for home in ["/home/pane ", "relative", ""] {
            let mut command =
                PtyCommand::interactive_shell(&test_shell(fixture::path_str()), false);
            command.env(EnvVar::Home, home);
            assert_eq!(
                command.cwd_candidates(None).expect("candidates"),
                vec![AbsolutePath::root()]
            );
        }
    }

    #[test]
    fn env_edits_are_visible_before_spawn() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let mut cmd = PtyCommand::interactive_shell(&test_shell(fixture::path_str()), false);
        cmd.envs.insert("SHEPR_PTY_TEST_KEY".into(), "value".into());
        assert_eq!(cmd.get_env("SHEPR_PTY_TEST_KEY"), Some(OsStr::new("value")));
        cmd.envs.remove(OsStr::new("SHEPR_PTY_TEST_KEY"));
        assert!(cmd.get_env("SHEPR_PTY_TEST_KEY").is_none());
        cmd.env_remove(EnvVar::Shell);
        assert!(cmd.get_env("SHELL").is_none());
    }

    #[test]
    fn the_launch_carries_exactly_the_command_env() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let mut cmd = PtyCommand::interactive_shell(&test_shell(fixture::path_str()), false);
        cmd.envs.insert("SHEPR_PTY_TEST_SET".into(), "1".into());
        cmd.envs.insert("SHEPR_PTY_TEST_REMOVED".into(), "1".into());
        cmd.envs.remove(OsStr::new("SHEPR_PTY_TEST_REMOVED"));
        let spec = cmd.launch_spec(None).expect("build launch");
        for candidate in &spec.candidates {
            let env = env_of(candidate);
            assert_eq!(
                env.get(OsStr::new("SHEPR_PTY_TEST_SET")),
                Some(&OsString::from("1"))
            );
            assert!(!env.contains_key(OsStr::new("SHEPR_PTY_TEST_REMOVED")));
        }
    }

    #[test]
    fn each_candidate_sets_pwd_to_its_directory_and_drops_server_oldpwd() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let scratch = shepr_test_support::ScratchDir::new("pty-command-cwd-env");
        let mut cmd = PtyCommand::interactive_shell(&test_shell(fixture::path_str()), false);
        cmd.cwd(&abs(scratch.path()));
        cmd.env(EnvVar::Home, "/");
        cmd.env(ChildEnv::Pwd, "/server/working-directory");
        cmd.env(ChildEnv::Oldpwd, "/server/previous-directory");

        let spec = cmd.launch_spec(None).expect("build launch");
        assert_eq!(spec.candidates[0].path.as_path(), scratch.path());
        for candidate in &spec.candidates {
            let env = env_of(candidate);
            assert_eq!(
                env.get(ChildEnv::Pwd.as_ref()).map(OsString::as_os_str),
                Some(candidate.path.as_os_str())
            );
            assert!(!env.contains_key(ChildEnv::Oldpwd.as_ref()));
        }
    }

    #[test]
    fn fallback_candidates_are_home_then_passwd_home_then_root_without_repeats() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let mut cmd = PtyCommand::interactive_shell(&test_shell(fixture::path_str()), false);
        cmd.cwd(&abs("/requested"));
        cmd.env(EnvVar::Home, "/home/user");
        let spec = cmd
            .launch_spec(Some(OsStr::new("/home/user")))
            .expect("build launch");
        assert_eq!(
            candidate_paths(&spec),
            [
                Path::new("/requested"),
                Path::new("/home/user"),
                Path::new("/")
            ]
        );

        cmd.env(EnvVar::Home, "relative/home");
        let spec = cmd
            .launch_spec(Some(OsStr::new("/passwd/home")))
            .expect("build launch");
        assert_eq!(
            candidate_paths(&spec),
            [
                Path::new("/requested"),
                Path::new("/passwd/home"),
                Path::new("/")
            ]
        );
    }

    #[test]
    fn a_required_cwd_has_no_fallback() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let mut cmd = PtyCommand::interactive_shell(&test_shell(fixture::path_str()), false);
        cmd.cwd(&abs("/requested"));
        cmd.require_cwd();
        let spec = cmd
            .launch_spec(Some(OsStr::new("/home")))
            .expect("build launch");
        assert_eq!(spec.candidates.len(), 1);
        assert_eq!(candidate_paths(&spec), [Path::new("/requested")]);
    }

    #[test]
    fn the_child_sees_the_selected_shell_not_an_inherited_shell_env() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let mut cmd = PtyCommand::interactive_shell(&test_shell(fixture::path_str()), false);
        cmd.env(EnvVar::Shell, "/__shepr_missing_shell__");
        let spec = cmd.launch_spec(None).expect("build launch");
        for candidate in &spec.candidates {
            assert_eq!(
                env_of(candidate).get(OsStr::new("SHELL")),
                Some(&OsString::from(fixture::path_str()))
            );
        }
    }

    #[test]
    fn command_debug_omits_agent_arguments_and_environment() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let mut cmd = PtyCommand::interactive_shell(&test_shell(fixture::path_str()), true);
        cmd.env(EnvVar::Path, "/private-value");
        cmd.agent("claude", vec!["private-prompt".into()]);
        for output in [format!("{cmd:?}"), format!("{cmd:#?}")] {
            assert!(!output.contains("private-value"));
            assert!(!output.contains("private-prompt"));
        }
    }

    #[test]
    fn absolute_agent_is_tried_once_even_without_search_directories() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let mut cmd = PtyCommand::interactive_shell(&test_shell(fixture::path_str()), false);
        cmd.cwd(&abs("/project"));
        for path in [None, Some(""), Some(".:relative"), Some("/a::relative:/b")] {
            cmd.env_remove(EnvVar::Path);
            if let Some(path) = path {
                cmd.env(EnvVar::Path, path);
            }
            cmd.agent("/chosen/agent", vec![]);
            let spec = cmd.launch_spec(None).expect("absolute launch");
            assert_eq!(
                spec.programs,
                [CString::new("/chosen/agent").expect("path")]
            );
            assert_eq!(spec.argv, spec.programs);
            cmd.agent("agent", vec![]);
            assert_eq!(
                cmd.launch_spec(None).is_ok(),
                path == Some("/a::relative:/b")
            );
        }
    }

    #[test]
    fn agent_argv_is_literal_and_only_the_project_is_a_candidate() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let mut cmd = PtyCommand::interactive_shell(&test_shell(fixture::path_str()), true);
        cmd.env(EnvVar::Path, ".:/first:relative::/last");
        cmd.cwd(&abs("/project"));
        let text = "--option\n$(echo hi)";
        cmd.agent("claude", vec!["--".into(), text.into()]);
        assert_eq!(cmd.program(), OsStr::new("claude"));
        let spec = cmd.launch_spec(Some(OsStr::new("/home"))).expect("launch");
        assert_eq!(candidate_paths(&spec), vec![Path::new("/project")]);
        assert_eq!(
            spec.programs
                .iter()
                .map(|p| p.to_str().expect("path"))
                .collect::<Vec<_>>(),
            ["/first/claude", "/last/claude"]
        );
        assert_eq!(
            spec.argv
                .iter()
                .map(|a| a.to_str().expect("argument"))
                .collect::<Vec<_>>(),
            ["claude", "--", text]
        );
    }

    #[test]
    fn a_login_shell_gets_a_dash_argv0_and_no_arguments() {
        let _env = shepr_test_support::IsolatedEnv::new();
        // host-program-ok: the path is only turned into an argv, never run.
        let cmd = PtyCommand::interactive_shell(&test_shell("/bin/zsh"), true);
        let spec = cmd.launch_spec(None).expect("build launch");
        assert_eq!(spec.argv.len(), 1);
        assert_eq!(spec.argv[0].as_bytes(), b"-zsh");
    }
}
