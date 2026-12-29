//! The startup restart offer for a running local server of another build:
//! observe it, ask for consent, stop exactly the instance observed, and offer
//! again a bounded number of times when the stop meets a new occupant. The
//! caller supplies the observation, the question and the stop. A configured
//! machine's server of another build is offered no restart at startup; the
//! client's Restart entry for it stops it by the same conditional stop.

use crate::limits::MAX_RESTART_OFFERS;
use crate::local_server::LaunchError;
use crate::stop::ServerStopError;

/// How a conditional stop ended when it did not fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopOutcome {
    /// The observed instance stopped answering and no replacement was found.
    Stopped,
    /// No server was present when the stop request ran.
    NoServer,
    /// A different boot answered while stopping the instance that had been observed.
    BootChanged,
}

/// How one offer to restart a server of another build ended.
#[derive(Debug)]
pub enum RestartResult {
    /// No server of another build was found.
    NotNeeded,
    /// The initial probe or a probe after a boot change failed.
    ObservationFailed(LaunchError),
    /// There was no terminal to ask on, so the server was left running.
    NoTerminal,
    /// The operator kept the server running.
    Declined,
    /// The observed server was stopped; the caller can start a replacement.
    Stopped,
    /// No server was present when its conditional stop ran.
    NoServer,
    /// A different boot answered the stop or appeared while the observed
    /// instance was shutting down; it was not stopped as part of this offer.
    OccupantChanged,
    /// The stop failed: either the server may still be running, or it stopped
    /// but reported a failed final session save. The failure is kept until
    /// the operator notice is rendered.
    Failed(ServerStopError),
}

impl RestartResult {
    /// Offers to restart the different-build server found by `observe`.
    /// After a changed boot identity, the server is observed again and another
    /// offer is made only while the new observation still needs a restart, at
    /// most [`MAX_RESTART_OFFERS`] times in all.
    ///
    /// `decide` is absent when there is no terminal on which to ask. `observe`
    /// returns `Ok(None)` for absence; a present server that
    /// `restartable` rejects is a replacement that does not need this offer.
    pub fn offer<S>(
        decide: Option<&mut dyn FnMut(&S) -> RestartDecision>,
        mut observe: impl FnMut() -> Result<Option<S>, LaunchError>,
        mut restartable: impl FnMut(&S) -> bool,
        mut stop: impl FnMut(&S) -> Result<StopOutcome, ServerStopError>,
    ) -> Self {
        let mut server = match observe() {
            Ok(Some(server)) if restartable(&server) => server,
            Ok(_) => return Self::NotNeeded,
            Err(error) => return Self::ObservationFailed(error),
        };
        let Some(decide) = decide else {
            return Self::NoTerminal;
        };

        for offer in 1..=MAX_RESTART_OFFERS {
            if decide(&server) == RestartDecision::Keep {
                return Self::Declined;
            }
            match stop(&server) {
                Ok(StopOutcome::Stopped) => return Self::Stopped,
                Ok(StopOutcome::NoServer) => return Self::NoServer,
                Err(error) => return Self::Failed(error),
                Ok(StopOutcome::BootChanged) => {
                    let next = match observe() {
                        Ok(Some(next)) => next,
                        Ok(None) => return Self::NoServer,
                        Err(error) => return Self::ObservationFailed(error),
                    };
                    if !restartable(&next) || offer == MAX_RESTART_OFFERS {
                        return Self::OccupantChanged;
                    }
                    server = next;
                }
            }
        }
        Self::OccupantChanged
    }
}

/// The answer to one restart offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartDecision {
    Restart,
    Keep,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_observation_before_or_after_a_boot_change_preserves_the_error() {
        for initial in [None, Some(1)] {
            let mut first = initial;
            let mut stops = 0;
            let result = RestartResult::offer(
                Some(&mut |_: &i32| RestartDecision::Restart),
                || {
                    first
                        .take()
                        .map(Some)
                        .ok_or_else(|| LaunchError::Io(std::io::ErrorKind::TimedOut.into()))
                },
                |_| true,
                |_| {
                    stops += 1;
                    Ok(StopOutcome::BootChanged)
                },
            );
            assert_eq!(stops, usize::from(initial.is_some()));
            assert!(matches!(
                result,
                RestartResult::ObservationFailed(error) if error.kind() == std::io::ErrorKind::TimedOut
            ));
        }
    }
}
