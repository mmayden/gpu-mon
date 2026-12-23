//! Shared start-up for the two gpu-mon programs: settings, logging and the
//! sampler. `gpu-mon` adds a tray icon and a window; `gpu-mon-server` runs
//! headless, in a terminal or under a process supervisor.

pub mod art;

use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clap::Args;
use gpu_mon_core::{Hub, NvmlSource, Sampler};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::EnvFilter;

/// Settings shared by both programs.
#[derive(Debug, Clone, Args)]
pub struct Settings {
    /// Port to serve the dashboard on (loopback only).
    #[arg(long, default_value_t = gpu_mon_web::DEFAULT_PORT, env = "GPU_MON_PORT",
        value_parser = clap::value_parser!(u16).range(1..))]
    pub port: u16,

    /// Milliseconds between samples.
    #[arg(long, default_value_t = 1000, value_parser = clap::value_parser!(u64).range(250..=10_000))]
    pub interval_ms: u64,

    /// Minutes of history kept in memory for the charts.
    #[arg(long, default_value_t = 15, value_parser = clap::value_parser!(u64).range(1..=60))]
    pub history_minutes: u64,
}

impl Settings {
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/", self.port)
    }

    fn history_len(&self) -> usize {
        usize::try_from(self.history_minutes * 60_000 / self.interval_ms).unwrap_or(usize::MAX)
    }

    /// Creates the hub and starts sampling the GPU into it.
    pub fn start_sampling(&self) -> std::io::Result<(Arc<Hub>, Sampler)> {
        let hub = Hub::new(Duration::from_millis(self.interval_ms), self.history_len());
        let sampler = Sampler::spawn(Arc::clone(&hub), Box::new(NvmlSource::new()))?;
        Ok((hub, sampler))
    }
}

/// Where the desktop app writes its logs: `%LOCALAPPDATA%\gpu-mon\data\logs`.
pub fn log_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "gpu-mon").map(|d| d.data_local_dir().join("logs"))
}

/// Where the desktop window keeps its browser profile.
pub fn webview_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "gpu-mon").map(|d| d.data_local_dir().join("webview"))
}

fn filter() -> EnvFilter {
    EnvFilter::try_from_env("GPU_MON_LOG").unwrap_or_else(|_| EnvFilter::new("info"))
}

/// Logs to standard error (the headless server). Colour only on a terminal,
/// so a supervisor's log file gets plain text.
pub fn init_stderr_logging() {
    tracing_subscriber::fmt()
        .with_env_filter(filter())
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(std::io::stderr)
        .init();
    log_panics();
}

/// Logs to daily files, keeping a week (the desktop app has no console).
/// Falls back to standard error if the folder cannot be created, and then
/// returns `None`. Keep the guard alive until exit and drop it last: dropping
/// it flushes the log writer.
pub fn init_file_logging() -> Option<WorkerGuard> {
    let appender = log_dir().and_then(|dir| {
        tracing_appender::rolling::Builder::new()
            .rotation(tracing_appender::rolling::Rotation::DAILY)
            .filename_prefix("gpu-mon")
            .filename_suffix("log")
            .max_log_files(7)
            .build(dir)
            .ok()
    });
    let guard = if let Some(appender) = appender {
        let (writer, guard) = tracing_appender::non_blocking(appender);
        tracing_subscriber::fmt()
            .with_env_filter(filter())
            .with_ansi(false)
            .with_writer(writer)
            .init();
        Some(guard)
    } else {
        tracing_subscriber::fmt()
            .with_env_filter(filter())
            .with_ansi(false)
            .with_writer(std::io::stderr)
            .init();
        tracing::warn!("could not open the log folder; logging to standard error");
        None
    };
    log_panics();
    guard
}

/// Sends panic messages to the log as well, so a crash in a program with no
/// console leaves a trace. Panics on the sampler thread are left to the hub,
/// which records them and logs each new one once.
fn log_panics() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().name() == Some(gpu_mon_core::SAMPLER_THREAD_NAME) {
            return;
        }
        tracing::error!(%info, "panic");
        default(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        settings: Settings,
    }

    #[test]
    fn defaults_and_history_length() {
        let cli = Cli::parse_from(["x"]);
        assert_eq!(cli.settings.port, gpu_mon_web::DEFAULT_PORT);
        assert_eq!(cli.settings.history_len(), 900);
        assert_eq!(cli.settings.url(), "http://127.0.0.1:7420/");
    }

    #[test]
    fn rejects_out_of_range_interval() {
        assert!(Cli::try_parse_from(["x", "--interval-ms", "10"]).is_err());
        assert!(Cli::try_parse_from(["x", "--port", "0"]).is_err());
        assert!(Cli::try_parse_from(["x", "--history-minutes", "0"]).is_err());
        let cli = Cli::parse_from(["x", "--interval-ms", "500", "--history-minutes", "5"]);
        assert_eq!(cli.settings.history_len(), 600);
    }
}
