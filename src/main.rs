use std::{path::PathBuf, process::ExitCode};

use clap::{ArgAction, Parser};
use tokio_util::sync::CancellationToken;

/// Versatile metrics processor, proxy and forwarder.
///
/// syphon accepts graphite (TCP, UDP or snooped from live UDP traffic), Prometheus
/// remote write, OTLP, OpenMetrics, StatsD and files, and forwards metrics as
/// graphite, carbon-clickhouse gRPC, OTLP, OpenMetrics, StatsD, a scrape endpoint
/// or files.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Config file to load.
    #[arg(short, long, default_value = "configs/config.toml")]
    config: PathBuf,
    /// Print the default config and exit.
    #[arg(short, long)]
    print: bool,
    /// More logging: -v for debug, -vv for trace. `RUST_LOG` overrides.
    #[arg(short, action = ArgAction::Count, conflicts_with = "quiet")]
    verbose: u8,
    /// Only log errors.
    #[arg(short)]
    quiet: bool,
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    if cli.print {
        print!("{}", syphon::DEFAULT_CONFIG);
        return ExitCode::SUCCESS;
    }
    let level = match (cli.quiet, cli.verbose) {
        (true, _) => log::LevelFilter::Error,
        (false, 0) => log::LevelFilter::Info,
        (false, 1) => log::LevelFilter::Debug,
        (false, _) => log::LevelFilter::Trace,
    };
    env_logger::Builder::new()
        .filter_level(level)
        .parse_default_env()
        .init();

    let result = match syphon::Config::load(&cli.config) {
        Ok(config) => {
            let shutdown = CancellationToken::new();
            tokio::spawn(stop_on_signal(shutdown.clone()));
            syphon::run(config, shutdown).await
        }
        Err(err) => Err(err),
    };
    result.map_or_else(
        |err| {
            log::error!("{err}");
            ExitCode::FAILURE
        },
        |()| ExitCode::SUCCESS,
    )
}

/// Cancel on Ctrl-C or, on Unix, SIGTERM.
async fn stop_on_signal(shutdown: CancellationToken) {
    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("installing a SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        () = terminate => {}
    }
    log::info!("shutting down");
    shutdown.cancel();
}
