//! syphon accepts graphite, Prometheus, OpenTelemetry, OpenMetrics and StatsD
//! metrics traffic and routes it on.
//!
//! Receivers parse traffic into metrics and broadcast them. Every uploader gets
//! every metric, keeps those matching its pattern and sends them on.

mod channel;
mod config;
mod error;
mod format;
mod http;
mod metric;
mod receiver;
mod telemetry;
mod uploader;

use std::{sync::Arc, time::Duration};

use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

pub use config::{Config, DEFAULT_CONFIG};
pub use error::Error;

/// Run until `shutdown` is cancelled, then let uploaders send what's queued.
///
/// # Errors
///
/// Fails if the config is invalid or a receiver can't start, such as when its
/// address is already in use.
pub async fn run(config: Config, shutdown: CancellationToken) -> Result<(), Error> {
    let telemetry = Arc::new(telemetry::Telemetry::new());
    let uploaders = uploader::build(&config.uploader, "", &telemetry, &shutdown).await?;
    let metric_uploaders =
        uploader::build(&config.metric.uploader, "metric.", &telemetry, &shutdown).await?;
    let shutdown_timeout = config.shutdown_timeout;
    if uploaders.is_empty() {
        tracing::warn!("no uploaders enabled: received metrics go nowhere");
    }

    let mut uploader_tasks = JoinSet::new();
    let sender = uploader::spawn(uploaders, &mut uploader_tasks);

    // Syphon's own metrics go to their own uploaders if any are set, else
    // through the pipeline like any other metric.
    let telemetry_sender = if metric_uploaders.is_empty() {
        sender.clone()
    } else {
        uploader::spawn(metric_uploaders, &mut uploader_tasks)
    };
    let telemetry_task = tokio::spawn(report_telemetry(
        Arc::clone(&telemetry),
        config.metric.interval,
        telemetry_sender,
        shutdown.clone(),
    ));

    let mut receivers = receiver::spawn(&config, &sender, &telemetry, &shutdown);
    drop(sender);
    let result = supervise(&mut receivers, &shutdown).await;

    // Receivers and the telemetry reporter hold the last senders. Once they finish,
    // the channels close and each uploader drains its queue and returns.
    shutdown.cancel();
    let drain = async {
        receivers.join_all().await;
        if let Err(err) = telemetry_task.await {
            tracing::error!(error = %err, "telemetry reporter failed");
        }
        uploader_tasks.join_all().await;
    };
    // One stuck uploader mustn't hold the process past the kill deadline.
    if tokio::time::timeout(shutdown_timeout, drain).await.is_err() {
        tracing::warn!(timeout = ?shutdown_timeout, "shutdown timed out: queued metrics dropped");
    }
    result
}

/// Wait for shutdown, or for a receiver to fail. A receiver that finishes
/// cleanly (the file receiver, after reading) is not a failure.
async fn supervise(
    receivers: &mut JoinSet<Result<(), Error>>,
    shutdown: &CancellationToken,
) -> Result<(), Error> {
    loop {
        tokio::select! {
            () = shutdown.cancelled() => return Ok(()),
            done = receivers.join_next() => match done {
                Some(Ok(Ok(()))) => {}
                Some(Ok(Err(err))) => return Err(err),
                Some(Err(join)) => std::panic::resume_unwind(join.into_panic()),
                None => {
                    shutdown.cancelled().await;
                    return Ok(());
                }
            },
        }
    }
}

/// Send syphon's own metrics every `interval`, and once more on shutdown.
async fn report_telemetry(
    telemetry: Arc<telemetry::Telemetry>,
    interval: Duration,
    sender: channel::Channel,
    shutdown: CancellationToken,
) {
    let mut ticker = tokio::time::interval(interval);
    ticker.tick().await;
    loop {
        let stop = tokio::select! {
            () = shutdown.cancelled() => true,
            _ = ticker.tick() => false,
        };
        sender.send(telemetry.report(metric::now())).await;
        if stop {
            return;
        }
    }
}
