use crate::endpoint::EndpointSupervisors;
use crate::errors::{ClientExit, ClientRunError};
use crate::launch::run_launched_client;

/// Runs the thin client and enters the main event loop, with fresh connectors
/// for the configured machines: no startup preflight ran before this launch.
///
/// Returns the lines the binary prints once the host terminal is restored; a
/// failed run is a [`ClientRunError`], after which the binary exits nonzero.
pub fn run_client(
    config: &shepr_config::ValidatedClientConfig,
    paths: &shepr_paths::AppPaths,
) -> Result<ClientExit, ClientRunError> {
    let connectors = EndpointSupervisors::fresh_connectors(paths, config.machines());
    run_launched_client(config, paths, connectors)
}

/// Runs the thin client with the connectors startup preflight handed over, one
/// per configured machine, so the transport and remote executable preflight
/// verified are reused instead of resolved again. The preflight must already
/// have run: the client takes the terminal and connects with `BatchMode`.
pub fn run_client_with_connectors(
    config: &shepr_config::ValidatedClientConfig,
    paths: &shepr_paths::AppPaths,
    connectors: Vec<shepr_remote::MachineSshConnector>,
) -> Result<ClientExit, ClientRunError> {
    run_launched_client(config, paths, connectors)
}

/// Run after any startup prompts and before attaching. Returns the operator
/// notice for the host to present. A failed Local launch is fatal only when
/// no machines will be supervised. Pass an empty slice for a local window.
pub fn ensure_local(
    paths: &shepr_paths::AppPaths,
    machines: &[shepr_config::MachineConfig],
) -> Result<Option<String>, shepr_launch::local_server::LaunchError> {
    let socket_path = paths.server_address().socket().to_path_buf();
    shepr_platform::structured_log!(INFO, event = launch.attach, outcome = Started, path = %socket_path.display(), "auto-detect launch starting");

    use shepr_launch::local_server::{BuildCheck, SERVER_READY_TIMEOUT, ensure_running};
    match ensure_running(paths, SERVER_READY_TIMEOUT, BuildCheck::BeforeAttach) {
        Ok(ready) => Ok(ready.boot_notice),
        Err(error)
            if crate::endpoint::LocalFailurePolicy::for_machines(machines).reconnects_local() =>
        {
            Ok(Some(local_startup_notice(&error)))
        }
        Err(error) => Err(error),
    }
}

/// What the operator is told when the local server fails to start or is
/// refused while configured machines keep the client running.
fn local_startup_notice(error: &shepr_launch::local_server::LaunchError) -> String {
    shepr_launch::guidance::local_startup_notice(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The user-facing notice preserves every line of the startup refusal.
    #[test]
    fn the_local_startup_notice_preserves_the_full_refusal() {
        let error = shepr_launch::local_server::LaunchError::DifferentBuild {
            message: concat!(
                "the running server refused this build. ",
                "Stopping it also exits its pane processes; run `shepr stop`, then `shepr`."
            )
            .to_owned(),
        };
        let notice = local_startup_notice(&error);
        assert_eq!(
            notice,
            concat!(
                "shepr: the local server is unavailable; configured machines stay available.\n",
                "the running server refused this build. Stopping it also exits its pane processes; ",
                "run `shepr stop`, then `shepr`."
            )
        );
    }
}
