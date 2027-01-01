use std::io::IsTerminal;

use clap::ArgMatches;

use shepr_api::client::{ApiClient, ApiClientError};
use shepr_api::schema::{Request, ResponseResult};
use shepr_launch::invocation::{
    COMMAND_DETECT, COMMAND_MAN, COMMAND_REMOTE_CLIENT_BRIDGE, COMMAND_REMOTE_WAIT_FOR_SERVER,
    COMMAND_STATUS, COMMAND_STOP, FLAG_START, option_name_from_flag,
};

pub(crate) fn write_output(
    mut writer: impl std::io::Write,
    arguments: std::fmt::Arguments<'_>,
) -> std::io::Result<()> {
    writer.write_fmt(arguments)?;
    writer.flush()
}

/// Stop writes its own rows without restoring SIGPIPE. It must finish the
/// local stop even if the pipe closes during the remote rows.
pub(crate) fn write_cli_output(arguments: std::fmt::Arguments<'_>) -> std::io::Result<()> {
    if output_capture::write(arguments) {
        return Ok(());
    }
    shepr_platform::begin_cli_output();
    write_output(std::io::stdout().lock(), arguments)
}

macro_rules! outputln {
    ($($arg:tt)*) => {
        $crate::cli::write_cli_output(format_args!("{}\n", format_args!($($arg)*)))
    };
}

mod detect;
mod drive;
mod error;
mod fleet;
mod man;
mod matches;
mod spec;
mod status;
mod stop;

pub(crate) use error::{CliError, finish_client, print_notice};
pub(crate) type CliResult<T> = Result<T, CliError>;

/// A top-level command after clap has parsed argv once. Launch modes and CLI
/// command groups are explicit, and CLI groups already contain typed values.
pub(crate) enum Launch {
    Help,
    Version,
    Tui,
    /// The SSH bridge that only attaches to this host's running server.
    ClientBridge,
    /// The SSH bridge that starts this host's server when none runs, for a
    /// caller of the named build.
    StartingClientBridge(shepr_protocol::BuildIdentity),
    WaitForServer,
    Cli(Box<CliCommand>),
}

pub(crate) enum CliCommand {
    Status(status::Command),
    ClientStatus { json: bool },
    Stop(stop::Command),
    Detect(detect::Command),
    Man(man::Command),
    Drive(drive::Command),
    MasterDrive,
}

/// Keep diagnostics independent of argv. In particular, serde errors can
/// include the actual contents of a private profile.
#[derive(Debug, PartialEq, Eq)]
enum ParseError {
    Conflict(&'static str),
    InvalidReview,
    Mismatch,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conflict(reason) => write!(f, "{reason}; run with --help for usage"),
            Self::InvalidReview => f.write_str("invalid expected profile JSON"),
            Self::Mismatch => f.write_str("internal error: CLI specification and parser disagree"),
        }
    }
}

impl CliCommand {
    fn from_matches(name: &str, matches: &ArgMatches) -> Result<Self, ParseError> {
        Ok(match name {
            COMMAND_STATUS => match status::parse(matches)? {
                status::ParsedCommand::Local(command) => Self::Status(command),
                status::ParsedCommand::Client { json } => Self::ClientStatus { json },
            },
            COMMAND_STOP => Self::Stop(stop::parse(matches).ok_or(ParseError::Mismatch)?),
            COMMAND_DETECT => Self::Detect(detect::parse(matches).ok_or(ParseError::Mismatch)?),
            shepr_launch::invocation::COMMAND_DRIVE
                if matches.subcommand_name() == Some("master") =>
            {
                Self::MasterDrive
            }
            shepr_launch::invocation::COMMAND_DRIVE => Self::Drive(drive::parse(matches)?),
            COMMAND_MAN => Self::Man(man::parse(matches).ok_or(ParseError::Mismatch)?),
            _ => return Err(ParseError::Mismatch),
        })
    }
}

/// Clap diagnostics can quote an unexpected argument, including a prompt
/// or review. Keep help intact and report only the category for drive.
fn drive_usage_error(kind: clap::error::ErrorKind) -> Option<&'static str> {
    use clap::error::ErrorKind::*;
    Some(match kind {
        DisplayHelp | DisplayVersion | DisplayHelpOnMissingArgumentOrSubcommand => return None,
        MissingRequiredArgument | MissingSubcommand => "missing required drive argument",
        ArgumentConflict => "conflicting drive arguments",
        UnknownArgument | InvalidSubcommand => "unexpected drive argument",
        _ => "invalid drive argument",
    })
}

/// Parses argv and handles usage errors and help. Lost help exits with an error.
pub(crate) fn parse_launch(args: &[String]) -> Result<Launch, i32> {
    if let Some(launch) = root_exit_flags_before_subcommand(args) {
        return Ok(launch);
    }

    match spec::command().try_get_matches_from(args) {
        Ok(matches) => {
            let launch = match matches.subcommand() {
                None => Launch::Tui,
                Some((COMMAND_REMOTE_CLIENT_BRIDGE, bridge)) => {
                    let start = matches::try_value(bridge, option_name_from_flag(FLAG_START))
                        .map_err(|error| {
                            shepr_platform::begin_cli_output();
                            print_notice(&format_args!("error: {error}"));
                            shepr_launch::process_status::ProcessStatus::Usage as i32
                        })?;
                    start.map_or(Launch::ClientBridge, Launch::StartingClientBridge)
                }
                Some((COMMAND_REMOTE_WAIT_FOR_SERVER, _)) => Launch::WaitForServer,
                Some((name, matches)) => match CliCommand::from_matches(name, matches) {
                    Ok(command) => Launch::Cli(Box::new(command)),
                    Err(error) => {
                        shepr_platform::begin_cli_output();
                        print_notice(&format_args!("error: {error}"));
                        return Err(shepr_launch::process_status::ProcessStatus::Usage as i32);
                    }
                },
            };
            if matches::flag(&matches, "help") {
                Ok(Launch::Help)
            } else if matches::flag(&matches, "version") {
                Ok(Launch::Version)
            } else {
                Ok(launch)
            }
        }
        Err(error) => {
            shepr_platform::begin_cli_output();
            if args.get(1).map(String::as_str) == Some(shepr_launch::invocation::COMMAND_DRIVE)
                && let Some(reason) = drive_usage_error(error.kind())
            {
                print_notice(&format_args!(
                    "error: {reason}; run shepr drive --help for usage"
                ));
                return Err(error.exit_code());
            }
            if let Err(print_error) = error.print() {
                print_notice(&format_args!("error: {print_error}"));
                if error.exit_code() == 0 {
                    return Err(shepr_launch::process_status::ProcessStatus::Failed as i32);
                }
            }
            Err(error.exit_code())
        }
    }
}

/// Root help and version flags take precedence over validation of a following
/// subcommand, including required arguments nested below a command group.
fn root_exit_flags_before_subcommand(args: &[String]) -> Option<Launch> {
    let mut help = false;
    let mut version = false;
    let mut has_subcommand = false;

    let specification = spec::command();
    for argument in args.iter().skip(1).map(String::as_str) {
        match argument {
            "-h" | "--help" => help = true,
            "-V" | "--version" => version = true,
            name if specification
                .get_subcommands()
                .any(|command| command.get_name() == name) =>
            {
                has_subcommand = true;
                break;
            }
            _ => break,
        }
    }

    if !has_subcommand {
        return None;
    }
    if help {
        Some(Launch::Help)
    } else if version {
        Some(Launch::Version)
    } else {
        None
    }
}

pub(crate) fn print_help() -> CliResult<()> {
    let help = spec::command().render_help().to_string();
    write_cli_output(format_args!("{help}"))?;
    if !help.ends_with("\n\n") {
        outputln!("")?;
    }
    // Help names both config files for diagnosis without reading them. An
    // unusable config location costs only those lines, not the log paths.
    let paths = match shepr_paths::AppPaths::resolve_with_config() {
        Ok(paths) => {
            if let (Some(client), Some(server)) =
                (paths.client_config_file(), paths.server_config_file())
            {
                outputln!("Client config: {}", client.display())?;
                outputln!("Server config: {}", server.display())?;
            }
            Ok(paths)
        }
        Err(error) => {
            outputln!("Config:        unavailable ({error})")?;
            shepr_paths::AppPaths::resolve()
        }
    };
    match paths {
        Ok(paths) => {
            outputln!(
                "Logs:          {}",
                shepr_platform::logging::help_log_paths_summary(
                    &paths.server_log(),
                    &paths.client_log(),
                    &paths.boot_log_path(),
                )
            )?;
        }
        Err(error) => {
            outputln!("Logs:          unavailable ({error})")?;
        }
    }
    Ok(())
}

/// Runs one parsed CLI command. Launch modes are handled by `main` directly.
pub(crate) fn run(command: &CliCommand) -> CliResult<i32> {
    match command {
        CliCommand::Detect(command) => detect::run_detect_command(command),
        CliCommand::ClientStatus { json } => {
            // This identity report reads only the binaries, never sockets or
            // runtime paths, so it works even where application paths cannot
            // be resolved.
            status::print_client_status(*json)?;
            Ok(0)
        }
        CliCommand::Status(command) => {
            // Only the fleet overview reads client.toml; a local status report
            // must remain usable when the config location is unusable.
            let reads_config = matches!(command, status::Command::Overview { all: true, .. });
            run_with_paths(reads_config, |paths| {
                status::run_status_command(*command, paths)
            })
        }
        CliCommand::Stop(command) => stop::run_stop_command(command),
        CliCommand::MasterDrive => {
            // Local caller only. Reuse public parsing without printing any
            // arguments on errors or allowing a nested receive operation.
            let invalid = || std::io::Error::other("invalid master drive request");
            let (mut args, fleet): (Vec<String>, fleet::Fleet) =
                drive::read_envelope().map_err(|_| invalid())?;
            let show = args.get(1).is_some_and(|verb| verb == "show");
            if show {
                args[1] = "read".into();
            }
            let matches = spec::drive_command()
                .try_get_matches_from(args)
                .map_err(|_| invalid())?;
            let command @ (drive::Command::Call { .. } | drive::Command::ListAll) =
                drive::parse(&matches).map_err(|error| std::io::Error::other(error.to_string()))?
            else {
                return Err(invalid().into());
            };
            drive::run(&command, Some((fleet, show)))
        }
        CliCommand::Drive(command) => drive::run(command, None),
        CliCommand::Man(command) => man::run(command),
    }
}

fn run_with_paths(
    reads_config: bool,
    run: impl FnOnce(&shepr_paths::AppPaths) -> CliResult<i32>,
) -> CliResult<i32> {
    let paths = if reads_config {
        shepr_paths::AppPaths::resolve_with_config().map_err(CliError::from)?
    } else {
        resolve_app_paths()?
    };
    run(&paths)
}

fn resolve_app_paths() -> CliResult<shepr_paths::AppPaths> {
    shepr_paths::AppPaths::resolve().map_err(CliError::from)
}

/// Colour is on only when `stream` (the one the coloured text goes to) is a
/// terminal and `NO_COLOR` is unset or empty (no-color.org: any non-empty
/// value turns colour off).
pub(super) fn color_enabled(stream: &impl IsTerminal) -> CliResult<bool> {
    let no_color = shepr_core::env::read_present(shepr_core::env::EnvVar::NoColor)
        .map_err(std::io::Error::from)?;
    Ok(!no_color && stream.is_terminal())
}

/// Sends one request to the local server and decodes the response envelope
/// through shepr-api's schema: the typed result, or the server's error
/// response as [`CliError::Response`]. Commands match on the result variant
/// they asked for and never probe the JSON.
fn send_request(paths: &shepr_paths::AppPaths, request: &Request) -> CliResult<ResponseResult> {
    let client = ApiClient::local(paths);
    let boot = ensure_server_build_matches(paths, &client)?;
    client
        .request(&request.clone().observed(boot))
        .map(|success| success.result)
        .map_err(|err| map_server_not_running_or_io(paths, err, &client))
}

/// The failure for a successful response whose result is not the variant the
/// command asked for.
fn unexpected_result(result: &ResponseResult) -> CliError {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("unexpected api result: {}", result.kind()),
    )
    .into()
}

fn ensure_server_build_matches(
    paths: &shepr_paths::AppPaths,
    client: &ApiClient,
) -> CliResult<shepr_protocol::BootId> {
    let pong = client
        .ping()
        .map_err(|err| map_server_not_running_or_io(paths, err, client))?;
    if pong.build_id.is_this_build() {
        return Ok(pong.boot_id);
    }
    Err(CliError::Message(
        shepr_launch::guidance::cli_build_mismatch(paths.server_address(), pong.build_id),
    ))
}

/// Classify a socket failure before it reaches the CLI printer.
fn map_server_not_running_or_io(
    paths: &shepr_paths::AppPaths,
    err: ApiClientError,
    client: &ApiClient,
) -> CliError {
    if let ApiClientError::Io(original) = &err {
        match shepr_platform::ipc::socket_is_live(&client.socket_path()).map(|live| !live) {
            Ok(true) => {
                let attach_command = shepr_launch::guidance::attach_command(paths.server_address());
                let message = shepr_launch::guidance::server_not_running(
                    paths.server_address(),
                    paths.runtime_dir(),
                    &attach_command,
                );
                return CliError::Message(message);
            }
            Ok(false) => {}
            Err(probe_error) => {
                return std::io::Error::new(
                    probe_error.kind(),
                    format!("server request at {} failed ({original}); could not determine socket liveness: {probe_error}", client.socket_path().display()),
                ).into();
            }
        }
    }
    match err {
        ApiClientError::ErrorResponse(response) => CliError::Response(response),
        ApiClientError::Io(err) => err.into(),
        err @ (ApiClientError::Json(_) | ApiClientError::EmptyResponse) => {
            std::io::Error::new(std::io::ErrorKind::InvalidData, err).into()
        }
        err @ ApiClientError::UnexpectedResult(_) => std::io::Error::other(err).into(),
    }
}

/// Outside tests, nothing captures CLI output.
#[cfg(not(test))]
mod output_capture {
    pub(super) fn write(_arguments: std::fmt::Arguments<'_>) -> bool {
        false
    }
}

/// Test capture of CLI output, per thread, so tests assert on what a command
/// prints instead of writing it into the test run's stdout.
#[cfg(test)]
mod output_capture {
    use std::cell::RefCell;
    use std::io::Write as _;
    use std::rc::Rc;

    type Buffer = Rc<RefCell<Vec<u8>>>;

    std::thread_local! {
        static BUFFER: RefCell<Option<Buffer>> = const { RefCell::new(None) };
    }

    pub(super) fn write(arguments: std::fmt::Arguments<'_>) -> bool {
        let Some(buffer) = BUFFER.with(|slot| slot.borrow().as_ref().map(Rc::clone)) else {
            return false;
        };
        buffer
            .borrow_mut()
            .write_fmt(arguments)
            .expect("write captured CLI output");
        true
    }

    /// Runs `run` with this thread's CLI output captured, and returns what it
    /// printed.
    pub(super) fn capture<T>(run: impl FnOnce() -> T) -> (T, Vec<u8>) {
        struct Restore(Option<Buffer>);

        impl Drop for Restore {
            fn drop(&mut self) {
                BUFFER.with(|slot| *slot.borrow_mut() = self.0.take());
            }
        }

        let buffer = Rc::new(RefCell::new(Vec::new()));
        let restore = BUFFER.with(|slot| Restore(slot.replace(Some(Rc::clone(&buffer)))));
        let result = run();
        drop(restore);
        let output = buffer.borrow().clone();
        (result, output)
    }
}

#[cfg(test)]
mod tests {
    use super::{CliCommand, CliError, Launch};
    use shepr_core::env::EnvVar;
    use shepr_test_fixtures::*;

    #[test]
    fn output_propagates_write_and_flush_failures() {
        use std::io::{self, ErrorKind, Write};

        struct FailingWriter {
            fail_write: bool,
        }

        impl Write for FailingWriter {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                if self.fail_write {
                    return Err(ErrorKind::BrokenPipe.into());
                }
                Ok(bytes.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                Err(ErrorKind::Other.into())
            }
        }

        for (fail_write, expected) in [(true, ErrorKind::BrokenPipe), (false, ErrorKind::Other)] {
            let error = super::write_output(FailingWriter { fail_write }, format_args!("report"))
                .expect_err("lost output");
            assert_eq!(error.kind(), expected);
        }
    }

    pub(super) fn parse(args: &[&str]) -> Launch {
        let mut argv = vec!["shepr".to_string()];
        argv.extend(args.iter().map(ToString::to_string));
        match super::parse_launch(&argv) {
            Ok(invocation) => invocation,
            Err(code) => panic!("{args:?} should parse (exit {code})"),
        }
    }

    fn parse_error(args: &[&str]) -> clap::Error {
        let mut argv = vec!["shepr".to_string()];
        argv.extend(args.iter().map(ToString::to_string));
        match super::spec::command().try_get_matches_from(&argv) {
            Ok(_) => panic!("invalid arguments accepted"),
            Err(error) => error,
        }
    }

    #[test]
    fn drive_usage_omits_unexpected_values_and_preserves_help() {
        let error = parse_error(&["drive", "start", "--agent=private-value", "m", "p", "text"]);
        assert_eq!(
            super::drive_usage_error(error.kind()),
            Some("invalid drive argument")
        );
        let help = parse_error(&["drive", "start", "--help"]);
        assert_eq!(super::drive_usage_error(help.kind()), None);
    }

    #[test]
    fn every_cli_spec_root_has_typed_parser() {
        let samples: [(&str, &[&str]); 5] = [
            ("drive", &["drive", "list"]),
            ("status", &["status"]),
            ("stop", &["stop"]),
            ("detect", &["detect", "capture", "w1:p1"]),
            ("man", &["man"]),
        ];
        let launch_only = ["remote-client-bridge", "remote-wait-for-server"];
        let spec = super::spec::command();
        let mut spec_groups = spec
            .get_subcommands()
            .map(clap::Command::get_name)
            .filter(|name| !launch_only.contains(name))
            .collect::<Vec<_>>();
        let mut sampled_groups = samples.iter().map(|(name, _)| *name).collect::<Vec<_>>();
        spec_groups.sort_unstable();
        sampled_groups.sort_unstable();
        assert_eq!(spec_groups, sampled_groups);

        for (_, args) in samples {
            let launch = parse(args);
            assert!(
                matches!(launch, Launch::Cli(_)),
                "{args:?} should produce a typed CLI command"
            );
        }
    }

    /// The matches for `shepr <group>` in a command invocation.
    pub(super) fn group_matches(args: &[&str]) -> clap::ArgMatches {
        let mut argv = vec!["shepr".to_string()];
        argv.extend(args.iter().map(ToString::to_string));
        let matches = super::spec::command()
            .try_get_matches_from(argv)
            .unwrap_or_else(|error| panic!("{args:?} should parse: {error}"));
        let Some((_, group)) = matches.subcommand() else {
            panic!("{args:?} is not a CLI command");
        };
        group.clone()
    }

    /// The sub-matches of `shepr <group> <command> ...`.
    pub(super) fn command_matches(args: &[&str]) -> clap::ArgMatches {
        let group = group_matches(args);
        let Some((_, command)) = group.subcommand() else {
            panic!("{args:?} has no subcommand");
        };
        command.clone()
    }

    /// A bare `stop` is unconditional; the hidden `--expect-boot` makes it
    /// conditional on the named boot.
    #[test]
    fn stop_parses_the_expected_boot() {
        let expect_boot = shepr_launch::invocation::FLAG_EXPECT_BOOT;
        for (args, expected) in [
            (&["stop", expect_boot, "4242-17"][..], Some("4242-17")),
            (&["stop"][..], None),
        ] {
            let launch = parse(args);
            let Launch::Cli(command) = launch else {
                panic!("{args:?} should be a typed CLI command");
            };
            assert!(
                matches!(
                    &*command,
                    CliCommand::Stop(super::stop::Command::Local { expected_boot })
                        if expected_boot.as_deref() == expected
                ),
                "{args:?}"
            );
        }
    }

    /// `--all` reaches every configured machine; it never combines with the
    /// conditional stop shepr runs over SSH.
    #[test]
    fn all_parses_on_status_and_stop() {
        let Launch::Cli(command) = parse(&["status", "--all"]) else {
            panic!("status --all is a CLI command");
        };
        assert!(matches!(
            *command,
            CliCommand::Status(super::status::Command::Overview {
                json: false,
                all: true
            })
        ));
        let Launch::Cli(command) = parse(&["stop", "--all"]) else {
            panic!("stop --all is a CLI command");
        };
        assert!(matches!(
            *command,
            CliCommand::Stop(super::stop::Command::All)
        ));
        let expect_boot = shepr_launch::invocation::FLAG_EXPECT_BOOT;
        assert_eq!(
            parse_error(&["stop", "--all", expect_boot, "4242-17"]).exit_code(),
            2
        );
    }

    #[test]
    fn status_all_scope_refusals_name_the_conflicting_subcommand() {
        for (scope, expected) in [
            (
                "server",
                "status --all cannot be combined with the 'server' subcommand; run with --help for usage",
            ),
            (
                "client",
                "status --all cannot be combined with the 'client' subcommand; run with --help for usage",
            ),
        ] {
            let matches = super::spec::command()
                .try_get_matches_from(["shepr", "status", "--all", scope])
                .expect("clap passes the combination to the typed parser");
            let (_, status_matches) = matches.subcommand().expect("status command");

            let Err(error) = super::CliCommand::from_matches("status", status_matches) else {
                panic!("scope conflict accepted");
            };
            assert_eq!(error.to_string(), expected);
        }
    }

    #[test]
    fn equals_form_works_for_every_value_option() {
        let explain =
            command_matches(&["detect", "explain", "--file=screen.txt", "--agent=claude"]);
        assert_eq!(
            super::matches::try_string(&explain, "file")
                .expect("test argument is a string")
                .as_deref(),
            Some("screen.txt")
        );
        assert_eq!(
            super::matches::try_string(&explain, "agent")
                .expect("test argument is a string")
                .as_deref(),
            Some("claude")
        );
    }

    #[test]
    fn hidden_launch_modes_are_typed() {
        assert!(matches!(
            parse(&["remote-client-bridge"]),
            Launch::ClientBridge
        ));
        assert!(matches!(
            parse(&["remote-client-bridge", "--start", "0123456789abcdef"]),
            Launch::StartingClientBridge(caller) if caller.to_string() == "0123456789abcdef"
        ));
        assert!(matches!(
            parse(&["remote-wait-for-server"]),
            Launch::WaitForServer
        ));
        assert_eq!(parse_error(&["client"]).exit_code(), 2);
        assert!(matches!(parse(&[]), Launch::Tui));
    }

    #[test]
    fn client_status_does_not_require_runtime_paths() {
        let env = crate::test_support::IsolatedEnv::new();
        env.remove(shepr_core::env::EnvVar::XdgRuntimeDir.name());
        let launch = parse(&["status", "client", "--json"]);
        let Launch::Cli(command) = launch else {
            panic!("status client should be a CLI command");
        };
        let (result, output) = super::output_capture::capture(|| super::run(&command));
        assert_eq!(result.expect("client status needs no paths"), 0);
        let output: serde_json::Value =
            serde_json::from_slice(&output).expect("client status writes JSON");
        assert_eq!(output["build_id"].as_str(), Some(shepr_protocol::BUILD_ID));
    }

    #[test]
    fn unknown_commands_flags_and_arguments_are_rejected() {
        for args in [
            &["frobnicate"][..],
            &["--bogus"],
            &["--bogus", "stop"],
            &["stop", "now"],
            &["stop", "--bogus"],
            &["status", "--bogus"],
        ] {
            assert_eq!(parse_error(args).exit_code(), 2, "{args:?}");
        }
    }

    #[test]
    fn a_failed_liveness_probe_is_reported_with_the_request_error() {
        use shepr_api::client::{ApiClient, ApiClientError};

        let scratch = crate::test_support::ScratchDir::new("cli-probe-error");
        let paths = shepr_paths::AppPaths::test_at(scratch.socket_root());
        std::fs::create_dir_all(paths.runtime_dir()).expect("runtime directory");
        let client = ApiClient::local(&paths);
        let socket = client.socket_path();
        std::os::unix::fs::symlink(&socket, &socket).expect("symlink loop");
        let mapped = super::map_server_not_running_or_io(
            &paths,
            ApiClientError::Io(std::io::Error::other("original request failure")),
            &client,
        );
        let message = mapped.to_string();
        assert!(message.contains("original request failure"));
        assert!(message.contains("could not determine socket liveness"));
        assert!(message.contains(&socket.display().to_string()));
    }

    #[test]
    fn maps_dead_server_connect_failure_to_friendly_error() {
        use shepr_api::client::{ApiClient, ApiClientError};

        let scratch = crate::test_support::ScratchDir::new("cli-socket-error");
        let paths = shepr_paths::AppPaths::test_at(scratch.socket_root());
        let client = ApiClient::local(&paths);
        let socket = client.socket_path().display().to_string();

        // Classification carries the response to the final CLI printer.
        let mapped = super::map_server_not_running_or_io(
            &paths,
            ApiClientError::Io(std::io::Error::from(std::io::ErrorKind::NotFound)),
            &client,
        );

        let CliError::Message(message) = &mapped else {
            panic!("dead-server connect failure should carry a human message");
        };
        assert!(message.contains(&socket));
    }

    #[test]
    fn classifier_ignores_unrelated_io_kinds() {
        use shepr_api::client::{ApiClient, ApiClientError};

        let scratch = crate::test_support::ScratchDir::new("cli-socket-classifier");
        let paths = shepr_paths::AppPaths::test_at(scratch.socket_root());
        std::fs::create_dir_all(paths.runtime_dir()).expect("create test runtime directory");
        let client = ApiClient::local(&paths);
        let _listener = shepr_platform::ipc::bind_local_listener(&client.socket_path())
            .expect("bind test server socket");
        let mapped = super::map_server_not_running_or_io(
            &paths,
            ApiClientError::Io(std::io::Error::from(std::io::ErrorKind::TimedOut)),
            &client,
        );
        assert!(matches!(mapped, CliError::Io(_)));
    }

    #[test]
    fn local_cli_commands_ignore_an_unusable_config_directory() {
        let env = crate::test_support::IsolatedEnv::new();
        env.set(EnvVar::XdgConfigHome, "relative/config");

        let stop = CliCommand::Stop(super::stop::Command::Local {
            expected_boot: None,
        });
        let stop_result = super::run(&stop);
        assert!(
            matches!(&stop_result, Err(CliError::ServerStop(_))),
            "stop should reach its socket check, not fail on XDG_CONFIG_HOME: {stop_result:?}"
        );

        let status = CliCommand::Status(super::status::Command::Server { json: true });
        assert_eq!(
            super::run(&status).expect("status should not read config"),
            0
        );
    }

    #[test]
    fn fleet_cli_commands_still_validate_the_config_directory() {
        let env = crate::test_support::IsolatedEnv::new();
        env.set(EnvVar::XdgConfigHome, "relative/config");

        let status = CliCommand::Status(super::status::Command::Overview {
            json: true,
            all: true,
        });
        assert!(
            matches!(super::run(&status), Err(CliError::Paths(_))),
            "status --all must reject an unusable config directory"
        );

        let stop = CliCommand::Stop(super::stop::Command::All);
        assert!(
            matches!(super::run(&stop), Err(CliError::Paths(_))),
            "stop --all must reject an unusable config directory"
        );
    }
}
