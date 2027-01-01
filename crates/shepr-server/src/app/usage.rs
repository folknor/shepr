//! Subscription usage tracking as the server wires it: which credential
//! directories the `shepr-usage` worker is given, whether anyone is attached,
//! and the latest snapshot it published. The worker owns credentials,
//! requests and scheduling; nothing here touches a credential.
//!
//! Directories come from the server's own environment (the default
//! directories under HOME, and any valid override) and from each pane
//! running Claude or Codex. A pane's scan runs on a capped discovery thread,
//! off the event loop and off the detection tick: it recognizes the agent
//! process itself (the pane's reported agent is a scheduling hint), reads
//! that process's allowlisted environment, recognizes it again, and resolves
//! the directory by the provider's rules.
//!
//! A scan result counts only if it is the pane's current attempt, arrived
//! within the scan deadline, names the provider the pane was hinted with
//! (still hinted now), and the pane still runs the very shell incarnation
//! the scan was scheduled against. Anything else is uncertain and retried
//! with backoff. A scan that outlives its deadline keeps its slot until its
//! thread ends. The worker tracks all live agent directories and
//! remembers those that fit its registry, giving live agents priority.

mod readings;
pub(super) use readings::ReplyLimits;
use shepr_protocol::usage::{CodexReset, Reading, ResetCheck};
use std::collections::HashMap;
use std::sync::{Arc, mpsc};
use std::time::Instant;

use shepr_agent::Agent;
use shepr_core::env::{ConfigRoot, EnvVar};
use shepr_core::layout::PaneId;
use shepr_detect::pane_owner::{self, AgentProcess};
use shepr_mux::pane::PaneRuntimeRegistry;
use shepr_platform::{Pid, ProcessInstance};
use shepr_usage::{
    DiscoveredSource, OnUnwind, Provider, SourceLocator, SourceOrigin, UsageConfig, UsageSnapshot,
    UsageWorker,
};

use super::App;
use crate::limits::{
    MAX_USAGE_DISCOVERY_SCANS, USAGE_DISCOVERY_INTERVAL, USAGE_DISCOVERY_POLL,
    USAGE_DISCOVERY_RETRY_START, USAGE_DISCOVERY_SCAN_DEADLINE, USAGE_SNAPSHOT_READ_INTERVAL,
};

pub(crate) struct UsageTracking {
    pub(super) limits: ReplyLimits,
    refresh: readings::Refresh,
    worker: UsageWorker,
    agy: Option<shepr_usage::agy::Worker>,
    resets: Option<shepr_usage::codex_resets::Tracker>,
    codex_reset: Option<CodexReset>,
    latest: Arc<UsageSnapshot>,
    readings: Vec<Reading>,
    server_sources: Vec<DiscoveredSource>,
    panes: HashMap<PaneId, PaneDiscovery>,
    sent: Option<Vec<DiscoveredSource>>,
    /// Server sources are fixed. Only a pane gaining or losing a directory
    /// can require another sort and deduplication.
    sources_dirty: bool,
    active: Option<bool>,
    activation: u64,
    /// Scan threads alive, stuck or invalidated ones included; a slot frees
    /// only when its thread delivers its completion.
    scans_alive: usize,
    /// The scan thread alive per pane, kept apart from the pane's state so
    /// invalidating an attempt, or dropping and re-adding the pane, never
    /// lets a second scan overlap a thread still running.
    live: HashMap<PaneId, u64>,
    next_attempt: u64,
    results: mpsc::Receiver<ScanResult>,
    results_tx: mpsc::Sender<ScanResult>,
    next_snapshot_read: Instant,
}

/// One pane's discovery state.
struct PaneDiscovery {
    /// The provider the pane reports and its shell, as last sampled.
    hint: Provider,
    shell: Pid,
    /// When the pane's next scan is due; a changed hint makes it due now.
    due: Instant,
    /// Consecutive uncertain scans, for backoff.
    uncertain_streak: u32,
    attempt: Option<Attempt>,
    /// Confirmed by the latest scan. The worker separately remembers old directories.
    found: Option<DiscoveredSource>,
}

#[derive(Clone, Copy)]
struct Attempt {
    id: u64,
    started: Instant,
    provider: Provider,
    shell: ProcessInstance,
}

struct ScanResult {
    pane: PaneId,
    attempt: u64,
    outcome: ScanOutcome,
}

/// What a scan of one pane found.
enum ScanOutcome {
    Found(DiscoveredSource),
    /// Nothing usable this time; retried with backoff.
    Uncertain(&'static str),
}

impl App {
    /// Starts usage tracking for this server. Called once by the bootstrap;
    /// a worker that cannot start leaves tracking off, logged. `wake` is the
    /// loop's own signal (`AppOutputs::waker`).
    pub(crate) fn start_usage_tracking(&mut self, wake: Arc<tokio::sync::Notify>) {
        let fixture_port = match shepr_paths::BuildProfile::current() {
            shepr_paths::BuildProfile::Release => None,
            shepr_paths::BuildProfile::Dev => {
                use shepr_core::env::{EnvVar, read_text};
                match read_text(EnvVar::SheprDevUsagePort) {
                    Ok(None) => None,
                    Ok(Some(value)) => match value.parse::<std::num::NonZeroU16>() {
                        Ok(port) => Some(port),
                        Err(_) => {
                            shepr_platform::structured_log!(
                                WARN,
                                event = usage.dev_port,
                                outcome = Invalid,
                                "the development usage port is not a port number; usage tracking is off"
                            );
                            return;
                        }
                    },
                    Err(_) => {
                        shepr_platform::structured_log!(
                            WARN,
                            event = usage.dev_port,
                            outcome = Invalid,
                            "the development usage port cannot be read; usage tracking is off"
                        );
                        return;
                    }
                }
            }
        };
        let config = UsageConfig {
            fixture_port,
            claude_login: crate::claude::meter,
            registry: Some(self.paths.usage_sources_path()),
        };
        // A Claude reply shows its limits only once the credential reader has
        // listed the account, so a new snapshot has to wake the loop as well
        // as a new reply. Accepted: a failed or slow login helper is not run
        // again until the next credential read, which can delay the first
        // figures by half a minute. Retrying sooner would run the owner's
        // token command more often for every login that is simply broken.
        let refresh = readings::Refresh::new(wake);
        let published = refresh.clone();
        let worker = match UsageWorker::start(config, move || published.request()) {
            Ok(worker) => worker,
            Err(error) => {
                shepr_platform::structured_log!(
                    WARN,
                    event = usage.worker_start,
                    outcome = Error,
                    error = %error,
                    "could not start usage tracking"
                );
                return;
            }
        };
        let (results_tx, results) = mpsc::channel();
        use shepr_core::env::{EnvVar, read_os};
        let agy = self.paths.home_dir().and_then(|home| {
            let selection = read_os(EnvVar::AgyUnifiedLogin)
                .ok()
                .flatten()
                .unwrap_or_default();
            shepr_usage::agy::Probe {
                home: home.as_path().to_owned(),
                runtime: self.paths.runtime_dir().to_owned(),
                path: read_os(EnvVar::Path).ok().flatten().unwrap_or_default(),
                unified: matches!(
                    selection
                        .to_string_lossy()
                        .trim()
                        .to_ascii_lowercase()
                        .as_str(),
                    "" | "1" | "true" | "on"
                ),
                synthetic_only: fixture_port.is_some(),
            }
            .start()
            .ok()
        });
        self.usage = Some(UsageTracking {
            limits: ReplyLimits::new(refresh.clone()),
            refresh,
            agy,
            // One anonymous check on the fleet's Master host, even with
            // multiple clients, machines or Codex subscriptions.
            resets: self
                .master_session
                .as_ref()
                .map(|_| shepr_usage::codex_resets::Tracker::new(fixture_port)),
            codex_reset: None,
            worker,
            readings: Vec::new(),
            latest: Arc::new(UsageSnapshot::default()),
            server_sources: server_sources(),
            panes: HashMap::new(),
            sent: None,
            sources_dirty: true,
            active: None,
            activation: 0,
            scans_alive: 0,
            live: HashMap::new(),
            next_attempt: 0,
            results,
            results_tx,
            next_snapshot_read: self.clock.now,
        });
    }

    /// Ends usage tracking at shutdown. Its remembered sources are written in
    /// the data directory, so the caller waits on the returned handle before
    /// it releases the lease.
    pub(super) fn stop_usage_tracking(&mut self) -> Option<shepr_usage::WriterEnd> {
        let mut usage = self.usage.take()?;
        usage.worker.stop()
    }

    /// Returns whether a new usage projection needs sending.
    /// One pass of usage tracking on the event loop: the active flag, scan
    /// results, new scans, the source set and the latest snapshot. Its only
    /// blocking work is reading one short `/proc` stat record per scan
    /// scheduled or accepted, the pane shell's start time.
    pub(crate) fn service_usage(&mut self, active: bool) -> bool {
        let now = self.clock.now;
        let Some(usage) = self.usage.as_mut() else {
            return false;
        };
        if usage.active != Some(active) {
            usage.active = Some(active);
            usage.activation = usage.worker.set_active(active);
            if let Some(agy) = &mut usage.agy {
                agy.set_active(active);
            }
            if active {
                usage.latest = Arc::new(UsageSnapshot::default());
                usage.readings.clear();
                usage.next_snapshot_read = now;
            }
        }
        let hinted = Self::usage_hinted_panes(&self.state, &self.terminal_runtimes);
        usage.refresh_panes(&hinted, now);
        usage.take_results(now);
        if active {
            usage.expire_attempts(now);
            usage.start_scans(now, &self.terminal_runtimes);
        }
        usage.send_sources();
        // Left set while nobody is attached: the attach reads at once anyway.
        if (active && usage.refresh.take()) || now >= usage.next_snapshot_read {
            usage.next_snapshot_read = now + USAGE_SNAPSHOT_READ_INTERVAL;
            let snapshot = usage.worker.snapshot();
            if snapshot.activation == usage.activation
                && (snapshot.incarnation, snapshot.revision)
                    != (usage.latest.incarnation, usage.latest.revision)
            {
                log_snapshot(&snapshot);
                usage.latest = snapshot;
            }
            let report = usage.resets.as_mut().map(|tracker| {
                let report = tracker.poll(now, active);
                if tracker.pending() {
                    usage.next_snapshot_read = now + USAGE_DISCOVERY_POLL;
                }
                report
            });
            if active {
                let reset = report.map(|(check, schedule)| {
                    use shepr_usage::codex_resets::Check;
                    let check = match check {
                        Check::Pending => ResetCheck::Pending,
                        Check::Failed => ResetCheck::Failed,
                        Check::Checked => ResetCheck::Checked,
                    };
                    let announcement = schedule.map(|s| {
                        let (reset, next) = readings::codex_reset(s, self.clock.wall_now);
                        if let Some(delay) = next {
                            usage.next_snapshot_read = usage.next_snapshot_read.min(now + delay);
                        }
                        reset
                    });
                    CodexReset {
                        check,
                        announcement,
                    }
                });
                let mut readings = if usage.worker.running() {
                    readings::project(&usage.latest, self.clock.wall_now, &usage.limits)
                } else {
                    readings::WORKER_FAILED[1..].to_vec()
                };
                readings.push(readings::agy(usage.agy.as_mut(), self.clock.wall_now));
                if let Some(delay) = readings::project_clocks(&mut readings, self.clock.wall_now) {
                    usage.next_snapshot_read = usage.next_snapshot_read.min(now + delay);
                }
                if usage.readings != readings || usage.codex_reset != reset {
                    usage.readings = readings;
                    usage.codex_reset = reset;
                    self.state.mark_shell_projection_dirty();
                    return true;
                }
            }
        }
        false
    }

    pub(crate) fn usage_readings(&self) -> &[Reading] {
        self.usage
            .as_ref()
            .map_or(&readings::WORKER_FAILED, |usage| usage.readings.as_slice())
    }

    pub(crate) fn codex_reset(&self) -> Option<CodexReset> {
        // Only the Master host checks the feed. If tracking failed to
        // start there, the check is unavailable even before the first poll.
        self.master_session.as_ref()?;
        Some(match &self.usage {
            Some(usage) => usage.codex_reset.unwrap_or(CodexReset {
                check: ResetCheck::Pending,
                announcement: None,
            }),
            None => CodexReset {
                check: ResetCheck::Failed,
                announcement: None,
            },
        })
    }

    /// When the loop must next run usage tracking, if it is on.
    pub(crate) fn usage_deadline(&self) -> Option<Instant> {
        let usage = self.usage.as_ref()?;
        let now = self.clock.now;
        let mut deadline = usage.next_snapshot_read;
        if usage.active == Some(true) {
            let room = usage.scans_alive < MAX_USAGE_DISCOVERY_SCANS;
            for (id, pane) in &usage.panes {
                match pane.attempt {
                    Some(attempt) => {
                        deadline = deadline.min(attempt.started + USAGE_DISCOVERY_SCAN_DEADLINE);
                    }
                    // A waiting pane counts only when a scan could start;
                    // at the cap, the result poll below is the next look.
                    None if room && !usage.live.contains_key(id) => {
                        deadline = deadline.min(pane.due);
                    }
                    None => {}
                }
            }
        }
        if usage.scans_alive > 0 {
            deadline = deadline.min(now + USAGE_DISCOVERY_POLL);
        }
        Some(deadline.max(now))
    }

    /// Every pane whose agent is Claude or Codex, with its shell's pid.
    fn usage_hinted_panes(
        state: &super::AppState,
        runtimes: &PaneRuntimeRegistry,
    ) -> HashMap<PaneId, (Pid, Provider)> {
        let mut hinted = HashMap::new();
        for workspace in state.workspaces().iter() {
            for pane_id in workspace.tree().pane_ids() {
                let Some(pane) = state.pane(pane_id) else {
                    continue;
                };
                let ownership = pane.terminal().ownership();
                let Some(provider) = ownership
                    .effective_agent()
                    .or(ownership.detected_agent())
                    .and_then(provider_of)
                else {
                    continue;
                };
                let Some(shell) = runtimes
                    .get(&pane_id)
                    .and_then(shepr_mux::pane::PaneRuntime::child_pid)
                else {
                    continue;
                };
                hinted.insert(pane_id, (shell, provider));
            }
        }
        hinted
    }
}

impl UsageTracking {
    /// Follows the panes' hints: a new pane or a changed hint or shell is due
    /// at once; a pane no longer running a tracked agent is dropped (the
    /// worker may still remember its directory).
    fn refresh_panes(&mut self, hinted: &HashMap<PaneId, (Pid, Provider)>, now: Instant) {
        self.panes.retain(|pane, state| {
            let keep = hinted.contains_key(pane);
            self.sources_dirty |= !keep && state.found.is_some();
            keep
        });
        for (pane, (shell, provider)) in hinted {
            match self.panes.get_mut(pane) {
                Some(state) if state.hint == *provider && state.shell == *shell => {}
                Some(state) => {
                    // A new target: the attempt for the old one is void, and
                    // its completion will change nothing (its thread still
                    // holds the pane's live slot until it ends).
                    state.hint = *provider;
                    state.shell = *shell;
                    state.due = now;
                    state.uncertain_streak = 0;
                    self.sources_dirty |= state.found.take().is_some();
                    state.attempt = None;
                }
                None => {
                    self.panes.insert(
                        *pane,
                        PaneDiscovery {
                            hint: *provider,
                            shell: *shell,
                            due: now,
                            uncertain_streak: 0,
                            attempt: None,
                            found: None,
                        },
                    );
                }
            }
        }
    }

    fn take_results(&mut self, now: Instant) {
        while let Ok(result) = self.results.try_recv() {
            // The thread has ended, whatever its result is worth.
            self.scans_alive = self.scans_alive.saturating_sub(1);
            if self.live.get(&result.pane) == Some(&result.attempt) {
                self.live.remove(&result.pane);
            }
            let Some(pane) = self.panes.get_mut(&result.pane) else {
                continue;
            };
            let Some(attempt) = pane.attempt.filter(|attempt| attempt.id == result.attempt) else {
                continue;
            };
            pane.attempt = None;
            let in_time =
                now.saturating_duration_since(attempt.started) <= USAGE_DISCOVERY_SCAN_DEADLINE;
            let same_hint = attempt.provider == pane.hint;
            // The pane still runs the shell incarnation the scan was for.
            let same_shell = pane.shell == attempt.shell.pid && attempt.shell.is_live();
            let accepted = match result.outcome {
                ScanOutcome::Found(source)
                    if in_time
                        && same_hint
                        && same_shell
                        && source.locator.provider == pane.hint =>
                {
                    self.sources_dirty |= pane.found.as_ref() != Some(&source);
                    pane.found = Some(source);
                    true
                }
                ScanOutcome::Found(_) => {
                    tracing::debug!(?result.pane, "usage discovery result no longer matches its pane");
                    false
                }
                ScanOutcome::Uncertain(reason) => {
                    tracing::debug!(?result.pane, reason, "usage discovery found no directory");
                    false
                }
            };
            if accepted {
                pane.uncertain_streak = 0;
                pane.due = now + USAGE_DISCOVERY_INTERVAL;
            } else {
                self.sources_dirty |= pane.uncertain(now);
            }
        }
    }

    /// Invalidates attempts past their deadline: their evidence will not be
    /// taken, the pane is retried, and the thread keeps its slot until it
    /// ends.
    fn expire_attempts(&mut self, now: Instant) {
        for pane in self.panes.values_mut() {
            if let Some(attempt) = pane.attempt
                && now.saturating_duration_since(attempt.started) > USAGE_DISCOVERY_SCAN_DEADLINE
            {
                pane.attempt = None;
                self.sources_dirty |= pane.uncertain(now);
            }
        }
    }

    /// Admits due panes, longest overdue first, while slots are free. A pane
    /// left waiting stays due and is admitted as slots free up.
    fn start_scans(&mut self, now: Instant, runtimes: &PaneRuntimeRegistry) {
        let mut due: Vec<(Instant, PaneId)> = self
            .panes
            .iter()
            .filter(|(id, pane)| {
                pane.attempt.is_none() && pane.due <= now && !self.live.contains_key(*id)
            })
            .map(|(id, pane)| (pane.due, *id))
            .collect();
        due.sort_by_key(|(due, _)| *due);
        for (_, pane_id) in due {
            if self.scans_alive >= MAX_USAGE_DISCOVERY_SCANS {
                return;
            }
            let Some(pane) = self.panes.get_mut(&pane_id) else {
                continue;
            };
            // The shell incarnation the scan is for, sampled now while the
            // pane runtime holds the child unreaped.
            let Ok(shell) = ProcessInstance::current(pane.shell) else {
                self.sources_dirty |= pane.uncertain(now);
                continue;
            };
            self.next_attempt += 1;
            let attempt = Attempt {
                id: self.next_attempt,
                started: now,
                provider: pane.hint,
                shell,
            };
            let held = runtimes
                .get(&pane_id)
                .and_then(|runtime| runtime.owner_watch().current())
                .and_then(|observation| observation.owner);
            let tx = self.results_tx.clone();
            let started = std::thread::Builder::new()
                .name("usage-discover".into())
                .spawn(move || {
                    let unwind_tx = tx.clone();
                    let guard = OnUnwind(Some(move || {
                        unwind_tx
                            .send(ScanResult {
                                pane: pane_id,
                                attempt: attempt.id,
                                outcome: ScanOutcome::Uncertain("the scan panicked"),
                            })
                            .ok();
                    }));
                    let outcome = scan(attempt.shell, attempt.provider, held);
                    tx.send(ScanResult {
                        pane: pane_id,
                        attempt: attempt.id,
                        outcome,
                    })
                    .ok();
                    guard.defuse();
                });
            if started.is_ok() {
                self.scans_alive += 1;
                self.live.insert(pane_id, attempt.id);
                pane.attempt = Some(attempt);
            } else {
                // A thread could not start: retried after a backoff, so the
                // loop does not spin on it.
                self.sources_dirty |= pane.uncertain(now);
                return;
            }
        }
    }

    fn send_sources(&mut self) {
        if !std::mem::take(&mut self.sources_dirty) {
            return;
        }
        let mut sources: Vec<DiscoveredSource> = self
            .server_sources
            .iter()
            .cloned()
            .chain(self.panes.values().filter_map(|pane| pane.found.clone()))
            .collect();
        sources.sort_by(|left, right| {
            (&left.locator, left.origin).cmp(&(&right.locator, right.origin))
        });
        sources.dedup();
        if self.sent.as_ref() != Some(&sources) {
            self.worker.set_sources(sources.clone());
            self.sent = Some(sources);
        }
    }
}

impl PaneDiscovery {
    /// Schedules a retry after an uncertain outcome, the delay doubling with
    /// each consecutive one up to the discovery interval.
    /// Returns whether this withdrew a confirmed source.
    fn uncertain(&mut self, now: Instant) -> bool {
        self.due = now
            + shepr_usage::retry_delay(
                USAGE_DISCOVERY_RETRY_START,
                USAGE_DISCOVERY_INTERVAL,
                self.uncertain_streak,
            );
        self.uncertain_streak = self.uncertain_streak.saturating_add(1);
        self.found.take().is_some()
    }
}

fn provider_of(agent: Agent) -> Option<Provider> {
    match agent {
        Agent::Claude => Some(Provider::Claude),
        Agent::Codex => Some(Provider::Codex),
        _ => None,
    }
}

fn usage_refusal(error: &shepr_core::env::EnvError) -> &'static str {
    use shepr_core::env::EnvRefusal;
    match &error.refusal {
        EnvRefusal::NotUtf8 => "not UTF-8",
        EnvRefusal::EmptySelector => "empty selector",
        EnvRefusal::SurroundingWhitespace(_) => "surrounding whitespace",
        EnvRefusal::NotAFlag(_) => "invalid flag",
        EnvRefusal::NotAbsolute(_) => "relative path",
    }
}

fn config_root(provider: Provider) -> ConfigRoot {
    match provider {
        Provider::Claude => ConfigRoot::Claude,
        Provider::Codex => ConfigRoot::Codex,
    }
}

/// Inventory includes the default even when the active selection is refused.
/// Only the meter decides whether a source can use the server's token.
fn server_sources() -> Vec<DiscoveredSource> {
    let path = |var| {
        shepr_core::env::read_config_path(var).map_err(|error| {
            shepr_platform::structured_log!(
                WARN,
                event = usage.discovery,
                outcome = Refused,
                variable = error.var.name(),
                refusal = usage_refusal(&error),
                "ignoring a refused environment value for usage discovery"
            );
            std::io::Error::from(error)
        })
    };
    let home = path(EnvVar::Home).ok().flatten();
    let mut sources = Vec::new();
    for provider in Provider::ALL {
        let root = config_root(provider);
        let default = home.as_ref().map(|home| home.join(root.fallback()));
        let active = path(root.variable())
            .and_then(|value| root.select_with(value, || Ok(home.clone())))
            .ok()
            .flatten()
            .map(shepr_core::absolute_path::AbsolutePath::into_path_buf)
            .filter(|dir| Some(dir) != default.as_ref());
        for directory in default.into_iter().chain(active) {
            sources.push(DiscoveredSource {
                locator: SourceLocator {
                    provider,
                    directory,
                },
                origin: SourceOrigin::Server,
            });
        }
    }
    sources
}

/// Recognizes the agent in a pane's foreground job, by the same selection
/// as detection, and resolves the directory it uses from its environment.
/// Blocking: runs on a discovery thread.
fn scan(shell: ProcessInstance, hint: Provider, held: Option<AgentProcess>) -> ScanOutcome {
    if !shell.is_live() {
        return ScanOutcome::Uncertain("the pane shell is gone");
    }
    // The watch supplies only the incumbent. Re-establish its foreground
    // line here, independently of detection and without publishing a tenure.
    let evidence = pane_owner::observe(shell.pid, held, None);
    let Some(candidate) = evidence.foreground_candidate() else {
        return ScanOutcome::Uncertain("no agent process in the foreground");
    };
    let AgentProcess { agent, process } = candidate.identity;
    let Some(provider) = provider_of(agent) else {
        return ScanOutcome::Uncertain("the foreground agent is not tracked");
    };
    if provider != hint {
        return ScanOutcome::Uncertain("the foreground agent is not the pane's reported agent");
    }
    let root = config_root(provider);
    let names = root.names();
    let Ok(values) = shepr_platform::read_allowlisted_environ(process, &names) else {
        return ScanOutcome::Uncertain("the agent environment could not be read");
    };
    // The read is evidence only if the process is still what was recognized
    // and the pane still runs the same shell.
    let fresh = shepr_platform::process_facts(process.pid);
    let same = fresh.as_ref().is_some_and(|fresh| {
        fresh == &candidate.facts && shepr_detect::identify_agent_process(fresh) == Some(agent)
    });
    if !same || !shell.is_live() {
        return ScanOutcome::Uncertain("the agent process changed during the scan");
    }
    let [value, home] = values.as_slice() else {
        return ScanOutcome::Uncertain("incomplete agent environment");
    };
    match root.resolve(value.as_deref(), home.as_deref()) {
        Ok(Some(directory)) => ScanOutcome::Found(DiscoveredSource {
            locator: SourceLocator {
                provider,
                directory: directory.into_path_buf(),
            },
            origin: SourceOrigin::Agent,
        }),
        _ => ScanOutcome::Uncertain("the agent environment names no usable directory"),
    }
}

fn log_snapshot(snapshot: &UsageSnapshot) {
    let measured = snapshot
        .accounts
        .iter()
        .filter(|account| account.measurement.is_some())
        .count();
    shepr_platform::structured_log!(
        INFO,
        event = usage.snapshot,
        outcome = Ok,
        accounts = snapshot.accounts.len(),
        measured,
        sources = snapshot.sources.len(),
        registry = ?snapshot.registry,
        "usage tracking updated"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unresolved_override_with_same_shell_withdraws_confirmation_and_backs_off() {
        let now = Instant::now();
        let mut pane = PaneDiscovery {
            hint: Provider::Claude,
            shell: Pid::new(1).expect("pid"),
            due: now,
            uncertain_streak: 0,
            attempt: None,
            found: Some(DiscoveredSource {
                locator: SourceLocator {
                    provider: Provider::Claude,
                    directory: "/old".into(),
                },
                origin: SourceOrigin::Agent,
            }),
        };
        for seconds in [5, 10, 20, 40, 60, 60] {
            assert_eq!(pane.uncertain(now), seconds == 5);
            assert!(pane.found.is_none());
            assert_eq!(pane.due - now, std::time::Duration::from_secs(seconds));
        }
    }

    #[test]
    fn inventory_keeps_defaults_independent_of_the_selected_directory() {
        let env = shepr_test_support::IsolatedEnv::new();
        let home = env.home();
        let directories = || {
            server_sources()
                .into_iter()
                .map(|source| source.locator.directory)
                .collect::<Vec<_>>()
        };
        for value in ["", "relative", "/padded "] {
            env.set(EnvVar::ClaudeConfigDir, value);
            env.set(EnvVar::CodexHome, value);
            assert_eq!(directories(), [home.join(".claude"), home.join(".codex")]);
        }
        env.set(EnvVar::ClaudeConfigDir, "~/link");
        env.set(EnvVar::CodexHome, "~/.codex");
        assert_eq!(
            directories(),
            [home.join(".claude"), home.join("link"), home.join(".codex")]
        );
    }

    #[test]
    fn usage_discovery_omits_refused_paths() {
        use shepr_core::env::{EnvVar, resolve_path};
        let error = resolve_path(EnvVar::Home, Some(std::ffi::OsStr::new("private-sentinel")))
            .expect_err("relative home");
        assert_eq!(usage_refusal(&error), "relative path");
    }
}
