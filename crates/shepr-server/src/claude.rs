//! The private exec step runs after pane chdir, outside the server loop.
//! No credential or helper command goes into the launch plan or resume text.
use std::os::unix::ffi::OsStringExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use shepr_core::env::{EnvVar, read_os, read_path};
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

fn directory() -> Option<PathBuf> {
    read_path(EnvVar::ClaudeConfigDir)
        .ok()
        .flatten()
        .or_else(|| {
            read_path(EnvVar::Home)
                .ok()
                .flatten()
                .map(|home| home.join(".claude"))
        })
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
    if directory().as_deref() == Some(path) {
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

fn refused(master: bool, code: u8, reason: &'static str) -> &'static str {
    if master {
        use std::io::Write as _;
        // stdout-handoff-ok: private launcher failure before exit.
        let mut pipe = std::io::stdout().lock();
        pipe.write_all(&[code]).and_then(|()| pipe.flush()).ok();
    }
    reason
}

/// Called by the daemon before starting any server machinery.
pub fn exec(args: impl Iterator<Item = std::ffi::OsString>, master: bool) -> &'static str {
    let Ok(cwd) = std::env::current_dir() else {
        return refused(
            master,
            NO_DIRECTORY,
            "cannot enter Claude working directory",
        );
    };
    let mut paths: Vec<_> =
        std::env::split_paths(&read_os(EnvVar::Path).ok().flatten().unwrap_or_default())
            .filter(|p| p.is_absolute())
            .collect();
    if let Ok(Some(home)) = read_path(EnvVar::Home) {
        paths.push(home.join(".local/bin"));
    }
    let Some(program) = paths.iter().map(|p| p.join("claude")).find(|p| {
        shepr_platform::classify_executable(p) == shepr_platform::ExecutableStatus::Executable
    }) else {
        return refused(master, MISSING, "cannot find Claude Code");
    };
    let mut child = shepr_platform::child_command(program, &cwd);
    child.args(args);
    let selected = login(
        || directory().map_or(SavedLogin::Unavailable, shepr_usage::active_claude_login),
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
            return "cannot report Master login";
        }
    }
    match selected {
        ClaudeLogin::Token(bytes) => {
            child.env(
                EnvVar::ClaudeOauthToken,
                std::ffi::OsString::from_vec(bytes),
            );
        }
        ClaudeLogin::HelperFailed => return "Claude token command failed",
        ClaudeLogin::File | ClaudeLogin::ApiKey => {}
    }
    drop(child.exec());
    "cannot start Claude Code"
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_test_support::IsolatedEnv;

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
