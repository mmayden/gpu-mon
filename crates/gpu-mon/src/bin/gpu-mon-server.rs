//! Headless gpu-mon: samples the GPU and serves the dashboard, metrics and
//! health check on loopback until Ctrl+C. Logs go to standard error. To run it
//! in the background, use a process supervisor or Task Scheduler; it is not a
//! Windows service by itself.

use std::process::ExitCode;

use clap::Parser;
use gpu_mon::Settings;
use gpu_mon_web::ClaimError;

/// Live GPU monitor, headless. Open the printed address in a browser.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    #[command(flatten)]
    settings: Settings,
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    gpu_mon::init_stderr_logging();
    let s = cli.settings;

    let listener = match gpu_mon_web::claim(s.port).await {
        Ok(l) => l,
        Err(ClaimError::GpuMon) => {
            tracing::error!(url = %s.url(), "gpu-mon is already running on this port");
            return ExitCode::FAILURE;
        }
        Err(ClaimError::Other) => {
            tracing::error!(
                port = s.port,
                "another program is using this port; pick one with --port"
            );
            return ExitCode::FAILURE;
        }
        Err(ClaimError::Io(e)) => {
            tracing::error!(port = s.port, error = %e, "cannot listen on port");
            return ExitCode::FAILURE;
        }
    };
    let (hub, sampler) = match s.start_sampling() {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(error = %e, "cannot start the sampler thread");
            return ExitCode::FAILURE;
        }
    };
    tracing::info!(url = %s.url(), interval_ms = s.interval_ms, "gpu-mon serving");
    let shutdown = gpu_mon_web::Shutdown::new();
    let router = gpu_mon_web::router(hub, s.port, None, shutdown.signal());
    let server = tokio::spawn(gpu_mon_web::serve(listener, router, shutdown.signal()));
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("shutting down");
    // Open dashboard tabs end with the signal, so this returns promptly.
    shutdown.trigger();
    let result = server
        .await
        .unwrap_or_else(|e| Err(std::io::Error::other(e)));
    drop(sampler);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(error = %e, "server stopped with an error");
            ExitCode::FAILURE
        }
    }
}
