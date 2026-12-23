//! The sampling thread: asks the source for a sample once per interval and
//! hands the result to the hub.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::hub::{Hub, State};
use crate::source::{Source, SourceError};

/// Running sampler. Dropping it stops the thread and waits a bounded time for
/// it: a driver call that never returns must not keep the program from exiting.
#[derive(Debug)]
pub struct Sampler {
    stop: Option<mpsc::Sender<()>>,
    /// Disconnects when the thread ends.
    done: mpsc::Receiver<()>,
    thread: Option<JoinHandle<()>>,
    /// How long `drop` waits for the thread.
    grace: Duration,
}

impl Sampler {
    /// Starts sampling `source` into `hub` on a dedicated thread. NVML and the
    /// Windows counters are blocking calls, so they stay off the async runtime.
    pub fn spawn(hub: Arc<Hub>, mut source: Box<dyn Source>) -> std::io::Result<Self> {
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let interval = hub.interval();
        let thread = std::thread::Builder::new()
            .name(THREAD_NAME.into())
            .spawn(move || {
                let _done = done_tx;
                let mut next = Instant::now();
                loop {
                    tick(&hub, source.as_mut());
                    // Fixed rate; if a tick overran, skip the missed ticks
                    // instead of firing them back to back.
                    next += interval;
                    let now = Instant::now();
                    if next < now {
                        next = now + interval;
                    }
                    match stop_rx.recv_timeout(next - now) {
                        Err(RecvTimeoutError::Timeout) => {}
                        Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
                tracing::debug!("sampler stopped");
            })?;
        Ok(Self {
            stop: Some(stop_tx),
            done: done_rx,
            thread: Some(thread),
            grace: interval + Duration::from_secs(2),
        })
    }
}

/// The sampler thread's name, so a panic hook can tell its panics apart: the
/// hub already records those, once per change.
pub const THREAD_NAME: &str = "gpu-sampler";

impl Drop for Sampler {
    fn drop(&mut self) {
        drop(self.stop.take());
        let Some(thread) = self.thread.take() else {
            return;
        };
        match self.done.recv_timeout(self.grace) {
            Err(RecvTimeoutError::Disconnected) => {
                let _ = thread.join();
            }
            Ok(()) | Err(RecvTimeoutError::Timeout) => {
                // Stuck in a driver call. Leave the thread behind; the process
                // exit that follows ends it.
                tracing::warn!(grace = ?self.grace, "sampler did not stop in time; leaving it");
            }
        }
    }
}

fn tick(hub: &Hub, source: &mut dyn Source) {
    let started = Instant::now();
    let at = now_unix_ms();
    // A panic in a driver binding must not end sampling for good: record it
    // and try again next tick.
    match catch_unwind(AssertUnwindSafe(|| source.sample())) {
        Ok(Ok(collected)) => hub.publish(collected, at, started.elapsed()),
        Ok(Err(SourceError::Unavailable(m))) => hub.record_error(State::Unavailable, m),
        Ok(Err(e @ SourceError::Failed(_))) => hub.record_error(State::Degraded, e.to_string()),
        Err(panic) => {
            let msg = panic
                .downcast_ref::<&str>()
                .map(|s| (*s).to_owned())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".to_owned());
            hub.record_error(State::Degraded, format!("sampler panicked: {msg}"));
        }
    }
}

/// Milliseconds since the Unix epoch.
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::Collected;

    struct Scripted(Vec<Result<Collected, SourceError>>);

    impl Source for Scripted {
        fn sample(&mut self) -> Result<Collected, SourceError> {
            match self.0.pop() {
                Some(r) => r,
                None => panic!("script exhausted"),
            }
        }
    }

    #[test]
    fn records_success_failure_and_panic() {
        let hub = Hub::new(Duration::from_millis(10), 10);
        let mut src = Scripted(vec![
            Err(SourceError::Failed("bad".into())),
            Ok(Collected::default()),
        ]);
        tick(&hub, &mut src);
        assert_eq!(hub.health().state, State::Live);
        tick(&hub, &mut src);
        assert_eq!(hub.health().state, State::Degraded);
        tick(&hub, &mut src); // panics inside the source
        let h = hub.health();
        assert_eq!(h.errors_total, 2);
        assert!(h.last_error.unwrap().contains("panicked"));
    }

    /// Waits up to two seconds for `cond`, so the test does not depend on
    /// timer resolution or machine load.
    fn eventually(cond: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if cond() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        cond()
    }

    #[test]
    fn thread_samples_and_stops_on_drop() {
        struct Empty;
        impl Source for Empty {
            fn sample(&mut self) -> Result<Collected, SourceError> {
                Ok(Collected::default())
            }
        }
        let hub = Hub::new(Duration::from_millis(10), 100);
        let sampler = Sampler::spawn(Arc::clone(&hub), Box::new(Empty)).unwrap();
        assert!(eventually(|| hub.health().samples_total >= 3));
        drop(sampler);
        let n = hub.health().samples_total;
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(hub.health().samples_total, n, "kept sampling after drop");
    }

    #[test]
    fn drop_does_not_wait_forever_for_a_stuck_source() {
        struct Stuck(Arc<std::sync::Barrier>);
        impl Source for Stuck {
            fn sample(&mut self) -> Result<Collected, SourceError> {
                self.0.wait();
                std::thread::sleep(Duration::from_secs(30));
                Ok(Collected::default())
            }
        }
        let hub = Hub::new(Duration::from_millis(10), 10);
        let entered = Arc::new(std::sync::Barrier::new(2));
        let mut sampler =
            Sampler::spawn(Arc::clone(&hub), Box::new(Stuck(Arc::clone(&entered)))).unwrap();
        sampler.grace = Duration::from_millis(100);
        entered.wait();
        let started = Instant::now();
        drop(sampler);
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
