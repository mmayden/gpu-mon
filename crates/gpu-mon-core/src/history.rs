//! Fixed-size in-memory history of samples.
//!
//! The dashboard is for "what is happening right now", so history lives only in
//! memory and is bounded: memory use is fixed no matter how long the app runs.
//! Long-term history is the job of an outside time-series database scraping the
//! `/metrics` endpoint.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::model::Sample;

#[derive(Debug)]
pub struct History {
    samples: VecDeque<Arc<Sample>>,
    capacity: usize,
}

impl History {
    /// Creates a history holding at most `capacity` samples (at least 1).
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            samples: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    pub fn push(&mut self, sample: Arc<Sample>) {
        if self.samples.len() == self.capacity {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    pub fn latest(&self) -> Option<Arc<Sample>> {
        self.samples.back().cloned()
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Samples taken at or after `since_unix_ms`, oldest first.
    pub fn since(&self, since_unix_ms: u64) -> Vec<Arc<Sample>> {
        // The hub keeps samples in time order (it clamps clock steps), so
        // the first one in range can be found by bisection.
        let start = self
            .samples
            .partition_point(|s| s.at_unix_ms < since_unix_ms);
        self.samples.range(start..).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(seq: u64, at: u64) -> Arc<Sample> {
        Arc::new(Sample {
            seq,
            at_unix_ms: at,
            took_ms: 0,
            gpus: Vec::new(),
            per_app_error: None,
        })
    }

    #[test]
    fn drops_oldest_when_full() {
        let mut h = History::new(3);
        for i in 1..=5 {
            h.push(sample(i, i * 1000));
        }
        assert_eq!(h.len(), 3);
        let seqs: Vec<u64> = h.since(0).iter().map(|s| s.seq).collect();
        assert_eq!(seqs, vec![3, 4, 5]);
        assert_eq!(h.latest().unwrap().seq, 5);
    }

    #[test]
    fn since_selects_window() {
        let mut h = History::new(10);
        for i in 1..=5 {
            h.push(sample(i, i * 1000));
        }
        let seqs: Vec<u64> = h.since(3000).iter().map(|s| s.seq).collect();
        assert_eq!(seqs, vec![3, 4, 5]);
        assert_eq!(h.since(9000).len(), 0);
    }

    #[test]
    fn zero_capacity_is_clamped() {
        let mut h = History::new(0);
        h.push(sample(1, 1));
        h.push(sample(2, 2));
        assert_eq!(h.len(), 1);
        assert_eq!(h.capacity(), 1);
    }
}
