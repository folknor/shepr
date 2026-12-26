//! Launch flow for `shepr` with no subcommand: check the terminal and remote
//! connector admission, run the startup preflight, then attach to the local
//! server, starting it as a detached daemon first when none is listening.

use std::io;

use crate::cli::{self, CliError, CliResult};
use crate::{ProcessExit, init_client_logging, preflight};

/// Runs the TUI launch for a resolved client configuration.
pub(crate) fn launch(
    loaded_config: &shepr_config::ValidatedClientConfig,
    paths: &shepr_paths::AppPaths,
) -> CliResult<ProcessExit> {
    ensure_terminal_geometry().map_err(CliError::Terminal)?;

    // Admission constructs and immediately drops a connector for each
    // machine; setup failures can log during construction. Give those warnings
    // a destination before the disposable connectors are created.
    init_client_logging(paths)?;
    shepr_client::check_connector_admission(loaded_config, paths)
        .map_err(|error| CliError::Client(error.into()))?;
    // Prompts and restart offers must run before the client takes the
    // terminal: it connects to machines with BatchMode and cannot answer one.
    let connectors = preflight::run(loaded_config, paths);
    if let Some(notice) =
        shepr_client::ensure_local(paths, loaded_config.machines()).map_err(CliError::Launch)?
    {
        cli::print_notice(&notice);
    }
    let client = shepr_client::run_client_with_connectors(loaded_config, paths, connectors);
    cli::finish_client(
        client,
        paths.server_address(),
        !loaded_config.machines().is_empty(),
    )
    .map(ProcessExit::from_cli_code)
}

/// Rejects a TUI launch with no usable terminal geometry before preflight can
/// authenticate machines or offer to restart a server.
fn ensure_terminal_geometry() -> io::Result<()> {
    shepr_platform::terminal_grid_size()
        .map(|_| ())
        .map_err(|err| {
            io::Error::new(
                err.kind(),
                shepr_launch::guidance::terminal_geometry_failure(&err),
            )
        })
}
