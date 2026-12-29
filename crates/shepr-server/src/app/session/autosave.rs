use std::time::{Duration, Instant};

use shepr_core::backoff::Backoff;

/// The debounced save of the live layout, and the backoff shared by every
/// kind of save.
pub(super) struct Autosave {
    debounce: Duration,
    retry: Backoff,
    max_age: Duration,
    dirty_since: Option<Instant>,
    debounce_at: Option<Instant>,
    retry_at: Option<Instant>,
    /// Consecutive failed saves of any kind, for the backoff.
    failures: u32,
}

impl Autosave {
    /// An autosave on the saver's policy: `debounce` after a mutation, and
    /// `retry` after each consecutive failed save.
    pub(super) fn with_config(debounce: Duration, max_age: Duration, retry: Backoff) -> Self {
        Self {
            debounce,
            retry,
            max_age,
            dirty_since: None,
            debounce_at: None,
            retry_at: None,
            failures: 0,
        }
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        // A failed write already needs a fresh capture. Further changes
        // join that retry without shortening or extending its backoff.
        self.retry_at.or(self.debounce_at)
    }

    pub(super) fn schedule(&mut self, now: Instant) {
        let first = *self.dirty_since.get_or_insert(now);
        self.debounce_at = Some((now + self.debounce).min(first + self.max_age));
    }

    pub(super) fn clear(&mut self) {
        self.dirty_since = None;
        self.debounce_at = None;
        self.retry_at = None;
    }

    pub(super) fn record_failure(&mut self, now: Instant) -> (u32, Duration) {
        let delay = self.retry.delay_after(self.failures);
        self.failures = self.failures.saturating_add(1);
        self.retry_at = Some(now + delay);
        (self.failures, delay)
    }

    /// Resets the backoff; returns the failures it recovered from, if any.
    pub(super) fn record_success(&mut self) -> Option<u32> {
        self.retry_at = None;
        let failures = std::mem::take(&mut self.failures);
        (failures > 0).then_some(failures)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::{SESSION_SAVE_DEBOUNCE, SESSION_SAVE_RETRY_MAX, SESSION_SAVE_RETRY_MIN};

    const RETRY_BACKOFF: Backoff = Backoff::new(SESSION_SAVE_RETRY_MIN, SESSION_SAVE_RETRY_MAX);

    impl Autosave {
        /// An autosave on the production policy constants.
        fn new() -> Self {
            Self::with_config(
                SESSION_SAVE_DEBOUNCE,
                crate::limits::SESSION_SAVE_MAX_AGE,
                RETRY_BACKOFF,
            )
        }
    }

    #[test]
    fn injected_policy_controls_debounce_and_retry() {
        let now = Instant::now();
        let debounce = Duration::from_millis(17);
        let retry = Backoff::new(Duration::from_millis(3), Duration::from_millis(9));
        let mut save = Autosave::with_config(debounce, debounce, retry);
        save.schedule(now);
        assert_eq!(save.deadline(), Some(now + debounce));
        save.clear();
        for failures_before in 0..5 {
            let (_, delay) = save.record_failure(now);
            assert_eq!(delay, retry.delay_after(failures_before));
            save.clear();
        }
    }

    #[test]
    fn schedule_sets_the_debounce_deadline() {
        let now = Instant::now();
        let mut save = Autosave::new();
        save.schedule(now);
        assert_eq!(save.deadline(), Some(now + SESSION_SAVE_DEBOUNCE));
    }

    #[test]
    fn failed_saves_back_off_cap_and_recover() {
        let now = Instant::now();
        let mut save = Autosave::new();
        let mut previous = Duration::ZERO;
        for count in 1..=12 {
            save.clear();
            let (failures, delay) = save.record_failure(now);
            assert_eq!(failures, count);
            assert!(delay >= previous);
            assert!(delay <= SESSION_SAVE_RETRY_MAX);
            assert_eq!(save.deadline(), Some(now + delay));
            previous = delay;
        }
        assert_eq!(previous, SESSION_SAVE_RETRY_MAX);
        assert_eq!(save.record_success(), Some(12));
        assert_eq!(save.record_success(), None);
        save.clear();
        assert_eq!(save.record_failure(now), (1, SESSION_SAVE_RETRY_MIN));
    }

    #[test]
    fn mutations_on_either_side_of_failure_preserve_short_and_long_retries() {
        let now = Instant::now();
        let mut save = Autosave::new();
        for _ in 0..10 {
            save.clear();
            save.schedule(now);
            let (_, delay) = save.record_failure(now);
            save.schedule(now + Duration::from_millis(1));
            assert_eq!(save.deadline(), Some(now + delay));
        }
    }
}
