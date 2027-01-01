use std::io::Write;

use shepr_launch::invocation::{FLAG_ALL, FLAG_EXPECT_BOOT, option_name_from_flag};
use shepr_launch::restart::StopOutcome;
use shepr_launch::stop::ServerStopError;

/// `shepr stop`: stops the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Command {
    /// With `expected_boot` (the hidden `--expect-boot`, which shepr passes
    /// over SSH) only the server of that boot is stopped.
    Local {
        expected_boot: Option<shepr_protocol::BootId>,
    },
    /// Every configured machine's server too.
    All,
}

pub(super) fn parse(matches: &clap::ArgMatches) -> Option<Command> {
    let expected_boot = super::matches::try_value::<shepr_protocol::BootId>(
        matches,
        option_name_from_flag(FLAG_EXPECT_BOOT),
    )
    .ok()?;
    let all = super::matches::try_flag(matches, option_name_from_flag(FLAG_ALL)).ok()?;
    match (all, expected_boot) {
        (true, None) => Some(Command::All),
        (false, expected_boot) => Some(Command::Local { expected_boot }),
        (true, Some(_)) => None,
    }
}

/// Skips the per-command build check: the build-mismatch error tells the user
/// to stop the server, so this must be able to stop a server of another build,
/// and it does so without further ceremony. Stopping ends every live pane in the
/// server, which the operator asked for by running it. With no server running
/// it exits with `ServerStopExit::NoServer`, and a refused conditional stop
/// with `ServerStopExit::BootMismatch` (see `CliError::exit_code`).
pub(super) fn run_stop_command(command: &Command) -> super::CliResult<i32> {
    let Command::Local { expected_boot } = command else {
        // The local leg would end this pane's shell, and this command with it,
        // before the local row and the exit status are written. The rule is the
        // one that refuses the TUI in a pane of a server of its own profile.
        let Some(paths) = shepr_paths::AppPaths::resolve_for_client()? else {
            return Err(super::CliError::Message(
                "stop --all cannot run from a pane of this server because stopping it closes the command; \
                 run it from another terminal"
                    .to_owned(),
            ));
        };
        return stop_everywhere(&paths);
    };
    let paths = super::resolve_app_paths()?;
    let (result, notice) = with_notice(&paths, std::io::stderr().lock(), || {
        shepr_launch::stop::stop_active_server(&paths, expected_boot.as_ref())
    });
    result.map_err(super::CliError::ServerStop)?;
    notice?;
    Ok(0)
}

fn running_deploy(master: &std::path::Path) -> std::io::Result<bool> {
    let files = match std::fs::read_dir(master) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        result => result?,
    };
    let mut result = Ok(false);
    for entry in files {
        match entry {
            Ok(file) if file.path().extension().is_some_and(|ext| ext == "running") => {
                match shepr_paths::deploy_running(&file.path()) {
                    Ok(true) => return Ok(true),
                    Ok(false) => {}
                    Err(error) => result = Err(error),
                }
            }
            Err(error) => result = Err(error),
            Ok(_) => {}
        }
    }
    result
}

fn with_notice<T>(
    paths: &shepr_paths::AppPaths,
    mut output: impl Write,
    stop: impl FnOnce() -> T,
) -> (T, super::CliResult<()>) {
    let notice = match running_deploy(&paths.data_dir().join("master")) {
        Ok(false) => Ok(()),
        Ok(true) => writeln!(
            output,
            "A running deploy will continue after shepr stops. Reopen Master to check its result."
        ),
        Err(error) => writeln!(
            output,
            "Could not determine whether a deploy is running: {error}. A running deploy continues after shepr stops."
        ),
    };
    drop(output);
    (stop(), notice.map_err(super::CliError::Io))
}

/// How one host came out of `stop --all`.
#[derive(Debug)]
enum HostStop {
    Done(StopOutcome),
    Failed(String),
}

impl HostStop {
    fn label(&self) -> String {
        match self {
            Self::Done(StopOutcome::Stopped) => "stopped".to_owned(),
            Self::Done(StopOutcome::NoServer) => "not running".to_owned(),
            Self::Done(StopOutcome::BootChanged) => {
                "replaced by another server while stopping; that one was left running".to_owned()
            }
            Self::Failed(reason) => reason.clone(),
        }
    }

    /// Whether stopping this host completed without an outstanding problem.
    fn completed_cleanly(&self) -> bool {
        matches!(
            self,
            Self::Done(StopOutcome::Stopped | StopOutcome::NoServer)
        )
    }
}

/// `stop --all`: every configured machine's server, all at once, then this
/// host's. Remote results are flushed before stopping the local server because
/// that stop can close the pane running this command. Each remote stop names
/// the boot its status reported, so a server that replaced it is left running.
/// The local result follows if this process survives its server's shutdown.
/// Exits 0 only when every stop completed cleanly with no server left.
fn stop_everywhere(paths: &shepr_paths::AppPaths) -> super::CliResult<i32> {
    let fleet = super::fleet::load(paths)?;
    let remote = shepr_remote::fleet::on_every_machine(&fleet.machines, |machine| {
        match shepr_remote::fleet::stop_machine(paths, machine) {
            Ok((outcome, notice)) => (HostStop::Done(outcome), notice),
            Err(error) => (HostStop::Failed(super::fleet::failure_label(&error)), None),
        }
    });

    let local_label = super::fleet::local_row_label(&fleet);
    let label_width = fleet
        .machines
        .iter()
        .map(|machine| machine.label.as_str().chars().count())
        .chain(std::iter::once(local_label.chars().count()))
        .max()
        .unwrap_or(0);
    let remote_rows = fleet
        .machines
        .iter()
        .zip(&remote)
        .map(|(machine, (stop, _))| (machine.label.to_string(), stop.label()))
        .collect::<Vec<_>>();
    // A stdout that cannot take the rows does not cancel the local stop the
    // operator asked for; the write error is returned once it has run.
    let remote_written = write_rows(&super::fleet::render_rows_with_width(
        &remote_rows,
        label_width,
    ));

    let remote_notices =
        fleet
            .machines
            .iter()
            .zip(&remote)
            .try_for_each(|(machine, (_, notice))| {
                if let Some(notice) = notice {
                    write_notice(std::io::stderr().lock(), machine.label.as_str(), notice)?;
                }
                Ok::<_, std::io::Error>(())
            });
    let (local, notice) = with_notice(paths, std::io::stderr().lock(), || local_stop(paths));
    remote_written?;
    let local_row = [(local_label, local.label())];
    write_rows(&super::fleet::render_rows_with_width(
        &local_row,
        label_width,
    ))?;

    let clean = remote
        .iter()
        .map(|(stop, _)| stop)
        .chain(std::iter::once(&local))
        .all(HostStop::completed_cleanly);
    if clean {
        remote_notices.map_err(super::CliError::Io)?;
        notice?;
    }
    Ok(i32::from(!clean))
}

fn write_notice(
    mut output: impl Write,
    label: &str,
    notice: &shepr_launch::RemoteText,
) -> std::io::Result<()> {
    for line in notice.to_string().lines() {
        writeln!(output, "{label}: {line}")?;
    }
    Ok(())
}

fn write_rows(rows: &str) -> super::CliResult<()> {
    let stdout = std::io::stdout();
    let mut stdout = stdout.lock();
    stdout
        .write_all(rows.as_bytes())
        .map_err(super::CliError::Io)?;
    stdout.flush().map_err(super::CliError::Io)
}

fn local_stop(paths: &shepr_paths::AppPaths) -> HostStop {
    match ServerStopError::outcome(shepr_launch::stop::stop_active_server(paths, None)) {
        Ok(outcome) => HostStop::Done(outcome),
        Err(error) => local_stop_error(error),
    }
}

fn local_stop_error(error: ServerStopError) -> HostStop {
    match error {
        ServerStopError::FinalSaveFailed {
            message,
            stop_error: None,
        } => HostStop::Failed(format!("stopped; final save failed: {message}")),
        ServerStopError::FinalSaveUnreported {
            message,
            stop_error: None,
        } => HostStop::Failed(format!("stopped; final save unconfirmed: {message}")),
        error => HostStop::Failed(format!("stop failed: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_test_fixtures::*;

    #[test]
    fn every_remote_notice_line_names_its_machine() {
        let mut output = Vec::new();
        let notice = shepr_launch::RemoteText::from_untrusted("first\nsecond");
        write_notice(&mut output, "gpu", &notice).expect("write notice");
        assert_eq!(output, b"gpu: first\ngpu: second\n");
    }

    #[test]
    fn uncertain_deploy_and_broken_warning_still_run_stop() {
        let scratch = crate::test_support::ScratchDir::new("stop-notice");
        let paths = shepr_paths::AppPaths::test_at(scratch.socket_root());
        let master = paths.data_dir().join("master");
        assert!(!running_deploy(&master).expect("missing directory"));
        std::fs::create_dir_all(&master).expect("master");
        std::os::unix::fs::symlink("missing", master.join("deploy-test.running")).expect("link");
        assert!(running_deploy(&master).is_err());
        let mut warning = Vec::new();
        let (result, written) = with_notice(&paths, &mut warning, || 7);
        assert_eq!(result, 7);
        written.expect("warning");
        let warning = String::from_utf8(warning).expect("UTF-8");
        assert!(warning.contains("Could not determine"), "{warning}");
        let broken: &mut [u8] = &mut [];
        let (result, warning) = with_notice(&paths, broken, || 7);
        assert_eq!(result, 7);
        assert!(warning.is_err());
    }

    #[test]
    fn stop_all_is_refused_in_a_pane_of_its_own_profile() {
        let env = crate::test_support::IsolatedEnv::new();
        env.set(
            shepr_core::env::EnvVar::SheprEnv,
            shepr_core::env::SHEPR_ENV_IN_PANE,
        );
        env.set(
            shepr_core::env::EnvVar::SheprBuildProfile,
            shepr_paths::BuildProfile::current().marker(),
        );
        assert!(matches!(
            run_stop_command(&Command::All),
            Err(super::super::CliError::Message(message)) if message.contains("stop --all")
        ));
    }

    #[test]
    fn stop_all_checks_pane_markers_before_resolving_fleet_config() {
        use shepr_core::env::EnvVar;
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let env = crate::test_support::IsolatedEnv::new();
        env.set(EnvVar::XdgConfigHome, "relative");
        for value in [
            OsStr::new(" 1"),
            OsStr::from_bytes(&[0xff]),
            OsStr::new("0"),
        ] {
            env.set(EnvVar::SheprEnv, value);
            assert!(matches!(
                run_stop_command(&Command::All),
                Err(super::super::CliError::Paths(error))
                    if error.messages().iter().any(|line| line.contains("SHEPR_ENV"))
            ));
        }
    }

    #[test]
    fn stop_all_reaches_config_in_a_foreign_pane() {
        use shepr_core::env::{EnvVar, SHEPR_ENV_IN_PANE};
        use shepr_paths::BuildProfile;

        let env = crate::test_support::IsolatedEnv::new();
        let other = match BuildProfile::current() {
            BuildProfile::Dev => BuildProfile::Release,
            BuildProfile::Release => BuildProfile::Dev,
        };
        env.set(EnvVar::SheprEnv, SHEPR_ENV_IN_PANE);
        env.set(EnvVar::SheprBuildProfile, other.marker());
        env.set(EnvVar::SheprSocketPath, "relative");
        env.set(EnvVar::XdgConfigHome, "relative");
        assert!(matches!(
            run_stop_command(&Command::All),
            Err(super::super::CliError::Paths(error))
                if error.messages().iter().any(|line| line.contains("XDG_CONFIG_HOME"))
        ));
    }

    #[test]
    fn only_hosts_left_without_a_server_count_as_done() {
        assert!(HostStop::Done(StopOutcome::Stopped).completed_cleanly());
        assert!(HostStop::Done(StopOutcome::NoServer).completed_cleanly());
        assert!(!HostStop::Done(StopOutcome::BootChanged).completed_cleanly());
        assert!(!HostStop::Failed("unreachable: timed out".into()).completed_cleanly());
        assert_eq!(HostStop::Done(StopOutcome::NoServer).label(), "not running");
    }

    #[test]
    fn a_failed_final_save_reports_that_the_local_server_stopped() {
        let stop = local_stop_error(ServerStopError::FinalSaveFailed {
            message: "disk full".into(),
            stop_error: None,
        });

        assert_eq!(stop.label(), "stopped; final save failed: disk full");
        assert!(!stop.completed_cleanly());
    }

    #[test]
    fn an_unconfirmed_stop_after_a_failed_save_is_still_reported_as_failed() {
        let stop = local_stop_error(ServerStopError::FinalSaveFailed {
            message: "disk full".into(),
            stop_error: Some(Box::new(ServerStopError::Protocol(
                "still answering".into(),
            ))),
        });

        assert!(stop.label().starts_with("stop failed: "));
        assert!(!stop.completed_cleanly());
    }
}
