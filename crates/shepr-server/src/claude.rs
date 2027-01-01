//! The private exec step runs after pane chdir, outside the server loop.
//! No credential or helper command goes into the launch plan or resume text.
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use shepr_core::absolute_path::AbsolutePath;
use shepr_core::env::{ConfigRoot, EnvVar, read_os, read_path};
use shepr_platform::supervised::{
    ChildBudget, ChildEnd, ChildStream, Overflow, PreparedChild, StreamSpec, SupervisedRun,
    run_supervised,
};
use shepr_usage::{ClaudeLogin, SavedLogin};

use crate::limits::{CLAUDE_HELPER_TIMEOUT, CLAUDE_TOKEN_BYTES, CLAUDE_TOKEN_MIN};

pub const MASTER: &str = "--exec-master";
// limits-exempt: fixed SHA-256 prefix on the private Master pipe.
pub(crate) const NO_EXTERNAL_LOGIN: [u8; 32] = [0; 32];
pub const LAUNCH: &str = "--exec-claude";

/// Kept outside the loggable mux evidence. Only status reports inspect a login.
pub(crate) type ReportProof = (
    shepr_mux::pane::ReportEvidence,
    Option<shepr_usage::Generation>,
);

mod pane_login;
pub(crate) use pane_login::pane_login;

/// At server open only. launch_executable follows replacement installs but
/// can also return a deleted path when there is no replacement. A pane may
/// type this path into a terminal, where control bytes are input events.
pub(crate) fn launcher(path: PathBuf) -> io::Result<String> {
    use shepr_platform::ExecutableStatus;
    let path = path
        .into_os_string()
        .into_string()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "launcher path is not UTF-8"))?;
    if path.chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "launcher path contains control characters",
        ));
    }
    match shepr_platform::classify_executable(Path::new(&path)) {
        ExecutableStatus::Executable => Ok(path),
        ExecutableStatus::Missing => Err(io::ErrorKind::NotFound.into()),
        ExecutableStatus::Uninspectable(kind) => Err(kind.into()),
        ExecutableStatus::Directory | ExecutableStatus::NotExecutable => {
            Err(io::ErrorKind::PermissionDenied.into())
        }
    }
}

/// Drive passes argv directly and restore quotes it for the shell. Both
/// must enter the host login step for Claude regardless of argv[0]. Without a
/// launcher they refuse. A plain `claude` would skip that step and could start
/// the conversation on another account or on a billed API key.
pub(crate) fn pane_command(
    launcher: &io::Result<String>,
    agent: shepr_agent::Agent,
    program: &str,
    mut args: Vec<String>,
) -> Result<(String, Vec<String>), String> {
    if agent != shepr_agent::Agent::Claude {
        return Ok((program.to_owned(), args));
    }
    let path = launcher
        .as_ref()
        .map_err(|error| format!("cannot use Claude launcher: {error}"))?;
    args.insert(0, LAUNCH.into());
    Ok((path.clone(), args))
}

fn directory() -> io::Result<Option<AbsolutePath>> {
    ConfigRoot::Claude.read()
}

fn helper(command: String, home: PathBuf, deadline: Instant) -> ClaudeLogin {
    // One reader per directory. Each private launcher has its own budget.
    static BUDGET: ChildBudget = ChildBudget::new("claude-login", 1);
    let run = SupervisedRun {
        budget: &BUDGET,
        extra_pipes: 0,
        deadline,
        streams: vec![StreamSpec {
            stream: ChildStream::Stdout,
            cap: CLAUDE_TOKEN_BYTES,
            overflow: Overflow::Terminate,
        }],
    };
    let report = run_supervised(run, move |_| {
        // host-program-ok: hrafnar runs the configured command through this shell.
        let mut child = shepr_platform::child_command("/bin/sh", &home);
        child.args(["-c", &command]);
        PreparedChild {
            command: child,
            stdin: None,
        }
    });
    if matches!(report.end, ChildEnd::Exited(status) if status.success())
        && let Some(output) = report.streams.first()
        && output.eof
        && !output.overflowed
        && output.error.is_none()
    {
        let token = output.bytes.trim_ascii();
        if token.len() >= CLAUDE_TOKEN_MIN && token.iter().all(u8::is_ascii_graphic) {
            return ClaudeLogin::Token(token.to_vec());
        }
    }
    ClaudeLogin::HelperFailed
}

fn login(active: impl FnOnce() -> SavedLogin, deadline: Instant) -> ClaudeLogin {
    let value = |key| read_os(key).ok().flatten().filter(|s| !s.is_empty());
    if let Some(token) = value(EnvVar::ClaudeOauthToken) {
        return ClaudeLogin::Token(token.into_vec());
    }
    if value(EnvVar::AnthropicApiKey).is_some() {
        return ClaudeLogin::ApiKey;
    }
    if active() != SavedLogin::AbsentOrExpired {
        return ClaudeLogin::File;
    }
    match shepr_config::claude::token_command() {
        Ok(None) => ClaudeLogin::File,
        Ok(Some(command)) => match read_path(EnvVar::Home) {
            // clock-io-ok: reading the saved login can use up the budget.
            Ok(Some(home)) if Instant::now() < deadline => helper(command, home, deadline),
            _ => ClaudeLogin::HelperFailed,
        },
        Err(_) => ClaudeLogin::HelperFailed,
    }
}

pub(crate) fn meter(
    path: &Path,
    active: &mut dyn FnMut() -> SavedLogin,
    deadline: Instant,
) -> ClaudeLogin {
    if directory().ok().flatten().as_deref() == Some(path) {
        // clock-io-ok: bound the login read, the helper process and its pipes.
        login(active, deadline.min(Instant::now() + CLAUDE_HELPER_TIMEOUT))
    } else {
        ClaudeLogin::File
    }
}

// limits-exempt: launcher status byte on the private Master pipe.
pub(crate) const READY: u8 = 1;
pub(crate) const MISSING: u8 = 2;
// limits-exempt: launcher status byte on the private Master pipe.
pub(crate) const LOGIN_FAILED: u8 = 3;
pub(crate) const NO_DIRECTORY: u8 = 4;
// limits-exempt: launcher status byte on the private Master pipe.
pub(crate) const PATH_FAILED: u8 = 5;
pub(crate) const HOME_FAILED: u8 = 6;

fn refused(master: bool, code: u8, reason: impl Into<String>) -> String {
    if master {
        use std::io::Write as _;
        // stdout-handoff-ok: private launcher failure before exit.
        let mut pipe = std::io::stdout().lock();
        pipe.write_all(&[code]).and_then(|()| pipe.flush()).ok();
    }
    reason.into()
}

// Report only the failed stage and OS cause, never arguments or environment.
fn os_failure(stage: &str, error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(errno) => format!("{stage} (errno {errno})"),
        None => format!("{stage} ({})", error.kind()),
    }
}

/// Called by the daemon before starting any server machinery.
pub fn exec(args: impl Iterator<Item = std::ffi::OsString>, master: bool) -> String {
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(error) => {
            return refused(
                master,
                NO_DIRECTORY,
                os_failure("cannot enter Claude working directory", &error),
            );
        }
    };
    // PATH is raw and admits non-UTF-8 entries. HOME is interpreted and
    // also governs login selection, even when PATH supplies the program.
    let Ok(path) = read_os(EnvVar::Path) else {
        return refused(master, PATH_FAILED, "cannot read PATH for Claude Code");
    };
    let mut paths: Vec<_> = std::env::split_paths(&path.unwrap_or_default())
        .filter(|p| p.is_absolute())
        .collect();
    let Ok(home) = read_path(EnvVar::Home) else {
        return refused(master, HOME_FAILED, "invalid HOME for Claude Code");
    };
    if let Some(home) = &home {
        paths.push(home.join(".local/bin"));
    }
    let root = ConfigRoot::Claude;
    let Ok(value) = read_path(root.variable()) else {
        return refused(master, LOGIN_FAILED, "invalid Claude config directory");
    };
    let overridden = value.is_some();
    let Ok(directory) = root.select_with(value, || Ok(home)) else {
        return refused(master, LOGIN_FAILED, "invalid Claude config directory");
    };
    let Some(program) = paths.iter().map(|p| p.join("claude")).find(|p| {
        shepr_platform::classify_executable(p) == shepr_platform::ExecutableStatus::Executable
    }) else {
        return refused(master, MISSING, "cannot find Claude Code");
    };
    let mut child = shepr_platform::child_command(program, &cwd);
    // Expand a literal ~/... for Claude too. Preserve an unset override
    // so Claude retains its normal defaults for other settings files.
    if overridden && let Some(path) = &directory {
        child.env(root.variable(), path.as_os_str());
    }
    child.args(args);
    let selected = login(
        || {
            directory.map_or(SavedLogin::Unavailable, |path| {
                shepr_usage::active_claude_login(path.into_path_buf())
            })
        },
        // clock-io-ok: bound the login read, the helper process and its pipes.
        Instant::now() + CLAUDE_HELPER_TIMEOUT,
    );
    if master {
        // Private prefix before exec, consumed before parsing any model output.
        // Report the login selected for this call before handing off stdout.
        use std::io::Write as _;
        let digest = match &selected {
            ClaudeLogin::Token(bytes) => {
                shepr_usage::Generation::external_claude(bytes).local_digest()
            }
            ClaudeLogin::HelperFailed => {
                return refused(master, LOGIN_FAILED, "Claude login failed");
            }
            _ => NO_EXTERNAL_LOGIN,
        };
        // stdout-handoff-ok: private stream prefix followed by exec into Claude.
        let mut pipe = std::io::stdout().lock();
        if pipe
            .write_all(&[READY])
            .and_then(|()| pipe.write_all(&digest))
            .and_then(|()| pipe.flush())
            .is_err()
        {
            return "cannot report Master login".into();
        }
    }
    match selected {
        ClaudeLogin::Token(bytes) => {
            child.env(
                EnvVar::ClaudeOauthToken,
                std::ffi::OsString::from_vec(bytes),
            );
        }
        ClaudeLogin::HelperFailed => return "Claude token command failed".into(),
        ClaudeLogin::File | ClaudeLogin::ApiKey => {}
    }
    os_failure("cannot start Claude Code", &child.exec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_test_support::IsolatedEnv;

    #[test]
    fn refused_roots_never_activate_the_default_login() {
        let env = IsolatedEnv::new();
        let default = env.home().join(".claude");
        assert_eq!(
            directory().expect("valid").as_deref(),
            Some(default.as_path())
        );
        for value in ["", "relative", " /padded", "/padded "] {
            env.set(EnvVar::ClaudeConfigDir, value);
            assert!(directory().is_err());
            let selected = meter(&default, &mut || panic!("inactive"), Instant::now());
            assert!(matches!(selected, ClaudeLogin::File));
            assert_eq!(
                exec(std::iter::empty(), false),
                "invalid Claude config directory"
            );
        }
        env.set(EnvVar::ClaudeConfigDir, "~/link");
        let link = env.home().join("link");
        std::os::unix::fs::symlink(&default, &link).expect("link");
        assert_eq!(directory().expect("valid").as_deref(), Some(link.as_path()));
        let raw = std::ffi::OsString::from_vec(b"/a\xff".to_vec());
        env.set(EnvVar::ClaudeConfigDir, &raw);
        assert_eq!(directory().expect("valid").expect("path"), Path::new(&raw));
    }

    #[test]
    fn pane_dispatch_uses_identity_and_quotes_each_word_once() {
        let path = Ok("/install dir/shepr-server".to_owned());
        let args = vec!["--resume".to_owned(), "id with $spaces".to_owned()];
        let (program, args) =
            pane_command(&path, shepr_agent::Agent::Claude, "renamed claude", args)
                .expect("launcher");
        assert_eq!(
            shepr_core::shell_quote::join_argv(std::iter::once(program).chain(args)),
            "'/install dir/shepr-server' --exec-claude --resume 'id with $spaces'"
        );
        let missing = Err(io::ErrorKind::NotFound.into());
        assert_eq!(
            pane_command(&missing, shepr_agent::Agent::Codex, "stand-in", vec![])
                .expect("independent program"),
            ("stand-in".to_owned(), vec![])
        );
    }

    #[test]
    fn launcher_requires_an_executable_terminal_safe_path() {
        let invalid = std::ffi::OsString::from_vec(vec![b'/', 0xff]);
        for path in [PathBuf::from(invalid), PathBuf::from("/bad\rname")] {
            assert_eq!(
                launcher(path).expect_err("invalid path").kind(),
                io::ErrorKind::InvalidData
            );
        }
        let dir = shepr_test_support::ScratchDir::new("claude-launcher");
        let installed = dir.path().join("shepr-server");
        assert_eq!(
            launcher(installed.clone()).expect_err("missing").kind(),
            io::ErrorKind::NotFound
        );
        std::os::unix::fs::symlink(shepr_test_support::fixture::path(), &installed)
            .expect("install launcher");
        assert_eq!(
            launcher(installed.clone()).expect("installed"),
            installed.to_str().expect("test path")
        );
    }

    #[test]
    fn child_reports_invalid_home_and_only_the_stage_and_errno_for_os_errors() {
        let env = IsolatedEnv::new();
        env.set(EnvVar::Home, "relative");
        env.set(EnvVar::Path, env.path());
        assert_eq!(
            exec(std::iter::empty(), false),
            "invalid HOME for Claude Code"
        );
        let error = io::Error::from_raw_os_error(13);
        assert_eq!(
            os_failure("cannot start Claude Code", &error),
            "cannot start Claude Code (errno 13)"
        );
        assert!(!os_failure("exec", &io::Error::other("private")).contains("private"));
    }

    #[test]
    fn fallback_is_host_local_and_never_overrides_explicit_credentials() {
        let env = IsolatedEnv::new();
        let home = env.home();
        let config = home.join(".config/hrafnar");
        std::fs::create_dir_all(&config).expect("global config");
        let file = config.join("config.toml");
        let write = |command: &str| {
            std::fs::write(
                &file,
                format!("[_defaults]\nclaude_token_command = '{command}'\n"),
            )
            .expect("helper");
        };
        write(r#"test "$PWD" = "$HOME" && ! read x && printf %032d 1"#);
        let path = home.join(".claude");
        let check =
            |dir: &Path, saved| meter(dir, &mut || saved, Instant::now() + CLAUDE_HELPER_TIMEOUT);
        assert!(matches!(
            check(&home, SavedLogin::Current),
            ClaudeLogin::File
        ));
        assert!(matches!(
            check(&home, SavedLogin::AbsentOrExpired),
            ClaudeLogin::File
        ));
        assert!(matches!(
            check(&path, SavedLogin::Unavailable),
            ClaudeLogin::File
        ));
        assert!(matches!(
            meter(&path, &mut || SavedLogin::AbsentOrExpired, Instant::now()),
            ClaudeLogin::HelperFailed
        ));
        assert!(matches!(
            check(&path, SavedLogin::Current),
            ClaudeLogin::File
        ));
        assert!(
            matches!(check(&path, SavedLogin::AbsentOrExpired), ClaudeLogin::Token(t) if t.len() == 32)
        );
        assert!(env.get(EnvVar::ClaudeOauthToken).is_none());
        for command in [
            "printf short",
            "printf %032d 1; exit 1",
            "printf %05000d 1",
            "printf %032d 1; echo extra; echo extra",
        ] {
            write(command);
            assert!(matches!(
                check(&path, SavedLogin::AbsentOrExpired),
                ClaudeLogin::HelperFailed
            ));
        }
        env.set(EnvVar::AnthropicApiKey, "billing");
        assert!(matches!(
            check(&path, SavedLogin::AbsentOrExpired),
            ClaudeLogin::ApiKey
        ));
        env.set(EnvVar::ClaudeOauthToken, "explicit");
        assert!(
            matches!(meter(&path, &mut || panic!("unexpected saved login read"), Instant::now()), ClaudeLogin::Token(t) if t == b"explicit")
        );
    }
}
