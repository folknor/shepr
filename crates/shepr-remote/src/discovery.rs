use crate::process::CommandOutput as Output;
use std::io;

use shepr_launch::EndpointFailure;
use shepr_launch::invocation::PROGRAM_NAME as REMOTE_INSTALL_NAME;

use crate::failure::{
    RemoteExit, SshExit, failure_evidence, remote_candidate_mismatch_error,
    remote_compatibility_error,
};
use crate::limits::MAX_REMOTE_EXECUTABLE_BYTES;
use crate::machine::{RemoteExecutable, RemoteExecutableError, SshTarget};
use crate::shell_command::PosixScript;
use crate::ssh::{RemoteSsh, command_failed};

/// One entry per SSH round trip, in probe order. The account shell supplies
/// PATH. A second script checks each directory even on a minimal PATH.
enum Search {
    AccountPath,
    KnownLocations,
}

const SEARCHES: &[Search] = &[Search::AccountPath, Search::KnownLocations];

/// Shell variable and relative directory, in emission order.
const KNOWN_LOCATIONS: &[(&str, &str)] = &[("cargo_home", "bin"), ("home", ".local/bin")];

impl Search {
    const fn capacity(&self) -> usize {
        match self {
            Self::AccountPath => 1,
            Self::KnownLocations => KNOWN_LOCATIONS.len(),
        }
    }
}

/// Each search plus a status command for every distinct possible emission.
pub(crate) const fn discovery_commands() -> u32 {
    let mut commands = 0;
    let mut searches = SEARCHES;
    while let [search, rest @ ..] = searches {
        commands += 1;
        let mut probes = search.capacity();
        while probes > 0 {
            commands += 1;
            probes -= 1;
        }
        searches = rest;
    }
    commands
}

/// One method per remote round trip, so sequencing and resuming can be
/// tested without a remote host.
pub(crate) trait DiscoverySteps {
    /// `command -v` under `/bin/sh`, started by sshd's non-login account shell so
    /// its environment supplies the PATH. The known-path probe below covers the
    /// standard install directories independently.
    fn path_via_account_shell(&mut self) -> io::Result<Option<RemoteExecutable>>;
    /// Executables in `$CARGO_HOME/bin` (or `$HOME/.cargo/bin`) and `$HOME/.local/bin`.
    fn known_locations(&mut self) -> io::Result<Vec<RemoteExecutable>>;
    /// Whether `candidate` passes the caller's verification.
    fn matches(&mut self, candidate: &RemoteExecutable) -> io::Result<bool>;
    fn target(&self) -> &SshTarget;

    /// A path rejected because nested remote shell commands cannot safely use it.
    fn take_rejected_candidate(&mut self) -> Option<RejectedCandidate> {
        None
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RejectedCandidate {
    path: String,
    reason: RemoteExecutableError,
}

struct SshDiscovery<'a> {
    ssh: &'a RemoteSsh,
    rejected_candidate: Option<RejectedCandidate>,
}

impl DiscoverySteps for SshDiscovery<'_> {
    fn path_via_account_shell(&mut self) -> io::Result<Option<RemoteExecutable>> {
        let script = PosixScript::new(format!("command -v {REMOTE_INSTALL_NAME}"));
        let output = self.ssh.sh_output(&script)?;
        path_lookup_result_with_rejected_candidate(&output, &mut self.rejected_candidate)
    }

    fn known_locations(&mut self) -> io::Result<Vec<RemoteExecutable>> {
        let script = PosixScript::new(known_remote_binary_candidate_script());
        let output = self.ssh.sh_output(&script)?;
        if !output.status.success() {
            return Err(command_failed("remote binary discovery failed", &output));
        }
        Ok(
            remote_executables_from_path_discovery_with_rejected_candidate(
                &String::from_utf8_lossy(&output.stdout),
                &mut self.rejected_candidate,
            ),
        )
    }

    fn matches(&mut self, candidate: &RemoteExecutable) -> io::Result<bool> {
        let Some(status) = remote_client_status(self.ssh, candidate)? else {
            return Ok(false);
        };
        // This command reports the candidate binary's identity. Reject a
        // different build here instead of accepting it and failing later
        // during the server bridge's build-identity preamble. The same probe
        // carries the sibling `shepr-server` the candidate would start, which
        // must be this build too: a stale or missing sibling is an install
        // error, never a reason to fall back to another server binary.
        ensure_remote_client_build(self.target(), &status)?;
        ensure_remote_sibling_build(self.target(), &status)?;
        Ok(true)
    }

    fn target(&self) -> &SshTarget {
        self.ssh.target()
    }

    fn take_rejected_candidate(&mut self) -> Option<RejectedCandidate> {
        self.rejected_candidate.take()
    }
}

/// Reads a `command -v` result. A failed lookup means no remote executable on that PATH,
/// except when the typed failure says ssh itself exited 255: then nothing was learned
/// about the remote, and recording "not found" would be wrong.
fn path_lookup_result_with_rejected_candidate(
    output: &Output,
    rejected_candidate: &mut Option<RejectedCandidate>,
) -> io::Result<Option<RemoteExecutable>> {
    if !output.status.success() {
        let error = command_failed("remote SSH connection failed", output);
        if !failure_evidence(&error).rejects_candidate() {
            return Err(error);
        }
        return Ok(None);
    }
    Ok(
        remote_executable_from_path_discovery_with_rejected_candidate(
            &String::from_utf8_lossy(&output.stdout),
            rejected_candidate,
        ),
    )
}

/// What full discovery of the remote executable has learned so far: the result of every
/// SSH round trip that already completed.
///
/// Discovery is several round trips (an account-shell environment `command -v`, the
/// known-locations script, then a status probe per candidate until one matches), and
/// the first command may need to establish the shared SSH master. On a slow link they do
/// not all fit in one connection attempt's budget. A configured machine's connector keeps
/// its progress across attempts, so the next attempt resumes with the first round trip
/// that has not completed instead of starting over. Every round trip is capped well below
/// the attempt budget; completed work is retained even when a later round trip fails.
///
/// Progress survives failures that produced no remote result while the target
/// remains trusted, including network losses, round-trip timeouts that may be
/// waiting for authentication, and authentication refusals. A host-key, local
/// SSH configuration, remote rejection or unrecognized ssh failure leaves the
/// target's identity in doubt and clears it, as does any remote command or
/// compatibility result, since the installation may have changed.
#[derive(Default)]
pub(crate) struct DiscoveryProgress {
    searched: usize,
    /// Unique candidates from completed searches, in probe order.
    candidates: Vec<RemoteExecutable>,
    /// How many of `candidates` were probed and did not match.
    probed: usize,
    /// Why the first rejected candidate was rejected: its status probe ran and
    /// failed, or it reported an incompatible build. Probing goes on in case a
    /// later path is the install this client can use.
    first_candidate_rejection: Option<io::Error>,
    rejected_candidate: Option<RejectedCandidate>,
}

impl DiscoveryProgress {
    /// Runs the round trips not yet completed, in order, skipping candidates whose
    /// status probe failed or whose client or sibling build is incompatible. A failed
    /// round trip stops the pass. Returns the first matching candidate, the first
    /// candidate's rejection if none match, or the not-ready error when no candidate
    /// was there to reject.
    /// Progress survives failures that returned no remote result while the target
    /// remains trusted. Target trust failures and remote results end this snapshot.
    pub(crate) fn advance(
        &mut self,
        steps: &mut impl DiscoverySteps,
    ) -> io::Result<RemoteExecutable> {
        let result = self
            .select(
                steps,
                |steps, candidate| Ok(steps.matches(candidate)?.then_some(())),
                shepr_launch::guidance::remote_install_not_ready,
            )
            .map(|(candidate, ())| candidate);
        if let Err(error) = &result
            && !failure_evidence(error).preserves_discovery()
        {
            *self = Self::default();
        }
        result
    }

    /// A successful probe carries its answer so fleet status never has to
    /// ask twice. Both callers prefer the first probe failure over a rejected
    /// path, and both stop immediately on a link or target trust failure.
    fn select<S: DiscoverySteps, T>(
        &mut self,
        steps: &mut S,
        mut probe: impl FnMut(&mut S, &RemoteExecutable) -> io::Result<Option<T>>,
        exhausted: impl FnOnce(&SshTarget, &str) -> String,
    ) -> io::Result<(RemoteExecutable, T)> {
        self.enumerate(steps)?;
        while let Some(candidate) = self.candidates.get(self.probed) {
            match probe(steps, candidate) {
                Ok(Some(answer)) => return Ok((candidate.clone(), answer)),
                Ok(None) => {}
                // A wrong build or a failing probe at one path does not rule out a
                // later candidate, such as the real binary behind a PATH shim. A
                // failure before any remote result says nothing about this
                // candidate, so it ends the pass. The caller owns resumption.
                Err(error) if failure_evidence(&error).rejects_candidate() => {
                    if self.first_candidate_rejection.is_none() {
                        self.first_candidate_rejection = Some(error);
                    }
                }
                Err(error) => return Err(error),
            }
            self.probed += 1;
        }
        if let Some(error) = self.first_candidate_rejection.take() {
            return Err(error);
        }
        let rejection = self
            .rejected_candidate
            .as_ref()
            .map_or_default(|candidate| {
                format!(
                    "; rejected executable path {:?}: {}",
                    candidate.path, candidate.reason
                )
            });
        Err(remote_compatibility_error(exhausted(
            steps.target(),
            &rejection,
        )))
    }

    fn enumerate(&mut self, steps: &mut impl DiscoverySteps) -> io::Result<()> {
        while let Some(search) = SEARCHES.get(self.searched) {
            let found = match search {
                Search::AccountPath => steps.path_via_account_shell()?.into_iter().collect(),
                Search::KnownLocations => steps.known_locations()?,
            };
            for candidate in found.into_iter().take(search.capacity()) {
                if !self.candidates.contains(&candidate) {
                    self.candidates.push(candidate);
                }
            }
            if let Some(candidate) = steps.take_rejected_candidate()
                && self.rejected_candidate.is_none()
            {
                self.rejected_candidate = Some(candidate);
            }
            self.searched += 1;
        }
        Ok(())
    }

    /// Whether any round trip has completed, so the next `advance` resumes mid-way.
    pub(crate) fn has_progress(&self) -> bool {
        self.searched != 0
    }
}

/// Whether `candidate` (a remembered executable) still passes discovery's
/// verification: it runs, is this build, and has this build's sibling server.
/// `Ok(false)` means it is gone; a wrong build is an error, as in discovery.
pub(crate) fn verify_remote_shepr(
    ssh: &RemoteSsh,
    candidate: &RemoteExecutable,
) -> io::Result<bool> {
    SshDiscovery {
        ssh,
        rejected_candidate: None,
    }
    .matches(candidate)
}

/// Continue status-probe discovery, resuming from and recording into `progress`.
pub(crate) fn resume_installed_remote_shepr_discovery(
    ssh: &RemoteSsh,
    progress: &mut DiscoveryProgress,
) -> io::Result<RemoteExecutable> {
    progress.advance(&mut SshDiscovery {
        ssh,
        rejected_candidate: None,
    })
}

/// Fleet commands accept any build that answers the overview probe. Each
/// invocation starts a fresh search and keeps the answer with its executable.
pub(crate) fn first_answering<T>(
    ssh: &RemoteSsh,
    ask: impl FnMut(&RemoteExecutable) -> io::Result<T>,
) -> io::Result<(RemoteExecutable, T)> {
    fleet_search(
        &mut SshDiscovery {
            ssh,
            rejected_candidate: None,
        },
        ask,
    )
}

fn fleet_search<T>(
    steps: &mut impl DiscoverySteps,
    mut ask: impl FnMut(&RemoteExecutable) -> io::Result<T>,
) -> io::Result<(RemoteExecutable, T)> {
    DiscoveryProgress::default().select(
        steps,
        |_, candidate| ask(candidate).map(Some),
        |target, rejection| {
            if rejection.is_empty() {
                format!("no shepr is installed on {target}")
            } else {
                format!("no usable shepr on {target}{rejection}")
            }
        },
    )
}

/// Cargo's bin directory follows the default destination used by `brokkr install`;
/// the local bin path also covers manual installs. These are checked after
/// `command -v`, which misses them when a non-interactive SSH shell has a
/// minimal PATH. Installs elsewhere on a login-profile-only PATH are not discovered.
pub(crate) fn known_remote_binary_candidate_script() -> String {
    let mut script = String::from(
        r#"home=${HOME:-}
cargo_home=${CARGO_HOME:-}
if [ -z "$cargo_home" ] && [ -n "$home" ]; then
    cargo_home="$home/.cargo"
fi
emit() {
    path=$1
    # A line record cannot carry a newline in a directory name.
    case "$path" in
        *'
'*) return 0 ;;
    esac
    if [ -f "$path" ] && [ -x "$path" ]; then
        printf '%s\n' "$path"
    fi
}
"#,
    );
    for &(root, directory) in KNOWN_LOCATIONS {
        script.push_str(&format!(
            r#"if [ -n "${root}" ]; then
    emit "${root}/{directory}/{REMOTE_INSTALL_NAME}"
fi
"#
        ));
    }
    script
}

fn remote_executables_from_path_discovery_with_rejected_candidate(
    stdout: &str,
    rejected_candidate: &mut Option<RejectedCandidate>,
) -> Vec<RemoteExecutable> {
    // Bound storage and comparisons during parsing. Ignore duplicates and
    // rejected records without letting them displace a later valid path.
    let mut candidates = Vec::new();
    for path in stdout.split_terminator('\n') {
        if candidates.len() == KNOWN_LOCATIONS.len() {
            break;
        }
        if let Some(candidate) =
            remote_executable_from_path_recording_rejection(path, rejected_candidate)
            && !candidates.contains(&candidate)
        {
            candidates.push(candidate);
        }
    }
    candidates
}

fn remote_executable_from_path_discovery_with_rejected_candidate(
    stdout: &str,
    rejected_candidate: &mut Option<RejectedCandidate>,
) -> Option<RemoteExecutable> {
    // command -v emits one name. An embedded newline belongs to that name.
    let path = stdout.strip_suffix('\n').unwrap_or(stdout);
    remote_executable_from_path_recording_rejection(path, rejected_candidate)
}

/// Preserve every character of the path record, including trailing spaces.
/// Keep the first rejection for the exhausted discovery diagnostic.
fn remote_executable_from_path_recording_rejection(
    path: &str,
    rejected_candidate: &mut Option<RejectedCandidate>,
) -> Option<RemoteExecutable> {
    if path.is_empty() {
        return None;
    }
    match RemoteExecutable::parse(path.to_owned()) {
        Ok(executable) => Some(executable),
        Err(reason) => {
            if rejected_candidate.is_none() {
                *rejected_candidate = Some(RejectedCandidate {
                    // A relative record can also exceed the path limit.
                    path: if path.len() > MAX_REMOTE_EXECUTABLE_BYTES {
                        format!("<{} bytes>", path.len())
                    } else {
                        path.to_owned()
                    },
                    reason,
                });
            }
            None
        }
    }
}

/// Wrapper JSON without an identity is noise. Only a candidate with a
/// complete identity participates in selection and mismatch guidance.
#[derive(Debug)]
pub(crate) struct CandidateStatus {
    identity: shepr_protocol::BuildVersion,
    server: Option<shepr_api::schema::SiblingServerJson>,
}

fn remote_client_status(
    ssh: &RemoteSsh,
    remote_shepr: &RemoteExecutable,
) -> io::Result<Option<CandidateStatus>> {
    let command = candidate_command(remote_shepr, &remote_shepr.status_client_command());
    let output = ssh.sh_output(&command)?;
    if !output.status.success() {
        if SshExit::from_code(output.status.code()) == SshExit::Remote(RemoteExit::CandidateMissing)
        {
            return Ok(None);
        }
        let error = remote_client_status_failure(&output);
        return Err(error);
    }
    parse_remote_client_status_json(&String::from_utf8_lossy(&output.stdout)).map(Some)
}

pub(crate) fn parse_remote_client_status_json(status: &str) -> io::Result<CandidateStatus> {
    parse_client_status_json(status).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            EndpointFailure::incompatible(
                "remote status client command returned no valid client status JSON",
            ),
        )
    })
}

fn remote_client_status_failure(output: &Output) -> io::Error {
    let context = if SshExit::from_code(output.status.code()) == SshExit::SshFailed {
        "remote SSH connection failed"
    } else {
        "remote client status probe failed"
    };
    command_failed(context, output)
}

pub(crate) fn parse_client_status_json(status: &str) -> Option<CandidateStatus> {
    single_matching_record(status, |status: shepr_api::schema::ClientStatusJson| {
        Some(CandidateStatus {
            identity: status.identity?,
            server: status.server,
        })
    })
}

/// The one record of the expected type in a command's output. Login banners never
/// reach it: the capture keeps only what follows the output marker. Any other line
/// comes from a wrapper around the executable and does not make a working machine
/// unreachable. Two records of the type are ambiguous.
pub(crate) fn single_json_record<T: serde::de::DeserializeOwned>(stdout: &str) -> Option<T> {
    single_matching_record(stdout, Some)
}

fn single_matching_record<T: serde::de::DeserializeOwned, U>(
    stdout: &str,
    accept: impl Fn(T) -> Option<U>,
) -> Option<U> {
    let mut records = stdout
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .filter_map(accept);
    let record = records.next()?;
    records.next().is_none().then_some(record)
}

/// A vanished executable is distinct from a status command that ran and failed.
pub(crate) fn candidate_command(
    executable: &RemoteExecutable,
    command: &PosixScript,
) -> PosixScript {
    let missing = RemoteExit::CandidateMissing.code();
    PosixScript::new(format!(
        "test -f {path} && test -x {path} || exit {missing}; {}",
        command.as_str(),
        path = executable.shell_word()
    ))
}

fn ensure_remote_client_build(target: &SshTarget, status: &CandidateStatus) -> io::Result<()> {
    if status.identity.build_id.is_this_build() {
        Ok(())
    } else {
        let message = shepr_launch::guidance::remote_client_mismatch(target, &status.identity);
        Err(remote_candidate_mismatch(message))
    }
}

/// Requires the remote client's sibling server to be this build, so the pair
/// installed on the host is the pair this client can use. A candidate whose
/// status does not report a sibling despite matching this build is an invalid installation report.
fn ensure_remote_sibling_build(target: &SshTarget, status: &CandidateStatus) -> io::Result<()> {
    use shepr_launch::guidance::{RemoteInstallationFailure, remote_sibling_mismatch};
    let cause = match status.server.as_ref() {
        None => RemoteInstallationFailure::MissingSibling,
        Some(sibling) => match &sibling.identity {
            Err(error) => RemoteInstallationFailure::UnusableSibling {
                binary: sibling.binary.as_deref(),
                error,
            },
            Ok(identity) if identity.build_id.is_this_build() => return Ok(()),
            Ok(identity) => RemoteInstallationFailure::DifferentSibling(identity),
        },
    };
    Err(remote_candidate_mismatch(remote_sibling_mismatch(
        target, cause,
    )))
}

fn remote_candidate_mismatch(message: String) -> io::Error {
    // Cache verification may discard this executable. General compatibility errors
    // such as a not-ready install or server mismatch do not prove its path is stale.
    remote_candidate_mismatch_error(message)
}

#[cfg(test)]
mod tests;
