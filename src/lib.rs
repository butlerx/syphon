//! syphon accepts graphite, Prometheus, OpenTelemetry, OpenMetrics and StatsD
//! metrics traffic and routes it on.
//!
//! Receivers parse traffic into metrics and broadcast them. Every uploader gets
//! every metric, keeps those matching its pattern and sends them on.

mod config;
mod error;
mod http;
mod metric;
mod openmetrics;
mod otlp;
mod proto;
mod receiver;
mod stats;
mod uploader;

use std::{sync::Arc, time::Duration};

use tokio::{sync::broadcast, task::JoinSet};
use tokio_util::sync::CancellationToken;

pub use config::{Config, DEFAULT_CONFIG};
pub use error::Error;

/// Metrics a slow uploader can fall behind before it starts dropping them.
const CHANNEL_CAPACITY: usize = 64 * 1024;

/// Run until `shutdown` is cancelled, then let uploaders send what's queued.
///
/// # Errors
///
/// Fails if the config is invalid or a receiver can't start, such as when its
/// address is already in use.
pub async fn run(config: Config, shutdown: CancellationToken) -> Result<(), Error> {
    let stats = Arc::new(stats::Stats::default());
    let uploaders = uploader::build(&config.uploader, &stats, &shutdown).await?;
    let metric_endpoint = uploader::endpoint(&config.metric.endpoint, &stats)?;
    let shutdown_timeout = config.shutdown_timeout;
    if uploaders.is_empty() {
        tracing::warn!("no uploaders enabled: received metrics go nowhere");
    }

    let (sender, _) = broadcast::channel(CHANNEL_CAPACITY);
    let mut uploader_tasks = JoinSet::new();
    for uploader in uploaders {
        uploader.spawn(&sender, &mut uploader_tasks);
    }

    // Internal metrics go to their own endpoint if one is set, else through the pipeline.
    let stats_sender = match metric_endpoint {
        Some(endpoint) => {
            let (own, _) = broadcast::channel(CHANNEL_CAPACITY);
            endpoint.spawn(&own, &mut uploader_tasks);
            own
        }
        None => sender.clone(),
    };
    let stats_task = tokio::spawn(report_stats(
        Arc::clone(&stats),
        stats::expand_prefix(&config.metric.prefix),
        config.metric.interval,
        stats_sender,
        shutdown.clone(),
    ));

    let mut receivers = receiver::spawn(&config, &sender, &stats, &shutdown);
    drop(sender);
    let result = supervise(&mut receivers, &shutdown).await;

    // Receivers and the stats reporter hold the last senders. Once they finish,
    // the channels close and each uploader drains its queue and returns.
    shutdown.cancel();
    let drain = async {
        receivers.join_all().await;
        if let Err(err) = stats_task.await {
            tracing::error!(error = %err, "stats reporter failed");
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

/// Send the counters every `interval`, and once more on shutdown.
async fn report_stats(
    stats: Arc<stats::Stats>,
    prefix: String,
    interval: Duration,
    sender: receiver::Sender,
    shutdown: CancellationToken,
) {
    let mut ticker = tokio::time::interval(interval);
    ticker.tick().await;
    loop {
        let stop = tokio::select! {
            () = shutdown.cancelled() => true,
            _ = ticker.tick() => false,
        };
        stats
            .report(&prefix, metric::now())
            .into_iter()
            .for_each(|m| {
                let _ = sender.send(Arc::new(m));
            });
        if stop {
            return;
        }
    }
}
