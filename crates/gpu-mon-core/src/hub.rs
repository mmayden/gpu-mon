//! Shared state between the sampler thread and everything that reads samples.

use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::watch;

use crate::history::History;
use crate::model::Sample;
use crate::source::Collected;

/// The collector's condition, as shown to the user and to monitoring tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// No sample yet.
    Starting,
    /// Samples arriving on time.
    Live,
    /// The last tick failed; any values shown are from an earlier tick.
    Degraded,
    /// The GPU or its driver cannot be reached.
    Unavailable,
    /// No new sample for several intervals: the sampler may be stuck.
    Stale,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            Self::Starting => "Starting",
            Self::Live => "Live",
            Self::Degraded => "Degraded",
            Self::Unavailable => "GPU unavailable",
            Self::Stale => "Stale",
        }
    }

    /// Whether `/healthz` should report healthy.
    pub fn is_healthy(self) -> bool {
        matches!(self, Self::Live)
    }
}

/// Collector health at one moment.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Health {
    pub state: State,
    pub last_sample_unix_ms: Option<u64>,
    /// Age of the newest sample at the time of the health check.
    pub last_sample_age_ms: Option<u64>,
    pub samples_total: u64,
    pub errors_total: u64,
    pub last_error: Option<String>,
    pub interval_ms: u64,
    /// The state turns `Stale` when no sample arrives for this long.
    pub stale_after_ms: u64,
    /// Why per-app data is missing, as of the newest sample.
    pub per_app_error: Option<String>,
}

#[derive(Debug)]
struct Inner {
    history: History,
    seq: u64,
    samples_total: u64,
    errors_total: u64,
    /// Set when the most recent tick failed; cleared by the next success.
    failing: Option<(State, String)>,
    last_error: Option<String>,
    /// When the newest sample was published, on the monotonic clock, so a
    /// wall-clock change cannot make a stuck sampler look live.
    last_publish: Option<Instant>,
}

/// Holds history and health and notifies readers of each new sample.
#[derive(Debug)]
pub struct Hub {
    inner: RwLock<Inner>,
    interval: Duration,
    capacity: usize,
    tx: watch::Sender<u64>,
}

impl Hub {
    /// Creates a hub sampling every `interval` (at least 10 ms) and remembering
    /// `history_len` samples (at least 1).
    pub fn new(interval: Duration, history_len: usize) -> Arc<Self> {
        let (tx, _) = watch::channel(0);
        let history = History::new(history_len);
        Arc::new(Self {
            capacity: history.capacity(),
            inner: RwLock::new(Inner {
                history,
                seq: 0,
                samples_total: 0,
                errors_total: 0,
                failing: None,
                last_error: None,
                last_publish: None,
            }),
            interval: interval.max(Duration::from_millis(10)),
            tx,
        })
    }

    /// How long without a sample before the state turns `Stale`: three missed
    /// ticks, with a floor for very short intervals.
    pub fn stale_after(&self) -> Duration {
        (self.interval * 3).max(Duration::from_secs(3))
    }

    pub fn interval(&self) -> Duration {
        self.interval
    }

    /// Records a successful tick and wakes every subscriber.
    pub fn publish(&self, collected: Collected, at_unix_ms: u64, took: Duration) {
        let seq = {
            let mut inner = self.write();
            inner.seq += 1;
            inner.samples_total += 1;
            inner.last_publish = Some(Instant::now());
            if inner.failing.take().is_some() {
                tracing::info!("sampling recovered");
            }
            // Keep history in time order even if the wall clock steps back.
            let at_unix_ms = inner
                .history
                .latest()
                .map_or(at_unix_ms, |prev| at_unix_ms.max(prev.at_unix_ms));
            let sample = Sample {
                seq: inner.seq,
                at_unix_ms,
                took_ms: u32::try_from(took.as_millis()).unwrap_or(u32::MAX),
                gpus: collected.gpus,
                per_app_error: collected.per_app_error,
            };
            inner.history.push(Arc::new(sample));
            inner.seq
        };
        self.tx.send_replace(seq);
    }

    /// Records a failed tick. Logs only when the failure changes, so a
    /// persisting fault does not flood the log once a second.
    pub fn record_error(&self, state: State, message: String) {
        {
            let mut inner = self.write();
            inner.errors_total += 1;
            let changed = inner.failing.as_ref().is_none_or(|(_, m)| *m != message);
            if changed {
                tracing::warn!(state = state.label(), error = %message, "sampling failed");
            }
            inner.last_error = Some(message.clone());
            inner.failing = Some((state, message));
        }
        // Wake subscribers so the page shows the new state without waiting.
        self.tx.send_modify(|_| {});
    }

    /// Subscribes to "something changed" notifications.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.tx.subscribe()
    }

    pub fn latest(&self) -> Option<Arc<Sample>> {
        self.read().history.latest()
    }

    /// Samples taken at or after `since_unix_ms`, oldest first.
    pub fn since(&self, since_unix_ms: u64) -> Vec<Arc<Sample>> {
        self.read().history.since(since_unix_ms)
    }

    /// How many seconds of history the hub keeps.
    pub fn history_span(&self) -> Duration {
        self.interval * u32::try_from(self.capacity).unwrap_or(u32::MAX)
    }

    /// Health right now.
    pub fn health(&self) -> Health {
        self.health_at(Instant::now())
    }

    /// Health as of `now` on the monotonic clock. Public for tests that need
    /// to look into the future.
    pub fn health_at(&self, now: Instant) -> Health {
        let inner = self.read();
        let latest = inner.history.latest();
        let age = inner
            .last_publish
            .map(|t| ms(now.saturating_duration_since(t)));
        let stale_after = ms(self.stale_after());
        let state = match (&inner.failing, age) {
            (Some((State::Unavailable, _)), _) => State::Unavailable,
            (_, Some(a)) if a > stale_after => State::Stale,
            (Some(_), Some(_)) => State::Degraded,
            (Some((s, _)), None) => *s,
            (None, Some(_)) => State::Live,
            (None, None) => State::Starting,
        };
        Health {
            state,
            last_sample_unix_ms: latest.as_ref().map(|s| s.at_unix_ms),
            last_sample_age_ms: age,
            samples_total: inner.samples_total,
            errors_total: inner.errors_total,
            last_error: inner.last_error.clone(),
            interval_ms: ms(self.interval),
            stale_after_ms: stale_after,
            per_app_error: latest.and_then(|s| s.per_app_error.clone()),
        }
    }

    // A panic while holding the lock must not take the dashboard down with it:
    // the data inside stays consistent because every write is a single push.
    fn read(&self) -> std::sync::RwLockReadGuard<'_, Inner> {
        self.inner.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Inner> {
        self.inner.write().unwrap_or_else(PoisonError::into_inner)
    }
}

fn ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hub() -> Arc<Hub> {
        Hub::new(Duration::from_secs(1), 10)
    }

    fn empty() -> Collected {
        Collected::default()
    }

    #[test]
    fn starts_in_starting() {
        assert_eq!(hub().health().state, State::Starting);
    }

    #[test]
    fn live_then_stale() {
        let h = hub();
        h.publish(empty(), 10_000, Duration::ZERO);
        assert_eq!(h.health().state, State::Live);
        let later = Instant::now() + Duration::from_secs(4);
        assert_eq!(h.health_at(later).state, State::Stale);
    }

    #[test]
    fn wall_clock_steps_do_not_break_history_or_health() {
        let h = hub();
        h.publish(empty(), 100_000, Duration::ZERO);
        // The wall clock steps back a minute.
        h.publish(empty(), 40_000, Duration::ZERO);
        h.publish(empty(), 41_000, Duration::ZERO);
        let seqs: Vec<u64> = h.since(0).iter().map(|s| s.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3]);
        assert_eq!(h.since(100_000).len(), 3, "history stays in time order");
        // Staleness follows the monotonic clock, not the wall clock.
        let later = Instant::now() + Duration::from_secs(60);
        assert_eq!(h.health_at(later).state, State::Stale);
    }

    #[test]
    fn degraded_then_recovers() {
        let h = hub();
        h.publish(empty(), 10_000, Duration::ZERO);
        h.record_error(State::Degraded, "boom".into());
        let health = h.health();
        assert_eq!(health.state, State::Degraded);
        assert_eq!(health.errors_total, 1);
        h.publish(empty(), 11_000, Duration::ZERO);
        assert_eq!(h.health().state, State::Live);
        // The last error stays visible for diagnosis after recovery.
        assert_eq!(h.health().last_error.as_deref(), Some("boom"));
    }

    #[test]
    fn unavailable_wins_over_stale() {
        let h = hub();
        h.publish(empty(), 10_000, Duration::ZERO);
        h.record_error(State::Unavailable, "driver gone".into());
        let later = Instant::now() + Duration::from_secs(60);
        assert_eq!(h.health_at(later).state, State::Unavailable);
    }

    #[test]
    fn per_app_problem_is_reported() {
        let h = hub();
        h.publish(
            Collected {
                gpus: Vec::new(),
                per_app_error: Some("counters off".into()),
            },
            1,
            Duration::ZERO,
        );
        let health = h.health();
        assert_eq!(health.state, State::Live);
        assert_eq!(health.per_app_error.as_deref(), Some("counters off"));
        h.publish(empty(), 2, Duration::ZERO);
        assert_eq!(h.health().per_app_error, None);
    }

    #[test]
    fn interval_has_a_floor() {
        let h = Hub::new(Duration::ZERO, 10);
        assert_eq!(h.interval(), Duration::from_millis(10));
        assert_eq!(h.stale_after(), Duration::from_secs(3));
    }

    #[test]
    fn subscribers_are_notified() {
        let h = hub();
        let mut rx = h.subscribe();
        assert!(!rx.has_changed().unwrap());
        h.publish(empty(), 1, Duration::ZERO);
        assert!(rx.has_changed().unwrap());
        rx.mark_unchanged();
        h.record_error(State::Degraded, "x".into());
        assert!(rx.has_changed().unwrap());
    }
}
