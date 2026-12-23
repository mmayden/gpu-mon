//! Shared state between the sampler thread and everything that reads samples.

use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use serde::Serialize;
use tokio::sync::watch;

use crate::history::History;
use crate::model::{GpuSample, Sample};

/// The collector's condition, as shown to the user and to monitoring tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// No sample yet.
    Starting,
    /// Samples arriving on time.
    Live,
    /// The last tick failed but an earlier sample exists; shown values are aging.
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
}

/// Holds history and health and notifies readers of each new sample.
#[derive(Debug)]
pub struct Hub {
    inner: RwLock<Inner>,
    interval: Duration,
    tx: watch::Sender<u64>,
}

impl Hub {
    /// Creates a hub sampling every `interval` and remembering `history_len` samples.
    pub fn new(interval: Duration, history_len: usize) -> Arc<Self> {
        let (tx, _) = watch::channel(0);
        Arc::new(Self {
            inner: RwLock::new(Inner {
                history: History::new(history_len),
                seq: 0,
                samples_total: 0,
                errors_total: 0,
                failing: None,
                last_error: None,
            }),
            interval,
            tx,
        })
    }

    pub fn interval(&self) -> Duration {
        self.interval
    }

    /// Records a successful tick and wakes every subscriber.
    pub fn publish(&self, gpus: Vec<GpuSample>, at_unix_ms: u64, took: Duration) {
        let seq = {
            let mut inner = self.write();
            inner.seq += 1;
            inner.samples_total += 1;
            if inner.failing.take().is_some() {
                tracing::info!("sampling recovered");
            }
            let sample = Sample {
                seq: inner.seq,
                at_unix_ms,
                took_ms: u32::try_from(took.as_millis()).unwrap_or(u32::MAX),
                gpus,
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
        self.interval * u32::try_from(self.read().history.capacity()).unwrap_or(u32::MAX)
    }

    /// Health as of `now_unix_ms`.
    pub fn health(&self, now_unix_ms: u64) -> Health {
        let inner = self.read();
        let latest = inner.history.latest();
        let last = latest.as_ref().map(|s| s.at_unix_ms);
        let age = last.map(|t| now_unix_ms.saturating_sub(t));
        let interval_ms = u64::try_from(self.interval.as_millis()).unwrap_or(u64::MAX);
        // Stale after three missed ticks, with a floor for very short intervals.
        let stale_after = (interval_ms * 3).max(3000);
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
            last_sample_unix_ms: last,
            last_sample_age_ms: age,
            samples_total: inner.samples_total,
            errors_total: inner.errors_total,
            last_error: inner.last_error.clone(),
            interval_ms,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn hub() -> Arc<Hub> {
        Hub::new(Duration::from_secs(1), 10)
    }

    #[test]
    fn starts_in_starting() {
        assert_eq!(hub().health(0).state, State::Starting);
    }

    #[test]
    fn live_then_stale() {
        let h = hub();
        h.publish(Vec::new(), 10_000, Duration::ZERO);
        assert_eq!(h.health(10_500).state, State::Live);
        assert_eq!(h.health(14_000).state, State::Stale);
    }

    #[test]
    fn degraded_then_recovers() {
        let h = hub();
        h.publish(Vec::new(), 10_000, Duration::ZERO);
        h.record_error(State::Degraded, "boom".into());
        let health = h.health(10_500);
        assert_eq!(health.state, State::Degraded);
        assert_eq!(health.errors_total, 1);
        h.publish(Vec::new(), 11_000, Duration::ZERO);
        assert_eq!(h.health(11_100).state, State::Live);
        // The last error stays visible for diagnosis after recovery.
        assert_eq!(h.health(11_100).last_error.as_deref(), Some("boom"));
    }

    #[test]
    fn unavailable_wins_over_stale() {
        let h = hub();
        h.publish(Vec::new(), 10_000, Duration::ZERO);
        h.record_error(State::Unavailable, "driver gone".into());
        assert_eq!(h.health(60_000).state, State::Unavailable);
    }

    #[test]
    fn subscribers_are_notified() {
        let h = hub();
        let mut rx = h.subscribe();
        assert!(!rx.has_changed().unwrap());
        h.publish(Vec::new(), 1, Duration::ZERO);
        assert!(rx.has_changed().unwrap());
        rx.mark_unchanged();
        h.record_error(State::Degraded, "x".into());
        assert!(rx.has_changed().unwrap());
    }
}
