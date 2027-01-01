//! The `shepr-server` executable: the headless server, run in the foreground.
//!
//! It owns config validation for the serving host, the PTYs, persistence and
//! the socket listeners, and takes almost no arguments: `--version` prints the
//! build identity the client compares against, and the private
//! `--client-spawned` marks a launch by a shepr client.

use std::fmt::Display;
use std::process::ExitCode;

use shepr_launch::daemon_exit::DaemonExit;
use shepr_launch::guidance::server_ready_hint;
use shepr_launch::invocation::{
    SERVER_BINARY_NAME, ServerInvocation, server_usage, server_version_line,
};
use shepr_launch::limits::BOOT_LOG_PANIC_REPORTS;
use shepr_launch::process_status::ProcessStatus;
use shepr_server::{RunServerError, ServerReady, run_server};

/// Shadows std's `eprintln!` for this file. The std macro panics when the
/// write fails, and the server's stderr can be a terminal that is gone (EIO
/// after a hangup) or a closed pipe (EPIPE): a daemon that outlives its
/// launcher must not panic, or exit 101, over a message nobody can read.
macro_rules! eprintln {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        // A failed write has nowhere to be reported.
        writeln!(std::io::stderr(), $($arg)*).ok();
    }};
}

fn main() -> ExitCode {
    shepr_server::log_panics();
    let mut args = std::env::args_os().skip(1);
    let mode = args.next();
    let master = mode.as_deref() == Some(std::ffi::OsStr::new(shepr_server::claude::MASTER));
    if master || mode.as_deref() == Some(std::ffi::OsStr::new(shepr_server::claude::LAUNCH)) {
        eprintln!("{}", shepr_server::claude::exec(args, master));
        return ExitCode::FAILURE;
    }
    // First, before anything can take long: the server outlives the terminal
    // or shell that launched it, so a hangup must not reach its default action
    // before the signal task that logs and ignores it exists.
    if let Err(error) = shepr_platform::ignore_server_hangup() {
        eprintln!("{SERVER_BINARY_NAME}: could not ignore hangup signals: {error}");
        return exit_with(DaemonExit::Failed);
    }
    let args: Vec<String> = match std::env::args_os()
        .skip(1)
        .map(std::ffi::OsString::into_string)
        .collect()
    {
        Ok(args) => args,
        Err(_) => return usage_error("arguments must be valid UTF-8"),
    };
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    match ServerInvocation::parse(&args) {
        Some(ServerInvocation::Serve { client_spawned }) => serve(client_spawned),
        Some(ServerInvocation::Version) => {
            shepr_platform::begin_cli_output();
            println!("{}", server_version_line());
            ExitCode::SUCCESS
        }
        None => {
            let index = if ServerInvocation::parse(&args[..1]).is_some() {
                2
            } else {
                1
            };
            usage_error(&format!("unexpected argument at position {index}"))
        }
    }
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("error: {message}");
    eprintln!("{}", server_usage());
    ExitCode::from(ProcessStatus::Usage.code())
}

/// Validates the config for the serving host and runs the server until it
/// stops. The working directory a client handed over travels in
/// `SHEPR_STARTUP_CWD`, which `resolve_for_server` reads.
///
/// The launcher's boot log stays on stderr until the server log opens
/// and redirection succeeds. Bound panic reports before starting any worker,
/// including the detached readiness reporter, which can itself fail to start.
fn serve(client_spawned: bool) -> ExitCode {
    if client_spawned {
        cap_panic_reports();
    }
    let paths = match shepr_paths::AppPaths::resolve_for_server() {
        Ok(paths) => paths,
        Err(errors) => return config_error(errors.messages()),
    };
    let config = match shepr_config::load_server_validated(&paths) {
        Ok(config) => config,
        Err(diagnostics) => return config_error(&diagnostics),
    };
    let on_ready = move |ready: &ServerReady| {
        report_ready(client_spawned, ready, shepr_platform::redirect_stderr_to_null);
    };
    match run_server(&config, on_ready) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => report_server_error(&error),
    }
}

fn report_ready(
    client_spawned: bool,
    ready: &ServerReady,
    redirect: impl FnOnce() -> std::io::Result<()>,
) {
    if !client_spawned || ready.log_file_unavailable.is_some() {
        eprintln!("{ready}\n{}", server_ready_hint());
    } else if let Err(error) = redirect() {
        // The file subscriber remains active. The boot log gets this
        // one failure and whatever remains of its panic allowance.
        eprintln!("{SERVER_BINARY_NAME}: could not detach stderr from the boot log: {error}");
        shepr_platform::structured_log!(
            WARN, event = logging.redirect, outcome = Error, %error,
            "could not detach stderr from the boot log"
        );
    }
}

/// The startup hook already excludes payloads and thread names and limits
/// the path to 160 characters (at most 640 UTF-8 bytes). Its entire stderr
/// line fits in 1 KiB. After eight reports, keep logging to the rotating
/// file without reaching stderr, even if detachment failed.
fn cap_panic_reports() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let previous = std::panic::take_hook();
    let remaining = AtomicUsize::new(BOOT_LOG_PANIC_REPORTS);
    std::panic::set_hook(Box::new(move |info| {
        if remaining
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
            .is_ok()
        {
            previous(info);
        } else {
            shepr_platform::structured_log!(
                ERROR, event = server.panic, outcome = Panicked,
                thread = ?std::thread::current().id(),
                location = ?info.location(),
                "server panic"
            );
        }
    }));
}

fn exit_with(class: DaemonExit) -> ExitCode {
    ExitCode::from(class.process_status().code())
}

fn config_error<I, D>(diagnostics: I) -> ExitCode
where
    I: IntoIterator<Item = D>,
    D: Display,
{
    eprintln!("{SERVER_BINARY_NAME}: configuration error:");
    for diagnostic in diagnostics {
        eprintln!("  {diagnostic}");
    }
    exit_with(DaemonExit::ConfigRefused)
}

/// Maps a `RunServerError` onto `shepr_launch::daemon_exit::DaemonExit`. The
/// classification stays here in the daemon main, not in shepr-launch, because
/// it matches `RunServerError`, which lives in shepr-server, a crate above
/// shepr-launch; launch owns only the `DaemonExit` vocabulary it maps onto.
///
/// A server already holding the runtime, by either socket or by the data lock,
/// reads the same to the operator and ends with the same exit code.
fn report_server_error(error: &RunServerError) -> ExitCode {
    let class = match error {
        RunServerError::AlreadyRunning { path } => {
            eprintln!(
                "error: {}",
                shepr_launch::guidance::server_already_running()
            );
            eprintln!("socket: {}", path.display());
            DaemonExit::AlreadyRunning
        }
        RunServerError::DataDirHeld { directory } => {
            eprintln!(
                "error: {}",
                shepr_launch::guidance::server_already_running()
            );
            eprintln!("data directory: {}", directory.display());
            DaemonExit::AlreadyRunning
        }
        RunServerError::SessionTarget(_)
        | RunServerError::PaneLaunch(_)
        | RunServerError::Socket(_)
        | RunServerError::Runtime(_)
        | RunServerError::FinalSave(_)
        | RunServerError::WriterRetirement(_)
        | RunServerError::Lease(_)
        | RunServerError::Logging(_)
        | RunServerError::SignalInstall(_)
        | RunServerError::Shutdown(_) => {
            eprintln!("error: {error}");
            DaemonExit::Failed
        }
    };
    exit_with(class)
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_platform::tracing_backend as tracing;
    use std::sync::{Arc, Mutex};
    use tracing::span::{Attributes, Id, Record};

    // Count delivery independently of the stderr copies. In particular a
    // failed redirect must leave the file subscriber receiving every panic.
    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<tracing::Level>>>);

    impl tracing::Subscriber for Capture {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }

        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            self.0.lock().expect("events").push(*event.metadata().level());
        }
    }

    #[test]
    fn attached_boot_log_bounds_panics_on_both_failures() {
        let executable = shepr_platform::launch_executable().expect("test executable");
        for (test, notice) in [
            ("tests::open_failure", "logs: unavailable"),
            ("tests::redirect_failure", "could not detach stderr"),
        ] {
            let output = shepr_platform::child_command(&executable, std::path::Path::new("/"))
                .args(["--exact", test, "--ignored", "--nocapture"])
                .output()
                .expect("run hook in isolation");
            assert!(output.status.success());
            let text = String::from_utf8(output.stderr).expect("diagnostics");
            assert!(text.contains(notice));
            assert!(!text.contains("private"));
            assert_eq!(text.matches("server panic on").count(), BOOT_LOG_PANIC_REPORTS);
            assert!(text.len() <= (BOOT_LOG_PANIC_REPORTS + 1) * 1024);
        }
    }

    #[test]
    #[ignore = "installs a process-wide hook"]
    fn open_failure() {
        exercise_hook(true);
    }

    #[test]
    #[ignore = "installs a process-wide hook"]
    fn redirect_failure() {
        exercise_hook(false);
    }

    fn exercise_hook(unavailable: bool) {
        shepr_server::log_panics();
        cap_panic_reports();
        let capture = Capture::default();
        let _subscriber = tracing::subscriber::set_default(capture.clone());
        let ready = ServerReady {
            socket: "socket".into(),
            log_file: "server.log".into(),
            log_file_unavailable: unavailable.then(|| {
                shepr_platform::logging::FileLoggingUnavailable {
                    path: "server.log".into(),
                    reason: std::io::Error::other("open failed").into(),
                }
            }),
        };
        report_ready(true, &ready, || {
            assert!(!unavailable);
            Err(std::io::Error::other("redirect failed"))
        });
        for _ in 0..32 {
            shepr_platform::structured_log!(
                WARN, event = logging.install, outcome = Error, "private"
            );
            assert!(std::panic::catch_unwind(|| panic!("{}", "private".repeat(4096))).is_err());
        }
        let events = capture.0.lock().expect("events").clone();
        let count = |level| events.iter().filter(|&&seen| seen == level).count();
        assert_eq!(count(tracing::Level::ERROR), 32);
        assert_eq!(count(tracing::Level::WARN), 32 + usize::from(!unavailable));
    }
}
