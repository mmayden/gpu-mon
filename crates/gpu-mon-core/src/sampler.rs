//! The sampling thread: asks the source for a sample once per interval and
//! hands the result to the hub.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::hub::{Hub, State};
use crate::source::{Source, SourceError};

/// Running sampler. Dropping it stops the thread and waits for it.
#[derive(Debug)]
pub struct Sampler {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Sampler {
    /// Starts sampling `source` into `hub` on a dedicated thread. NVML and the
    /// Windows counters are blocking calls, so they stay off the async runtime.
    pub fn spawn(hub: Arc<Hub>, mut source: Box<dyn Source>) -> std::io::Result<Self> {
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("gpu-sampler".into())
            .spawn(move || {
                let interval = hub.interval();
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
            thread: Some(thread),
        })
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn tick(hub: &Hub, source: &mut dyn Source) {
    let started = Instant::now();
    let at = now_unix_ms();
    // A panic in a driver binding must not end sampling for good: record it
    // and try again next tick.
    match catch_unwind(AssertUnwindSafe(|| source.sample())) {
        Ok(Ok(gpus)) => hub.publish(gpus, at, started.elapsed()),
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
    use crate::model::GpuSample;
    use std::time::Duration;

    struct Scripted(Vec<Result<Vec<GpuSample>, SourceError>>);

    impl Source for Scripted {
        fn sample(&mut self) -> Result<Vec<GpuSample>, SourceError> {
            match self.0.pop() {
                Some(r) => r,
                None => panic!("script exhausted"),
            }
        }
    }

    #[test]
    fn records_success_failure_and_panic() {
        let hub = Hub::new(Duration::from_millis(10), 10);
        let mut src = Scripted(vec![Err(SourceError::Failed("bad".into())), Ok(Vec::new())]);
        tick(&hub, &mut src);
        assert_eq!(hub.health(now_unix_ms()).state, State::Live);
        tick(&hub, &mut src);
        assert_eq!(hub.health(now_unix_ms()).state, State::Degraded);
        tick(&hub, &mut src); // panics inside the source
        let h = hub.health(now_unix_ms());
        assert_eq!(h.errors_total, 2);
        assert!(h.last_error.unwrap().contains("panicked"));
    }

    #[test]
    fn thread_samples_and_stops_on_drop() {
        struct Empty;
        impl Source for Empty {
            fn sample(&mut self) -> Result<Vec<GpuSample>, SourceError> {
                Ok(Vec::new())
            }
        }
        let hub = Hub::new(Duration::from_millis(5), 100);
        let sampler = Sampler::spawn(Arc::clone(&hub), Box::new(Empty)).unwrap();
        std::thread::sleep(Duration::from_millis(60));
        drop(sampler);
        let n = hub.health(now_unix_ms()).samples_total;
        assert!(n >= 3, "only {n} samples");
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(
            hub.health(now_unix_ms()).samples_total,
            n,
            "kept sampling after drop"
        );
    }
}
