use super::*;
use crate::failure::SSH_OWN_FAILURE_EXIT_CODE;
use crate::preflight::{MachineCheck, classify_check};
use crate::ssh_paths::ssh_control_path_under;
use shepr_core::socket_path::fits_unix_socket_path;
use shepr_launch::{EndpointFailure, FailureCause, FailureDisposition, SshFailureClass};
use std::fs;
use std::thread;

#[test]
fn drive_wait_must_fit_both_the_duration_and_the_clock() {
    let start = Instant::now();
    for wait in [Duration::MAX, Duration::from_secs(u64::MAX / 2)] {
        let error = drive_deadline(start, wait).expect_err("unrepresentable deadline");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
    assert_eq!(
        drive_deadline(start, Duration::ZERO).expect("round trip"),
        start + SSH_COMMAND_TIMEOUT
    );
}

#[test]
fn ssh_check_command_quotes_remote_target() {
    let target = SshTarget::parse("host name").expect("test precondition");
    assert_eq!(ssh_check_command(&target), "ssh 'host name'");
}

/// Whether this error leaves the remote executable's discovery knowledge intact.
fn preserves_discovery(error: &io::Error) -> bool {
    crate::failure::failure_evidence(error).preserves_discovery()
}

/// Paths whose root doubles as the XDG runtime root; the managed config
/// directories are created in the profile runtime directory under it.
fn test_app_paths() -> shepr_paths::AppPaths {
    let root = shepr_test_support::ScratchDir::new("remote-ssh");
    shepr_paths::AppPaths::rooted_at(root.socket_root(), Some(&root), None)
        .expect("scratch roots fit a socket")
}

/// The control socket's directory. These tests render config text and
/// never bind the socket, so it names a directory as short as a real
/// `/run/user/<uid>`, which no scratch directory under the build tree is.
fn test_control_dir() -> &'static Path {
    Path::new("/nonexistent/ssh")
}

fn write_test_managed_ssh_config(
    target: &SshTarget,
    paths: &shepr_paths::AppPaths,
    control_dir: &Path,
) -> io::Result<ManagedSshConfig> {
    let runtime_dir = ensure_ssh_runtime_dir(paths)?;
    let control_path = ssh_control_path_under(control_dir, SshControlKey::for_target(target))?;
    write_managed_ssh_config_at(runtime_dir, control_path)
}

fn example_target() -> SshTarget {
    SshTarget::parse("example").expect("test precondition")
}

/// A `RemoteSsh` for `example` over a managed config that names no bindable socket.
fn test_ssh() -> RemoteSsh {
    let managed_config =
        write_test_managed_ssh_config(&example_target(), &test_app_paths(), test_control_dir())
            .expect("test precondition");
    RemoteSsh::test_with_state(
        SshTarget::parse("example").expect("test precondition"),
        managed_config,
    )
}

#[test]
fn managed_ssh_config_includes_user_config_then_fallback() {
    use std::os::unix::fs::PermissionsExt;

    let paths = test_app_paths();
    let managed_config =
        write_test_managed_ssh_config(&example_target(), &paths, test_control_dir())
            .expect("write managed config");
    let path = managed_config.options.config_path.clone();
    let control_path = managed_config.options.control_path.clone();
    let contents = std::fs::read_to_string(&path).expect("read keepalive config");

    // shepr's fallback transport settings are present...
    assert!(
        contents.contains("Host *"),
        "config should add a Host * fallback block: {contents}"
    );
    let keepalive_config = crate::limits::SSH_KEEPALIVE.config_lines();
    assert!(
        contents.contains(&keepalive_config),
        "config should set the keepalive values: {contents}"
    );
    assert!(!contents.contains("ControlMaster"));
    assert!(!contents.contains("ControlPersist"));
    assert!(!contents.contains("ControlPath"));
    // ...and the user's config, then the system's, are Included before it so
    // first-value-wins keeps their own settings. The user's is left for
    // OpenSSH to expand from the passwd home, the one its keys come from, so
    // no path under `HOME` is written here.
    let user_at = contents
        .find("Include ~/.ssh/config\n")
        .expect("user config Included");
    let system_at = contents
        .find("Include /etc/ssh/ssh_config\n")
        .expect("system config Included");
    let fallback_at = contents.find("Host *").expect("fallback present");
    assert!(
        user_at < system_at && system_at < fallback_at,
        "user then system config must be Included before shepr's fallback: {contents}"
    );
    let home = paths.home_dir().expect("test home is configured");
    assert!(
        !contents.contains(&*home.to_string_lossy()),
        "the managed config names no HOME path: {contents}"
    );

    let mode = std::fs::metadata(&path)
        .expect("test precondition")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "keepalive config must be user-only");
    // The config lives in a private 0700 dir, not a predictable temp path.
    let dir = path.parent().expect("config has a parent dir");
    let dir_mode = std::fs::metadata(dir)
        .expect("test precondition")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700, "ssh config dir must be user-only");
    assert!(
        fits_unix_socket_path(&control_path),
        "control socket path must fit portable Unix socket limits"
    );

    drop(managed_config);
}

#[test]
fn helpers_for_one_target_share_a_socket_name_but_own_their_configs() {
    // No ssh process or control master is started here; this checks the
    // shared socket naming and the independent managed-config lifetimes.
    let paths = test_app_paths();
    let control_dir = test_control_dir();
    let first = write_test_managed_ssh_config(&example_target(), &paths, control_dir)
        .expect("test precondition");
    let second = write_test_managed_ssh_config(&example_target(), &paths, control_dir)
        .expect("test precondition");
    let socket = first.options.control_path.clone();
    assert_eq!(socket, second.options.control_path);
    assert_eq!(socket.parent(), Some(Path::new("/nonexistent/ssh")));
    assert_ne!(socket.parent(), first.options.config_path.parent());
    let config_path = first.options.config_path.clone();
    drop(first);
    assert!(!config_path.try_exists().expect("stat dropped config"));
    // Dropping one helper's config removes only its own directory: the
    // runtime directory the configs live in, and the other helper's
    // config, stay.
    assert_eq!(
        config_path.parent().and_then(Path::parent),
        Some(paths.runtime_dir())
    );
    assert!(
        std::fs::metadata(paths.runtime_dir())
            .expect("stat runtime directory")
            .is_dir()
    );
    assert!(
        std::fs::metadata(&second.options.config_path)
            .expect("stat surviving config")
            .is_file()
    );
}

#[test]
fn ssh_authentication_diagnostics_are_narrow() {
    let requires_authentication = |message: &str| {
        SshFailureDiagnostic::from_ssh_output(Some(SSH_OWN_FAILURE_EXIT_CODE), message).ssh_class()
            == Some(SshFailureClass::Authentication)
    };
    for message in [
        "user@host: Permission denied (publickey).",
        "Permission denied (keyboard-interactive,password).",
        "Permission denied (password).",
        "sign_and_send_pubkey: signing failed for ED25519 from agent: agent refused operation",
    ] {
        assert!(requires_authentication(message), "{message}");
    }
    for message in [
        "Host key verification failed.",
        "REMOTE HOST IDENTIFICATION HAS CHANGED!",
        "Permission denied opening /tmp/file",
        "Connection refused",
        "agent disconnected",
        "Permission denied (publickey). Host key verification failed.",
    ] {
        assert!(!requires_authentication(message), "{message}");
    }
}

#[test]
fn ssh_failure_output_wins_over_a_stdin_write_error() {
    use std::os::unix::process::ExitStatusExt as _;

    let failure = Output {
        reached_shell: false,
        status: std::process::ExitStatus::from_raw(255 << 8),
        stdout: Vec::new(),
        stderr: b"user@host: Permission denied (publickey).".to_vec(),
    };
    let output = finish_ssh_command(
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "stdin closed")),
        failure,
    )
    .expect("ssh failure output is retained");
    let error = command_failed("remote SSH connection failed", &output);
    assert!(
        SshFailureDiagnostic::from_error(&error).ssh_class()
            == Some(SshFailureClass::Authentication),
        "the authentication class must survive the failed stdin write"
    );

    let success = Output {
        reached_shell: false,
        status: std::process::ExitStatus::from_raw(0),
        stdout: Vec::new(),
        stderr: Vec::new(),
    };
    let error = finish_ssh_command(
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "stdin closed")),
        success,
    )
    .expect_err("a write failure still matters after a successful ssh command");
    assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
}

#[test]
fn silent_ssh_failure_uses_link_policy_only_after_a_remote_result() {
    use std::os::unix::process::ExitStatusExt as _;

    let output = Output {
        reached_shell: false,
        status: std::process::ExitStatus::from_raw(SSH_OWN_FAILURE_EXIT_CODE << 8),
        stdout: Vec::new(),
        stderr: Vec::new(),
    };
    let first = command_failed("remote SSH connection failed", &output);
    assert_eq!(
        SshFailureDiagnostic::from_error(&first).ssh_class(),
        Some(SshFailureClass::Unrecognized)
    );
    assert!(
        EndpointFailure::from_error(&first)
            .disposition()
            .needs_attention()
    );

    let output = Output {
        reached_shell: true,
        ..output
    };
    let established = command_failed("remote SSH connection failed", &output);
    assert_eq!(
        SshFailureDiagnostic::from_error(&established).ssh_class(),
        Some(SshFailureClass::Link)
    );
    assert_eq!(
        EndpointFailure::from_error(&established).disposition(),
        FailureDisposition::Offline
    );
    assert!(preserves_discovery(&established));
}

#[test]
fn bridge_options_keep_temporary_config_alive_after_helper_drop() {
    let paths = test_app_paths();
    let config = write_test_managed_ssh_config(&example_target(), &paths, test_control_dir())
        .expect("test precondition");
    let path = config.options.config_path.clone();
    let worker_options = config.options.clone();
    drop(config);
    assert!(std::fs::metadata(&path).expect("stat config").is_file());
    drop(worker_options);
    assert!(!path.try_exists().expect("stat dropped config"));
}

#[test]
fn authentication_command_uses_shared_transport_without_askpass_or_host_key_relaxation() {
    let paths = test_app_paths();
    let config = write_test_managed_ssh_config(&example_target(), &paths, test_control_dir())
        .expect("test precondition");
    let ssh = RemoteSsh::test_with_state(
        SshTarget::parse("example").expect("test precondition"),
        config,
    );
    let command = ssh.authentication_command();
    assert!(
        command
            .get_args()
            .any(|arg| arg == ssh.options().config_path.as_os_str())
    );
    assert_eq!(command.get_program(), "ssh");
    let args = command
        .get_args()
        .map(|arg| arg.to_string_lossy())
        .collect::<Vec<_>>();
    for required in [
        ssh_options::CONTROL_MASTER,
        &format!(
            "ControlPersist={}",
            crate::limits::SSH_CONTROL_PERSIST.as_secs()
        ),
        ssh_options::BATCH_MODE_NO,
        ssh_options::STRICT_HOST_KEY_CHECKING,
        ssh_options::REMOTE_COMMAND_NONE,
        ssh_options::LOG_LEVEL_ERROR,
        &format!(
            "NumberOfPasswordPrompts={}",
            crate::limits::SSH_AUTHENTICATION_PASSWORD_PROMPTS
        ),
        &format!(
            "ConnectTimeout={}",
            crate::limits::SSH_CONNECT_TIMEOUT.as_secs()
        ),
        &format!(
            "ConnectionAttempts={}",
            crate::limits::SSH_CONNECTION_ATTEMPTS
        ),
    ] {
        assert!(args.iter().any(|arg| arg == required), "missing {required}");
    }
    assert_eq!(&args[args.len() - 3..], &["-T", "example", "exit"]);
    let env = command.get_envs().collect::<Vec<_>>();
    assert!(env.iter().any(
        |(key, value)| *key == std::ffi::OsStr::new("SSH_ASKPASS_REQUIRE")
            && *value == Some(std::ffi::OsStr::new("never"))
    ));
    assert!(
        env.iter()
            .any(|(key, value)| *key == std::ffi::OsStr::new("SSH_ASKPASS") && value.is_none())
    );
}

#[test]
fn remote_ssh_command_uses_managed_config_when_present() {
    let paths = test_app_paths();
    let managed_config =
        write_test_managed_ssh_config(&example_target(), &paths, test_control_dir())
            .expect("write managed config");
    let config_path = managed_config.options.config_path.clone();
    let control_path = managed_config.options.control_path.clone();
    let ssh = RemoteSsh::test_with_state(
        SshTarget::parse("example").expect("test precondition"),
        managed_config,
    );

    let command = ssh.command();
    let args = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect::<Vec<_>>();

    assert_eq!(
        args[..9],
        [
            "-C".to_string(),
            "-F".to_string(),
            config_path.to_string_lossy().into_owned(),
            "-S".to_string(),
            control_path.to_string_lossy().into_owned(),
            "-o".to_string(),
            ssh_options::CONTROL_MASTER.to_string(),
            "-o".to_string(),
            format!(
                "ControlPersist={}",
                crate::limits::SSH_CONTROL_PERSIST.as_secs()
            ),
        ]
    );
    assert_eq!(&args[args.len() - 2..], ["-T", "example"]);
}

#[test]
fn exit_sweep_removes_what_owners_left_behind() {
    let registry: &'static TeardownRegistry = Box::leak(Box::new(TeardownRegistry::new()));
    let root = shepr_test_support::ScratchDir::new("teardown");
    let leaked = root.join("leaked");
    let released = root.join("released");
    fs::create_dir_all(&leaked).expect("test precondition");
    fs::create_dir_all(&released).expect("test precondition");

    // An owner still alive at exit (a writer thread that has not run its drop yet).
    let stuck = registry
        .register(directory_teardown(leaked.clone()))
        .expect("register");
    // An owner that finished its own teardown: it is no longer the sweep's business.
    drop(
        registry
            .register(directory_teardown(released.clone()))
            .expect("register"),
    );
    assert!(!released.try_exists().expect("stat released directory"));
    fs::create_dir(&released).expect("reuse path");

    let started = Instant::now();
    registry.release_all(Duration::from_millis(50));
    assert!(started.elapsed() < Duration::from_secs(2));
    let late = root.join("late");
    fs::create_dir(&late).expect("late directory");
    assert!(registry.register(directory_teardown(late.clone())).is_err());
    assert!(!late.try_exists().expect("stat late directory"));
    assert!(
        !leaked.try_exists().expect("stat leaked directory"),
        "the sweep removes what is still registered"
    );
    fs::create_dir(&leaked).expect("reuse swept path");
    drop(stuck);
    assert!(leaked.try_exists().expect("stat replacement"));
    assert!(
        released.try_exists().expect("stat released directory"),
        "deregistered resources are left alone"
    );
}

#[test]
fn a_blocked_owner_does_not_hold_the_registry_or_repeat_cleanup() {
    let registry = Box::leak(Box::new(TeardownRegistry::new()));
    let started = Arc::new(std::sync::Barrier::new(2));
    let finish = Arc::new(std::sync::Barrier::new(2));
    let owner = registry
        .register(Box::new({
            let (started, finish) = (Arc::clone(&started), Arc::clone(&finish));
            move || {
                started.wait();
                finish.wait();
            }
        }))
        .expect("register");
    let worker = thread::spawn(move || drop(owner));
    started.wait();
    assert!(registry.pending.try_lock().is_ok());
    registry.release_all(Duration::ZERO);
    finish.wait();
    worker.join().expect("owner");
}

#[test]
fn exit_sweep_waits_for_owners_that_are_already_dropping() {
    let registry: &'static TeardownRegistry = Box::leak(Box::new(TeardownRegistry::new()));
    let root = shepr_test_support::ScratchDir::new("owner-release");
    let registration = registry
        .register(directory_teardown(root.join("directory")))
        .expect("register");
    let owner = thread::spawn(move || {
        thread::sleep(Duration::from_millis(20));
        drop(registration);
    });
    let started = Instant::now();
    registry.release_all(Duration::from_secs(5));
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "returns as soon as the owner deregisters"
    );
    owner.join().expect("test precondition");
}

#[test]
fn ssh_command_cannot_prompt_or_accept_unknown_hosts() {
    let ssh = test_ssh();
    let args = ssh
        .command()
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    for required in [
        "-C",
        ssh_options::BATCH_MODE_YES,
        &format!(
            "NumberOfPasswordPrompts={}",
            crate::limits::SSH_NO_PASSWORD_PROMPTS
        ),
        ssh_options::STRICT_HOST_KEY_CHECKING,
        ssh_options::REMOTE_COMMAND_NONE,
        ssh_options::LOG_LEVEL_ERROR,
        &format!(
            "ConnectTimeout={}",
            crate::limits::SSH_CONNECT_TIMEOUT.as_secs()
        ),
        &format!(
            "ConnectionAttempts={}",
            crate::limits::SSH_CONNECTION_ATTEMPTS
        ),
    ] {
        assert!(args.iter().any(|arg| arg == required), "missing {required}");
    }
    assert!(
        args.iter().all(|arg| !arg.starts_with("ServerAlive")),
        "keepalive settings must come from the managed config, not command-line overrides"
    );
    assert!(
        args.iter().any(|arg| arg == "-F"),
        "missing the managed config"
    );
}

#[test]
fn ssh_modes_override_user_remote_command_and_quiet_logging() {
    let paths = test_app_paths();
    let target = SshTarget::parse("example").expect("test precondition");
    let config = write_test_managed_ssh_config(&example_target(), &paths, test_control_dir())
        .expect("write managed config");
    let managed_contents =
        std::fs::read_to_string(&config.options.config_path).expect("read managed config");
    // The managed config includes the user's file, whose RemoteCommand and
    // LogLevel would apply unless the command line overrides them.
    assert!(managed_contents.contains("Include ~/.ssh/config"));
    let ssh = RemoteSsh::test_with_state(target, config);
    let batch_args = ssh
        .command()
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    let auth_args = ssh
        .authentication_command()
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect::<Vec<_>>();

    for args in [&batch_args, &auth_args] {
        for required in [
            "VerifyHostKeyDNS=no",
            "UpdateHostKeys=no",
            ssh_options::STRICT_HOST_KEY_CHECKING,
            ssh_options::REMOTE_COMMAND_NONE,
            ssh_options::LOG_LEVEL_ERROR,
        ] {
            assert!(args.iter().any(|arg| arg == required), "missing {required}");
        }
    }
    assert!(
        batch_args
            .iter()
            .any(|arg| arg == ssh_options::BATCH_MODE_YES)
    );
    assert!(
        auth_args
            .iter()
            .any(|arg| arg == ssh_options::BATCH_MODE_NO)
    );
}

#[test]
fn missing_local_ssh_is_reported_as_local_setup_not_remote_incompatibility() {
    let error = local_setup_error(
        "could not start local ssh",
        io::Error::from(io::ErrorKind::NotFound),
    );
    let failure = EndpointFailure::from_error(&error);
    assert_eq!(failure.cause(), FailureCause::LocalSetup);
    assert_ne!(failure.disposition(), FailureDisposition::Incompatible);
    assert!(failure.disposition().needs_attention());
    assert!(error.to_string().contains("local ssh"));
    assert!(matches!(
        classify_check(Err(error)),
        MachineCheck::Failed(_)
    ));
}

#[test]
fn local_setup_diagnostics_require_an_explicit_local_boundary() {
    for kind in [
        io::ErrorKind::InvalidInput,
        io::ErrorKind::NotFound,
        io::ErrorKind::PermissionDenied,
    ] {
        let error = io::Error::new(kind, "operation failed");
        let untyped = EndpointFailure::from_error(&error);
        assert!(
            !untyped.disposition().needs_attention(),
            "an unwrapped {kind} does not prove a local setup failure"
        );

        let local = local_setup_error("test local setup", io::Error::new(kind, "operation failed"));
        let failure = EndpointFailure::from_error(&local);
        assert!(
            matches!(
                failure.cause(),
                FailureCause::LocalSetup | FailureCause::InvalidLocalSetup
            ),
            "{kind}"
        );
        assert!(failure.disposition().needs_attention(), "{kind}");
    }
}

#[test]
fn an_attempt_deadline_shortens_and_then_refuses_commands() {
    let mut ssh = test_ssh();
    let now = Instant::now();
    ssh.set_attempt_deadline(now + Duration::from_secs(2));
    let timeout = ssh.command_timeout(now).expect("time is left");
    assert_eq!(timeout.deadline.duration_since(now), Duration::from_secs(2));
    assert!(!timeout.authentication_candidate);

    ssh.set_attempt_deadline(now + SSH_COMMAND_TIMEOUT + Duration::from_secs(5));
    let timeout = ssh.command_timeout(now).expect("a round trip fits");
    assert_eq!(timeout.deadline.duration_since(now), SSH_COMMAND_TIMEOUT);
    assert!(timeout.authentication_candidate);

    ssh.set_attempt_deadline(now);
    let error = ssh
        .command_timeout(now)
        .expect_err("no command may start past the deadline");
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    // Treated as a dropped link: no rediscovery, and a retry rather than attention.
    assert!(preserves_discovery(&error));
    assert_eq!(
        EndpointFailure::from_error(&error).disposition(),
        FailureDisposition::Offline
    );
    // The refusal happens before ssh is spawned.
    let error = ssh
        .sh_output(&PosixScript::new("true\n"))
        .expect_err("refused");
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
}

#[test]
fn a_round_trip_timeout_can_prompt_but_an_attempt_deadline_stays_offline() {
    let round_trip = classify_command_timeout(
        io::Error::new(io::ErrorKind::TimedOut, "SSH command timed out"),
        true,
    );
    let diagnostic = SshFailureDiagnostic::from_error(&round_trip);
    assert!(diagnostic.ssh_class() == Some(SshFailureClass::AuthenticationPending));
    assert!(preserves_discovery(&round_trip));
    assert_ne!(
        EndpointFailure::from_error(&round_trip).disposition(),
        FailureDisposition::Offline
    );

    let attempt = classify_command_timeout(
        io::Error::new(io::ErrorKind::TimedOut, "SSH command timed out"),
        false,
    );
    let diagnostic = SshFailureDiagnostic::from_error(&attempt);
    assert_ne!(
        diagnostic.ssh_class(),
        Some(SshFailureClass::AuthenticationPending)
    );
    assert_eq!(
        EndpointFailure::from_error(&attempt).disposition(),
        FailureDisposition::Offline
    );
}

#[test]
fn window_login_asks_before_trust_and_forces_one_interactive_attempt() {
    let paths = test_app_paths();
    let target = example_target();
    let config =
        write_test_managed_ssh_config(&target, &paths, test_control_dir()).expect("config");
    let helper = Path::new("/nonexistent/shepr-gui");
    let login = window_command_with_config(&target, helper, config);
    let command = &login.command;
    for option in [
        "VerifyHostKeyDNS=no",
        "UpdateHostKeys=no",
        "StrictHostKeyChecking=ask",
        "BatchMode=no",
        "NumberOfPasswordPrompts=1",
    ] {
        assert!(command.get_args().any(|value| value == option));
    }
    for (name, value) in [
        ("SSH_ASKPASS", helper.as_os_str()),
        ("SSH_ASKPASS_REQUIRE", std::ffi::OsStr::new("force")),
        ("SHEPR_ASKPASS", login.prompt_socket().as_os_str()),
    ] {
        assert!(
            command
                .get_envs()
                .any(|(key, v)| key == name && v == Some(value))
        );
    }
}
