use crate::limits::GIT_STATUS_RETRY_DELAY;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

use super::{
    AheadBehind, FileReadReason, GitBranch, GitReadError, GitStatusKey, GitStatusSnapshot,
};

use super::identity::{BranchName, FullRefName, Oid};
use super::{
    RefBackend,
    config::{
        ConfigCtx, Dependencies, deps_current, read_config_for_status, stamp, upstream_full_ref,
    },
    discovery::{
        Discovery, GitWorktreeInfo, SymbolicHeadProbe, canonicalize_best_effort_path, discover,
        git_ref_storage_is_reftable, git_rev_parse_verify_with_errors, git_symbolic_head_full,
        git_trimmed_stdout, read_head, read_ref_oid_for_full_ref,
    },
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GitStatusCacheEntry {
    Miss {
        retry_after: Instant,
        cause: MissCause,
        read_errors: Vec<GitReadError>,
    },
    Hit {
        fingerprint: Box<GitStatusFingerprint>,
        ahead_behind: AheadBehindState,
        read_errors: Vec<GitReadError>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MissCause {
    OutsideRepository,
    ReadFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AheadBehindState {
    NotComputed,
    Known(AheadBehind),
    Failed { retry_after: Instant },
}

impl GitStatusCacheEntry {
    pub(crate) fn is_miss(&self) -> bool {
        matches!(self, Self::Miss { .. })
    }

    fn fingerprint(&self) -> Option<&GitStatusFingerprint> {
        match self {
            Self::Miss { .. } => None,
            Self::Hit { fingerprint, .. } => Some(fingerprint.as_ref()),
        }
    }

    fn retry_is_pending(&self, now: Instant) -> bool {
        matches!(self, Self::Miss { retry_after, .. } if *retry_after > now)
    }

    /// Fingerprint equality excludes config read times. Keep a new probe's
    /// diagnostics and retry clock even when its counts are reusable.
    fn reusable_counts(
        &self,
        current: &GitStatusFingerprint,
        now: Instant,
        errors: &mut Vec<GitReadError>,
    ) -> Option<AheadBehindState> {
        let Self::Hit {
            fingerprint,
            ahead_behind,
            read_errors,
        } = self
        else {
            return None;
        };
        if fingerprint.as_ref() != current {
            return None;
        }
        if let AheadBehindState::Failed { retry_after } = ahead_behind
            && *retry_after <= now
        {
            return None;
        }

        // A cached config refusal or stable reftable can skip a probe.
        // Preserve its diagnostic while the same read is in use.
        let config_time = |fp: &GitStatusFingerprint| {
            fp.repository_context.config.as_ref().map(|ctx| ctx.read_at)
        };
        if errors.is_empty()
            && (matches!(ahead_behind, AheadBehindState::Failed { .. })
                || config_time(fingerprint) == config_time(current))
        {
            errors.extend_from_slice(read_errors);
        }
        Some(*ahead_behind)
    }

    pub(crate) fn snapshot(&self) -> GitStatusSnapshot {
        match self {
            Self::Miss { cause, .. } => GitStatusSnapshot {
                branch: match cause {
                    MissCause::OutsideRepository => GitBranch::OutsideRepository,
                    MissCause::ReadFailed => GitBranch::ReadFailed,
                },
                ahead_behind: None,
            },
            Self::Hit {
                fingerprint,
                ahead_behind,
                ..
            } => GitStatusSnapshot {
                // Preserve HEAD outcome at admission; presentation chooses
                // whether to draw anything besides a named branch.
                branch: match &fingerprint.head {
                    GitHeadIdentity::Branch { short_name, .. } => {
                        GitBranch::Named(short_name.clone())
                    }
                    GitHeadIdentity::Detached { .. } => GitBranch::Detached,
                },
                ahead_behind: match ahead_behind {
                    AheadBehindState::Known(ahead_behind) => Some(*ahead_behind),
                    AheadBehindState::NotComputed | AheadBehindState::Failed { .. } => None,
                },
            },
        }
    }

    pub(crate) fn read_errors(&self) -> &[GitReadError] {
        match self {
            Self::Miss { read_errors, .. } | Self::Hit { read_errors, .. } => read_errors,
        }
    }
}

/// The cached Git answers for the checkouts one refresher has visited. It owns
/// both cache-entry retention and the lifetime of deduplicated read errors.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct GitStatusCache {
    entries: HashMap<GitStatusKey, GitStatusCacheEntry>,
    reported_read_errors: HashSet<GitReadError>,
}

impl GitStatusCache {
    pub(crate) fn get(&self, key: &GitStatusKey) -> Option<&GitStatusCacheEntry> {
        self.entries.get(key)
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.reported_read_errors.clear();
    }

    /// Drops every cached miss, so the next refresh looks again at each cwd
    /// that had no readable repository instead of waiting out its retry delay.
    pub(crate) fn mark_due(&mut self) {
        self.entries.retain(|_, entry| !entry.is_miss());
    }

    /// Applies one completed refresh. Entries that were not visited are
    /// released once the refresh produced at least one cache update; error
    /// deduplication follows the retained entries that still carry each cause.
    pub(crate) fn apply_refresh(
        &mut self,
        cache_updates: Vec<(GitStatusKey, GitStatusCacheEntry)>,
    ) -> Vec<GitReadError> {
        let mut newly_reported_errors = Vec::new();
        let mut refreshed_keys = HashSet::with_capacity(cache_updates.len());
        for (key, entry) in cache_updates {
            refreshed_keys.insert(key.clone());
            for error in entry.read_errors() {
                if self.reported_read_errors.insert(error.clone()) {
                    newly_reported_errors.push(error.clone());
                }
            }
            self.entries.insert(key, entry);
        }
        if !refreshed_keys.is_empty() {
            self.entries.retain(|key, _| refreshed_keys.contains(key));
            let current_errors: HashSet<_> = self
                .entries
                .values()
                .flat_map(|entry| entry.read_errors().iter().cloned())
                .collect();
            self.reported_read_errors
                .retain(|error| current_errors.contains(error));
        }
        newly_reported_errors
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GitStatusFingerprint {
    pub(crate) head: GitHeadIdentity,
    pub(crate) upstream: Option<GitUpstreamIdentity>,
    repository_context: RepoContext,
    reftable_dependencies: Option<Dependencies>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RepoContext {
    info: GitWorktreeInfo,
    backend: RefBackend,
    dependencies: Dependencies,
    config: Option<ConfigCtx>,
}

fn repo_context(
    discovery: Discovery,
    read_errors: &mut Vec<GitReadError>,
) -> Result<RepoContext, MissCause> {
    let info = match discovery {
        Discovery::Checkout(info) => info,
        Discovery::Outside => return Err(MissCause::OutsideRepository),
        Discovery::Unreadable(error) => {
            read_errors.push(error);
            return Err(MissCause::ReadFailed);
        }
    };
    let (backend, format_dependencies) = git_ref_storage_is_reftable(&info).map_err(|error| {
        read_errors.push(error);
        MissCause::ReadFailed
    })?;
    let mut paths = vec![info.repo_root.join(".git"), info.git_dir.join("commondir")];
    paths.push(info.git_dir.join("HEAD"));
    paths.push(info.git_common_dir.join("config"));
    paths.extend((info.git_dir != info.git_common_dir).then(|| info.git_dir.join("config")));
    let mut dependencies =
        Dependencies::tracked(paths.into_iter().map(|path| stamp(path, None)).collect());
    dependencies.extend(format_dependencies);
    Ok(RepoContext {
        info,
        backend,
        dependencies,
        config: None,
    })
}

/// Group by canonical checkout when possible. Keep the discovery verdict
/// alongside the key so status needs neither another walk nor a guess from
/// the path. Build .git dependencies from the same spelling as later probes.
pub(crate) fn git_status_discovery(cwd: &Path) -> (GitStatusKey, Discovery) {
    let mut discovery = discover(cwd);
    let key = match &mut discovery {
        Discovery::Checkout(info) => {
            info.repo_root = canonicalize_best_effort_path(&info.repo_root);
            GitStatusKey::Checkout(info.repo_root.clone())
        }
        Discovery::Outside | Discovery::Unreadable(_) => GitStatusKey::Cwd(cwd.to_path_buf()),
    };
    (key, discovery)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GitHeadIdentity {
    Branch {
        full_ref: FullRefName,
        short_name: BranchName,
        oid: Option<Oid>,
    },
    Detached {
        oid: Oid,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GitUpstreamIdentity {
    pub(crate) remote: String,
    pub(crate) merge_ref: FullRefName,
    pub(crate) full_ref: FullRefName,
    pub(crate) oid: Option<Oid>,
}

/// A new discovery supersedes any cached identity. Otherwise retry from
/// the grouping path, even when the previous walk found no checkout.
pub(crate) fn git_status_entry(
    cwd: &Path,
    cached: Option<&GitStatusCacheEntry>,
    discovery: Option<Discovery>,
) -> GitStatusCacheEntry {
    let now = Instant::now();
    let cached = cached.filter(|_| discovery.is_none());
    if let Some(entry) = cached.filter(|entry| entry.retry_is_pending(now)) {
        return entry.clone();
    }

    let mut read_errors = Vec::new();
    let previous = cached.and_then(GitStatusCacheEntry::fingerprint);
    let context = previous
        .map(|fingerprint| &fingerprint.repository_context)
        .filter(|context| deps_current(&context.dependencies))
        .cloned()
        .map_or_else(
            || repo_context(discovery.unwrap_or_else(|| discover(cwd)), &mut read_errors),
            Ok,
        );
    let result = context.and_then(|repo| {
        fingerprint(repo, previous, &mut read_errors).ok_or(MissCause::ReadFailed)
    });
    let fingerprint = match result {
        Ok(fingerprint) => fingerprint,
        Err(cause) => {
            return GitStatusCacheEntry::Miss {
                retry_after: now + GIT_STATUS_RETRY_DELAY,
                cause,
                read_errors,
            };
        }
    };

    let reusable =
        cached.and_then(|entry| entry.reusable_counts(&fingerprint, now, &mut read_errors));
    let revisions = fingerprint.head_oid().zip(fingerprint.upstream_oid());
    let ahead_behind = if let Some(counts) = reusable {
        counts
    } else if let Some((head_oid, upstream_oid)) = revisions {
        let root = &fingerprint.repository_context.info.repo_root;
        match git_ahead_behind_between(root, head_oid, upstream_oid, &mut read_errors) {
            Some(counts) => AheadBehindState::Known(counts),
            None => AheadBehindState::Failed {
                retry_after: now + GIT_STATUS_RETRY_DELAY,
            },
        }
    } else {
        AheadBehindState::NotComputed
    };
    GitStatusCacheEntry::Hit {
        fingerprint: Box::new(fingerprint),
        ahead_behind,
        read_errors,
    }
}

fn fingerprint(
    mut repo: RepoContext,
    cached: Option<&GitStatusFingerprint>,
    read_errors: &mut Vec<GitReadError>,
) -> Option<GitStatusFingerprint> {
    // Reftable replaces its tables.list atomically on ref transactions. Track
    // both stores for linked worktrees and HEAD for symbolic-ref changes.
    // A stable store and config reuse identities without invoking Git.
    let reftable_dependencies = (repo.backend == RefBackend::Reftable).then(|| {
        Dependencies::tracked(
            [
                repo.info.git_dir.join("HEAD"),
                repo.info.git_dir.join("reftable/tables.list"),
                repo.info.git_common_dir.join("reftable/tables.list"),
            ]
            .into_iter()
            .map(|path| stamp(path, None))
            .collect(),
        )
    });
    if let Some(previous) = cached.filter(|previous| {
        reftable_dependencies.as_ref().is_some_and(|deps| {
            matches!(deps, Dependencies::Tracked(_))
                && previous.reftable_dependencies.as_ref() == Some(deps)
        }) && previous.repository_context.info == repo.info
            && previous
                .repository_context
                .config
                .as_ref()
                .is_none_or(ConfigCtx::current)
    }) {
        repo.config = previous.repository_context.config.clone();
        return Some(GitStatusFingerprint {
            head: previous.head.clone(),
            upstream: previous.upstream.clone(),
            repository_context: repo,
            reftable_dependencies,
        });
    }
    let head = read_head_identity(&repo.info, repo.backend, read_errors)?;
    let upstream = match &head {
        GitHeadIdentity::Branch { short_name, .. } => {
            read_upstream(&mut repo, short_name, read_errors)
        }
        _ => None,
    };

    Some(GitStatusFingerprint {
        head,
        upstream,
        repository_context: repo,
        // If refs changed during the probes, force another read next time.
        reftable_dependencies: reftable_dependencies.filter(deps_current),
    })
}

impl GitStatusFingerprint {
    fn head_oid(&self) -> Option<&Oid> {
        match &self.head {
            GitHeadIdentity::Branch { oid, .. } => oid.as_ref(),
            GitHeadIdentity::Detached { oid } => Some(oid),
        }
    }

    fn upstream_oid(&self) -> Option<&Oid> {
        self.upstream
            .as_ref()
            .and_then(|upstream| upstream.oid.as_ref())
    }
}

fn read_head_identity(
    info: &GitWorktreeInfo,
    backend: RefBackend,
    read_errors: &mut Vec<GitReadError>,
) -> Option<GitHeadIdentity> {
    match backend {
        RefBackend::Reftable => read_head_identity_from_git(info, read_errors),
        RefBackend::Files => read_head_identity_from_files(info, read_errors),
    }
}

fn read_head_identity_from_git(
    info: &GitWorktreeInfo,
    read_errors: &mut Vec<GitReadError>,
) -> Option<GitHeadIdentity> {
    match git_symbolic_head_full(&info.repo_root, read_errors) {
        SymbolicHeadProbe::Output(full_ref) => {
            let short_name = full_ref.branch_name()?;
            let oid =
                git_rev_parse_verify_with_errors(&info.repo_root, full_ref.as_str(), read_errors);
            return Some(GitHeadIdentity::Branch {
                full_ref,
                short_name,
                oid,
            });
        }
        SymbolicHeadProbe::InvalidOutput => return None,
        SymbolicHeadProbe::NoOutput => {}
    }

    git_rev_parse_verify_with_errors(&info.repo_root, "HEAD", read_errors)
        .map(|oid| GitHeadIdentity::Detached { oid })
}

fn read_head_identity_from_files(
    info: &GitWorktreeInfo,
    read_errors: &mut Vec<GitReadError>,
) -> Option<GitHeadIdentity> {
    let (symbolic, head) = read_head(&info.git_dir.join("HEAD"), read_errors)?;
    if symbolic {
        let Some(full_ref) = FullRefName::parse(&head) else {
            read_errors.push(GitReadError::FileRead {
                path: info.git_dir.join("HEAD"),
                reason: FileReadReason::InvalidRefName,
            });
            return None;
        };
        let short_name = full_ref.branch_name()?;
        let oid = read_ref_oid_for_full_ref(&info.git_common_dir, &full_ref, read_errors);
        return Some(GitHeadIdentity::Branch {
            full_ref,
            short_name,
            oid,
        });
    }

    let Some(oid) = Oid::parse(&head) else {
        read_errors.push(GitReadError::FileRead {
            path: info.git_dir.join("HEAD"),
            reason: FileReadReason::InvalidObjectId,
        });
        return None;
    };
    Some(GitHeadIdentity::Detached { oid })
}

fn read_upstream(
    repo: &mut RepoContext,
    branch: &BranchName,
    read_errors: &mut Vec<GitReadError>,
) -> Option<GitUpstreamIdentity> {
    if repo
        .config
        .as_ref()
        .is_none_or(|context| &context.branch != branch || !context.current())
    {
        repo.config = Some(read_config_for_status(&repo.info, branch, read_errors));
    }
    let config = repo.config.as_ref()?.config.clone()?;
    let full_ref = upstream_full_ref(&config);
    let oid = match repo.backend {
        RefBackend::Reftable => {
            git_rev_parse_verify_with_errors(&repo.info.repo_root, full_ref.as_str(), read_errors)
        }
        RefBackend::Files => {
            read_ref_oid_for_full_ref(&repo.info.git_common_dir, &full_ref, read_errors)
        }
    };
    Some(GitUpstreamIdentity {
        remote: config.remote,
        merge_ref: config.merge_ref,
        full_ref,
        oid,
    })
}

fn git_ahead_behind_between(
    repo_root: &Path,
    head_oid: &Oid,
    upstream_oid: &Oid,
    read_errors: &mut Vec<GitReadError>,
) -> Option<AheadBehind> {
    let range = format!("{}...{}", head_oid.as_str(), upstream_oid.as_str());
    let stdout = git_trimmed_stdout(
        repo_root,
        &[
            "rev-list",
            "--left-right",
            "--count",
            "--end-of-options",
            &range,
        ],
        |_| false,
        read_errors,
    )?;
    match parse_git_ahead_behind_output(&stdout) {
        Some(ahead_behind) => Some(ahead_behind),
        None => {
            read_errors.push(GitReadError::InvalidOutput {
                cwd: repo_root.to_path_buf(),
                arguments: vec!["rev-list".into(), "--left-right".into(), "--count".into()],
            });
            None
        }
    }
}

fn parse_git_ahead_behind_output(stdout: &str) -> Option<AheadBehind> {
    let mut parts = stdout.split_whitespace();
    let ahead = parts.next()?.parse().ok()?;
    let behind = parts.next()?.parse().ok()?;
    parts
        .next()
        .is_none()
        .then_some(AheadBehind { ahead, behind })
}

#[cfg(test)]
impl GitStatusCache {
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
pub(super) fn git_status_fingerprint(cwd: &Path) -> Option<GitStatusFingerprint> {
    let mut read_errors = Vec::new();
    let repo = repo_context(discover(cwd), &mut read_errors).ok()?;
    fingerprint(repo, None, &mut read_errors)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{git_written_fixture, temp_test_dir, write_fake_tracked_repo};
    use std::path::PathBuf;
    use std::time::Duration;

    #[test]
    fn stable_reftable_store_reuses_identity_without_a_git_repository() {
        let scratch = shepr_test_support::ScratchDir::new("git-reftable-cache");
        let info = GitWorktreeInfo {
            repo_root: scratch.join("not-a-repository"),
            git_dir: scratch.join("admin"),
            git_common_dir: scratch.join("common"),
        };
        let dependencies = Dependencies::tracked(
            [
                info.git_dir.join("HEAD"),
                info.git_dir.join("reftable/tables.list"),
                info.git_common_dir.join("reftable/tables.list"),
            ]
            .into_iter()
            .map(|path| stamp(path, None))
            .collect(),
        );
        let repo = RepoContext {
            info: info.clone(),
            backend: RefBackend::Reftable,
            dependencies: Dependencies::Tracked(Vec::new()),
            config: None,
        };
        let cached = GitStatusFingerprint {
            head: GitHeadIdentity::Detached {
                oid: Oid::parse("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").expect("oid"),
            },
            upstream: None,
            repository_context: repo.clone(),
            reftable_dependencies: Some(dependencies),
        };
        let mut errors = Vec::new();
        let next = fingerprint(repo, Some(&cached), &mut errors).expect("cached identity");
        assert_eq!(next, cached);
        assert!(errors.is_empty());
        std::fs::create_dir_all(info.git_common_dir.join("reftable")).expect("store");
        std::fs::write(
            info.git_common_dir.join("reftable/tables.list"),
            "new-table.ref\n",
        )
        .expect("new store generation");
        assert!(!deps_current(
            next.reftable_dependencies.as_ref().expect("tracked store")
        ));
    }

    #[test]
    fn checkout_and_cwd_keys_do_not_alias() {
        let path = PathBuf::from("/repo");
        let entry = GitStatusCacheEntry::Miss {
            retry_after: Instant::now(),
            cause: MissCause::OutsideRepository,
            read_errors: Vec::new(),
        };
        let mut cache = GitStatusCache::default();
        cache.apply_refresh(vec![(GitStatusKey::Cwd(path.clone()), entry)]);
        assert!(cache.get(&GitStatusKey::Cwd(path.clone())).is_some());
        assert!(cache.get(&GitStatusKey::Checkout(path)).is_none());
    }

    #[test]
    fn read_failures_are_reported_once_per_distinct_cause() {
        use crate::GitCommandError;
        use std::io::{Error, ErrorKind};

        let now = Instant::now();
        let path = PathBuf::from("/repo");
        let errors = [
            GitCommandError::Capacity,
            GitCommandError::Spawn(Error::from(ErrorKind::WouldBlock)),
            GitCommandError::OutputLimit,
            GitCommandError::Process(Error::from(ErrorKind::InvalidData)),
        ]
        .map(|error| crate::discovery::command_error(&path, &["config"], error));
        assert!(matches!(errors[0], GitReadError::Capacity { .. }));
        assert!(matches!(errors[1], GitReadError::Spawn { .. }));
        assert!(matches!(errors[2], GitReadError::OutputLimit { .. }));
        let cache_entry = || GitStatusCacheEntry::Miss {
            retry_after: now + Duration::from_secs(30),
            cause: MissCause::ReadFailed,
            read_errors: errors.to_vec(),
        };
        let mut cache = GitStatusCache::default();
        let key = GitStatusKey::Cwd(path);
        assert_eq!(
            cache.apply_refresh(vec![(key.clone(), cache_entry())]),
            errors
        );
        assert!(cache.apply_refresh(vec![(key, cache_entry())]).is_empty());
    }

    #[test]
    fn named_branch_requires_a_valid_heads_ref() {
        assert_eq!(
            GitBranch::named("topic/sub")
                .as_ref()
                .and_then(GitBranch::as_deref),
            Some("topic/sub")
        );
        assert_eq!(GitBranch::named("topic/../bad"), None);
    }

    #[test]
    fn ahead_behind_requires_exactly_two_counts() {
        assert_eq!(
            parse_git_ahead_behind_output("2\t1\n"),
            Some(AheadBehind {
                ahead: 2,
                behind: 1
            })
        );
        assert_eq!(parse_git_ahead_behind_output("2 1 0"), None);
        assert_eq!(parse_git_ahead_behind_output("2"), None);
    }

    #[test]
    fn mark_due_drops_cached_misses_and_keeps_hits() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let miss_dir = temp_test_dir("mark-due-miss");
        let repo = temp_test_dir("mark-due-hit");
        write_fake_tracked_repo(&repo);
        let miss = git_status_entry(&miss_dir, None, None);
        let hit = git_status_entry(&repo, None, None);
        let miss_key = GitStatusKey::Cwd(miss_dir);
        let hit_key = GitStatusKey::Checkout(repo);
        let mut cache = GitStatusCache::default();
        cache.apply_refresh(vec![(miss_key.clone(), miss), (hit_key.clone(), hit)]);

        cache.mark_due();

        assert!(cache.get(&miss_key).is_none());
        assert!(cache.get(&hit_key).is_some());
        cache.clear();
        assert!(cache.is_empty());
    }

    #[test]
    fn cached_misses_preserve_outside_repository_and_failed_read_distinction() {
        let retry_after = Instant::now();
        let outside = GitStatusCacheEntry::Miss {
            retry_after,
            cause: MissCause::OutsideRepository,
            read_errors: Vec::new(),
        };
        let failed_head = GitStatusCacheEntry::Miss {
            retry_after,
            cause: MissCause::ReadFailed,
            read_errors: Vec::new(),
        };
        let failed_discovery = GitStatusCacheEntry::Miss {
            retry_after,
            cause: MissCause::ReadFailed,
            read_errors: vec![GitReadError::FileRead {
                path: PathBuf::from("/checkout/.git"),
                reason: FileReadReason::from(&std::io::Error::from(
                    std::io::ErrorKind::PermissionDenied,
                )),
            }],
        };

        assert_eq!(outside.snapshot().branch, GitBranch::OutsideRepository);
        assert_eq!(failed_head.snapshot().branch, GitBranch::ReadFailed);
        assert_eq!(failed_discovery.snapshot().branch, GitBranch::ReadFailed);
    }

    #[test]
    fn cache_key_preserves_non_utf8_checkout_path() {
        use std::os::unix::ffi::OsStringExt;

        let _env = shepr_test_support::IsolatedEnv::new();
        let base = temp_test_dir("non-utf8-key");
        let root = base.join(std::ffi::OsString::from_vec(vec![
            b'r', b'e', b'p', b'o', 0x80,
        ]));
        write_fake_tracked_repo(&root);

        assert_eq!(
            git_status_discovery(&root).0,
            GitStatusKey::Checkout(std::fs::canonicalize(&root).expect("test precondition"))
        );
    }

    // HEAD edge cases, read through the status refresh the sidebar uses.

    #[test]
    fn branch_reads_head_from_standard_repo() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let root = temp_test_dir("standard-repo");
        std::fs::create_dir_all(root.join(".git/objects")).expect("test precondition");
        std::fs::create_dir_all(root.join(".git/refs")).expect("test precondition");
        std::fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n")
            .expect("test precondition");

        let snapshot = git_status_entry(&root, None, None).snapshot();

        assert_eq!(snapshot.branch.as_deref(), Some("main"));
    }

    #[test]
    fn symbolic_head_preserves_branch_and_oid_across_storage_forms() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let root = temp_test_dir("symbolic-head");
        let dir = root.join(".git");
        std::fs::create_dir_all(dir.join("objects")).expect("objects");
        std::fs::create_dir_all(dir.join("refs/heads")).expect("refs");
        let head = dir.join("HEAD");
        let oid = "a".repeat(40);
        let sibling = "b".repeat(40);
        for branch in ["standard", "main\u{a0}", "feature\u{a0}one"] {
            let name = format!("refs/heads/{branch}");
            let loose = dir.join(&name);
            std::fs::write(&loose, &oid).expect("loose");
            std::fs::write(&head, format!("ref:\t{name}\n")).expect("head");
            let check = || {
                let info = crate::discovery::git_worktree_info(&root).expect("repo");
                let Some(GitHeadIdentity::Branch {
                    short_name,
                    oid: Some(actual),
                    ..
                }) = read_head_identity_from_files(&info, &mut Vec::new())
                else {
                    panic!("missing branch");
                };
                assert_eq!(short_name.as_str(), branch);
                assert_eq!(actual.as_str(), oid);
            };
            check();
            std::fs::remove_file(&head).expect("unlink");
            std::os::unix::fs::symlink(&name, &head).expect("link");
            check();
            std::fs::remove_file(&head).expect("unlink");
            std::fs::remove_file(loose).expect("pack");
            std::fs::write(&head, format!("ref: {name}\n")).expect("head");
            std::fs::write(
                dir.join("packed-refs"),
                format!("{oid} {name}\n{sibling} refs/heads/feature\n{sibling} refs/heads/main\n"),
            )
            .expect("packed");
            check();
        }
    }

    #[test]
    fn unavailable_loose_ref_is_carried_as_a_status_read_error() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let root = temp_test_dir("unavailable-status-ref");
        write_fake_tracked_repo(&root);
        let ref_path = root.join(".git/refs/heads/main");
        std::fs::write(
            &ref_path,
            "a".repeat(super::super::discovery::MAX_GIT_REF_FILE_BYTES + 1),
        )
        .expect("test precondition");

        let entry = git_status_entry(&root, None, None);
        let snapshot = entry.snapshot();

        assert_eq!(snapshot.branch.as_deref(), Some("main"));
        assert!(entry.read_errors().iter().any(
            |error| matches!(error, GitReadError::FileRead { path, .. } if path == &ref_path),
        ));
    }

    #[test]
    fn oversized_head_reports_no_branch() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let root = temp_test_dir("oversized-head");
        let git_dir = root.join(".git");
        std::fs::create_dir_all(git_dir.join("objects")).expect("test precondition");
        std::fs::create_dir_all(git_dir.join("refs")).expect("test precondition");
        let head = git_dir.join("HEAD");
        std::fs::write(&head, "ref: refs/heads/main\n").expect("test precondition");
        std::fs::OpenOptions::new()
            .write(true)
            .open(head)
            .expect("test precondition")
            .set_len(60 * 1024 * 1024)
            .expect("test precondition");

        let snapshot = git_status_entry(&root, None, None).snapshot();

        let branch_len = snapshot.branch.as_deref().map(str::len);
        assert!(
            snapshot.branch == GitBranch::ReadFailed,
            "oversized Git HEAD produced branch with {branch_len:?} bytes"
        );
    }

    #[test]
    fn branch_reads_head_from_worktree_gitdir_file() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let root = temp_test_dir("worktree");
        let worktree_git_dir = root.join(".bare/worktrees/feature");
        std::fs::create_dir_all(worktree_git_dir.join("objects")).expect("test precondition");
        std::fs::create_dir_all(worktree_git_dir.join("refs")).expect("test precondition");
        std::fs::write(root.join(".git"), "gitdir: .bare/worktrees/feature\n")
            .expect("test precondition");
        std::fs::write(worktree_git_dir.join("HEAD"), "ref: refs/heads/feature\n")
            .expect("test precondition");

        let snapshot = git_status_entry(&root, None, None).snapshot();

        assert_eq!(snapshot.branch.as_deref(), Some("feature"));
    }

    #[test]
    fn detached_head_reports_no_branch() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let root = temp_test_dir("detached-head");
        std::fs::create_dir_all(root.join(".git/objects")).expect("test precondition");
        std::fs::create_dir_all(root.join(".git/refs")).expect("test precondition");
        std::fs::write(
            root.join(".git/HEAD"),
            "3e1b9a8d3e1b9a8d3e1b9a8d3e1b9a8d3e1b9a8d\n",
        )
        .expect("test precondition");

        let update = git_status_entry(&root, None, None);
        let snapshot = update.snapshot();

        assert_eq!(snapshot.branch, GitBranch::Detached);
        // A detached HEAD is still a repo: the read is a hit on its HEAD.
        assert!(
            update
                .fingerprint()
                .is_some_and(|fingerprint| fingerprint.head
                    == GitHeadIdentity::Detached {
                        oid: Oid::parse("3e1b9a8d3e1b9a8d3e1b9a8d3e1b9a8d3e1b9a8d")
                            .expect("valid test OID")
                    })
        );
    }

    /// Production reads a reftable store through Git, and the store is a
    /// binary format only Git writes, so Git makes this fixture.
    #[test]
    fn branch_reads_unborn_symbolic_head_from_reftable_repo() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let root = temp_test_dir("reftable-branch");
        // host-program-ok: a reftable store is written by Git; production reads it through Git
        let output = super::super::discovery::run_git_output(
            &root,
            &["init", "--ref-format=reftable", "-b", "main"],
        )
        .expect("test precondition");
        assert!(
            output.status.success(),
            "this test needs a host Git with reftable support (2.45 or later): {output:?}"
        );

        let snapshot = git_status_entry(&root, None, None).snapshot();

        assert_eq!(snapshot.branch.as_deref(), Some("main"));
    }

    #[test]
    fn git_status_cache_key_ignores_invalid_git_marker() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let base = temp_test_dir("invalid-git-root");
        let cwd = base.join("workspace");
        std::fs::create_dir_all(base.join(".git")).expect("test precondition");
        std::fs::create_dir_all(&cwd).expect("test precondition");

        assert_eq!(git_status_discovery(&cwd).0, GitStatusKey::Cwd(cwd));
    }

    #[test]
    fn non_git_refresh_reuses_cached_miss_without_rechecking_filesystem() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let root = temp_test_dir("cached-miss");
        let cwd = root.join("deep/nested");
        std::fs::create_dir_all(&cwd).expect("test precondition");

        let cache_entry = git_status_entry(&cwd, None, None);
        let initial = cache_entry.snapshot();
        std::fs::remove_dir_all(&root).expect("test precondition");

        let update = git_status_entry(&cwd, Some(&cache_entry), None);
        let cached = update.snapshot();

        assert_eq!(cached, initial);
        assert_eq!(update, cache_entry);
    }

    #[test]
    fn expired_non_git_cache_detects_repository_created_in_place() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let root = temp_test_dir("expired-miss");
        let mut cache_entry = git_status_entry(&root, None, None);
        let GitStatusCacheEntry::Miss { retry_after, .. } = &mut cache_entry else {
            panic!("non-Git result should be a miss");
        };
        *retry_after = Instant::now() - Duration::from_secs(1);
        write_fake_tracked_repo(&root);

        let update = git_status_entry(&root, Some(&cache_entry), None);
        let snapshot = update.snapshot();

        assert_eq!(snapshot.branch.as_deref(), Some("main"));
        assert!(!update.is_miss());
    }

    #[test]
    fn cached_repo_identity_clears_when_head_disappears() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let root = temp_test_dir("missing-head");
        write_fake_tracked_repo(&root);
        let cached = git_status_entry(&root, None, None);
        std::fs::remove_file(root.join(".git/HEAD")).expect("test precondition");

        let update = git_status_entry(&root, Some(&cached), None);
        let snapshot = update.snapshot();

        assert!(snapshot.branch.as_deref().is_none(), "{snapshot:?}");
        assert!(
            update.is_miss(),
            "the cached repository identity is dropped: {update:?}"
        );
    }

    #[test]
    fn refresh_attempts_ahead_behind_with_the_branch() {
        // The fixture's objects are fake, so the count fails and is retried:
        // the retry deadline shows the refresh tried it alongside the branch.
        let _env = shepr_test_support::IsolatedEnv::new();
        let root = temp_test_dir("full-status");
        write_fake_tracked_repo(&root);

        let update = git_status_entry(&root, None, None);
        let snapshot = update.snapshot();

        assert_eq!(snapshot.branch.as_deref(), Some("main"));
        assert_eq!(snapshot.ahead_behind, None);
        assert!(matches!(
            update,
            GitStatusCacheEntry::Hit {
                ahead_behind: AheadBehindState::Failed { retry_after },
                ..
            } if retry_after > Instant::now()
        ));
    }

    #[test]
    fn equal_fingerprint_keeps_a_retried_config_error_and_its_new_deadline() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let root = temp_test_dir("config-retry-error");
        write_fake_tracked_repo(&root);
        std::fs::write(root.join(".git/config"), "[include]\npath = broken.cfg\n")
            .expect("local config");
        std::fs::write(root.join(".git/broken.cfg"), "[broken\n").expect("invalid include");
        let mut cached = git_status_entry(&root, None, None);
        let GitStatusCacheEntry::Hit {
            fingerprint,
            read_errors,
            ..
        } = &mut cached
        else {
            panic!("the include only affects upstream discovery");
        };
        let config = fingerprint
            .repository_context
            .config
            .as_mut()
            .expect("config");
        config.read_at -= GIT_STATUS_RETRY_DELAY;
        assert!(!config.current());
        *read_errors = vec![GitReadError::Capacity { cwd: root.clone() }];

        let updated = git_status_entry(&root, Some(&cached), None);
        assert_eq!(updated.fingerprint(), cached.fingerprint());
        assert!(updated.fingerprint().is_some_and(|fp| {
            fp.repository_context
                .config
                .as_ref()
                .is_some_and(ConfigCtx::current)
        }));
        assert!(matches!(
            updated.read_errors(),
            [GitReadError::CommandFailed { .. }]
        ));
    }

    #[test]
    fn git_status_reuses_cached_ahead_behind_when_fingerprint_matches() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let root = temp_test_dir("cache-hit");
        write_fake_tracked_repo(&root);
        let fingerprint = git_status_fingerprint(&root).expect("test precondition");
        let cached = GitStatusCacheEntry::Hit {
            fingerprint: Box::new(fingerprint),
            ahead_behind: AheadBehindState::Known(AheadBehind {
                ahead: 2,
                behind: 1,
            }),
            read_errors: Vec::new(),
        };

        let update = git_status_entry(&root, Some(&cached), None);
        let snapshot = update.snapshot();

        assert_eq!(snapshot.branch.as_deref(), Some("main"));
        assert_eq!(
            snapshot.ahead_behind,
            Some(AheadBehind {
                ahead: 2,
                behind: 1
            })
        );
        assert_eq!(update, cached);
    }

    #[test]
    fn git_status_does_not_reuse_cache_when_branch_changes_at_same_oid() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let root = temp_test_dir("branch-switch");
        write_fake_tracked_repo(&root);
        let fingerprint = git_status_fingerprint(&root).expect("test precondition");
        let cached = GitStatusCacheEntry::Hit {
            fingerprint: Box::new(fingerprint),
            ahead_behind: AheadBehindState::Known(AheadBehind {
                ahead: 4,
                behind: 0,
            }),
            read_errors: Vec::new(),
        };
        std::fs::write(root.join(".git/HEAD"), "ref: refs/heads/feature\n")
            .expect("test precondition");
        std::fs::write(
            root.join(".git/refs/heads/feature"),
            "1111111111111111111111111111111111111111\n",
        )
        .expect("test precondition");
        std::fs::write(
            root.join(".git/config"),
            "[branch \"feature\"]\n\tremote = origin\n\tmerge = refs/heads/main\n",
        )
        .expect("test precondition");

        let snapshot = git_status_entry(&root, Some(&cached), None).snapshot();

        assert_eq!(snapshot.branch.as_deref(), Some("feature"));
        assert_eq!(snapshot.ahead_behind, None);
    }

    #[test]
    fn git_status_clears_ahead_behind_when_upstream_is_unset() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let root = temp_test_dir("upstream-unset");
        write_fake_tracked_repo(&root);
        let fingerprint = git_status_fingerprint(&root).expect("test precondition");
        let cached = GitStatusCacheEntry::Hit {
            fingerprint: Box::new(fingerprint),
            ahead_behind: AheadBehindState::Known(AheadBehind {
                ahead: 0,
                behind: 3,
            }),
            read_errors: Vec::new(),
        };
        std::fs::write(root.join(".git/config"), "").expect("test precondition");

        let snapshot = git_status_entry(&root, Some(&cached), None).snapshot();

        assert_eq!(snapshot.branch.as_deref(), Some("main"));
        assert_eq!(snapshot.ahead_behind, None);
    }

    #[test]
    fn git_status_rebuilds_config_when_missing_include_appears() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let root = temp_test_dir("include-appears");
        write_fake_tracked_repo(&root);
        std::fs::write(
            root.join(".git/config"),
            "[remote \"origin\"]\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n[remote \"fork\"]\n\tfetch = +refs/heads/*:refs/remotes/fork/*\n[branch \"main\"]\n\tremote = origin\n\tmerge = refs/heads/main\n[include]\n\tpath = branch.cfg\n",
        )
        .expect("test precondition");
        let cached = git_status_entry(&root, None, None);
        std::fs::write(
            root.join(".git/branch.cfg"),
            "[branch \"main\"]\n\tremote = fork\n\tmerge = refs/heads/main\n",
        )
        .expect("test precondition");

        let updated = git_status_entry(&root, Some(&cached), None);

        let upstream = match updated {
            GitStatusCacheEntry::Miss { .. } => panic!("repository result should be a hit"),
            GitStatusCacheEntry::Hit { fingerprint, .. } => fingerprint.upstream,
        }
        .expect("test precondition");
        assert_eq!(upstream.remote, "fork");
    }

    #[test]
    fn git_status_fingerprint_reads_packed_refs() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let root = temp_test_dir("packed-refs");
        write_fake_tracked_repo(&root);
        std::fs::remove_file(root.join(".git/refs/remotes/origin/main"))
            .expect("test precondition");
        std::fs::write(
            root.join(".git/packed-refs"),
            "# pack-refs with: peeled fully-peeled sorted\n2222222222222222222222222222222222222222 refs/remotes/origin/main\n",
        )
        .expect("test precondition");

        let fingerprint = git_status_fingerprint(&root).expect("test precondition");

        assert_eq!(
            fingerprint
                .upstream
                .expect("test precondition")
                .oid
                .as_ref()
                .map(Oid::as_str),
            Some("2222222222222222222222222222222222222222")
        );
    }

    #[test]
    fn git_status_cache_key_is_per_linked_worktree_checkout() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let base = temp_test_dir("linked-worktree-keys");
        let common_dir = base.join("repo/.git");
        let worktree_one = base.join("one");
        let worktree_two = base.join("two");
        let git_dir_one = common_dir.join("worktrees/one");
        let git_dir_two = common_dir.join("worktrees/two");
        for git_dir in [&git_dir_one, &git_dir_two] {
            std::fs::create_dir_all(git_dir.join("objects")).expect("test precondition");
            std::fs::create_dir_all(git_dir.join("refs")).expect("test precondition");
        }
        std::fs::create_dir_all(&worktree_one).expect("test precondition");
        std::fs::create_dir_all(&worktree_two).expect("test precondition");
        std::fs::write(
            worktree_one.join(".git"),
            format!("gitdir: {}\n", git_dir_one.display()),
        )
        .expect("test precondition");
        std::fs::write(
            worktree_two.join(".git"),
            format!("gitdir: {}\n", git_dir_two.display()),
        )
        .expect("test precondition");
        std::fs::write(git_dir_one.join("HEAD"), "ref: refs/heads/one\n")
            .expect("test precondition");
        std::fs::write(git_dir_two.join("HEAD"), "ref: refs/heads/two\n")
            .expect("test precondition");

        for checkout in [worktree_one, worktree_two] {
            assert_eq!(
                git_status_discovery(&checkout).0,
                GitStatusKey::Checkout(std::fs::canonicalize(checkout).expect("checkout path"))
            );
        }
    }

    /// As the reftable branch test: Git writes the store production reads
    /// through Git.
    #[test]
    fn git_status_fingerprint_reads_reftable_branch_identity() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let root = temp_test_dir("reftable-fingerprint");
        // host-program-ok: a reftable store is written by Git; production reads it through Git
        let output = super::super::discovery::run_git_output(
            &root,
            &["init", "--ref-format=reftable", "-b", "main"],
        )
        .expect("test precondition");
        assert!(
            output.status.success(),
            "this test needs a host Git with reftable support (2.45 or later): {output:?}"
        );
        git_written_fixture(&root, &["config", "user.email", "shepr@example.invalid"]);
        git_written_fixture(&root, &["config", "user.name", "Shepr Test"]);
        git_written_fixture(&root, &["commit", "--allow-empty", "-m", "initial"]);

        let fingerprint = git_status_fingerprint(&root).expect("test precondition");

        let full_ref = FullRefName::parse("refs/heads/main").expect("valid test ref");
        let short_name = full_ref.branch_name().expect("branch ref");
        let oid = super::super::discovery::git_rev_parse_verify(&root, "HEAD")
            .and_then(|oid| Oid::parse(&oid));
        assert_eq!(
            fingerprint.head,
            GitHeadIdentity::Branch {
                full_ref,
                short_name,
                oid,
            }
        );
    }

    /// Production counts ahead and behind with `git rev-list`, which walks
    /// real commit objects, so Git makes this fixture.
    #[test]
    fn git_status_recomputes_ahead_behind_when_head_moves() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let base = temp_test_dir("head-moves");
        let remote = base.join("remote.git");
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).expect("test precondition");
        let remote_arg = remote.to_string_lossy().to_string();
        git_written_fixture(&base, &["init", "--bare", &remote_arg]);
        git_written_fixture(&repo, &["init"]);
        git_written_fixture(&repo, &["config", "user.email", "shepr@example.invalid"]);
        git_written_fixture(&repo, &["config", "user.name", "Shepr Test"]);
        git_written_fixture(&repo, &["commit", "--allow-empty", "-m", "initial"]);
        git_written_fixture(&repo, &["branch", "-M", "main"]);
        git_written_fixture(&repo, &["remote", "add", "origin", &remote_arg]);
        git_written_fixture(&repo, &["push", "-u", "origin", "main"]);

        let cache_entry = git_status_entry(&repo, None, None);
        let initial = cache_entry.snapshot();
        assert_eq!(
            initial.ahead_behind,
            Some(AheadBehind {
                ahead: 0,
                behind: 0
            })
        );
        git_written_fixture(&repo, &["commit", "--allow-empty", "-m", "ahead"]);

        let updated = git_status_entry(&repo, Some(&cache_entry), None).snapshot();

        assert_eq!(updated.branch.as_deref(), Some("main"));
        assert_eq!(
            updated.ahead_behind,
            Some(AheadBehind {
                ahead: 1,
                behind: 0
            })
        );
    }
}
