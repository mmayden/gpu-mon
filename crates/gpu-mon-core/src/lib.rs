//! GPU sampling, data model and in-memory history for gpu-mon.
//!
//! A [`Sampler`] thread pulls a [`Sample`] from a [`Source`] once per interval and
//! publishes it to the [`Hub`], which keeps a bounded history, tracks collector
//! health and notifies subscribers.

pub mod history;
pub mod hub;
pub mod model;
pub mod procs;
pub mod sampler;
pub mod source;

pub use hub::{Health, Hub, State};
pub use model::{ClockLimit, EngineKind, GpuInfo, GpuProcess, GpuReading, GpuSample, Sample};
pub use sampler::{Sampler, THREAD_NAME as SAMPLER_THREAD_NAME, now_unix_ms};
pub use source::{Collected, NvmlSource, Source, SourceError};
