// BLACKER - microstructure
// Copyright (C) 2026 Juan José Caballero Rey
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation version 3 of the License.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program. If not, see <https://www.gnu.org/licenses/>.

use anyhow::{Context, Result, anyhow};
use ingestor::{
    config::Config,
    health::{self, HealthState},
    models::Tick,
    sources::endpoint::get_source_endpoint,
    tasks::{batch_dispatcher, listen_source_ws, pulsar_writer},
};
use pulsar::{ConnectionRetryOptions, OperationRetryOptions, Producer, Pulsar, TokioExecutor};
use rustls::crypto::ring;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::{
    net::TcpListener,
    sync::watch,
    task::JoinSet,
    time::{Duration, sleep, timeout},
};
use tracing::{error, info, warn};

const TICK_QUEUE_CAPACITY: usize = 50_000;
const BATCH_QUEUE_CAPACITY: usize = 8;
const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(30);

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();

    ring::default_provider()
        .install_default()
        .map_err(|_| anyhow!("Failed to install rustls crypto provider"))?;

    let config: Config = Config::from_file()?;
    info!(
        environment = %config.environment,
        source = %config.source,
        symbols = ?config.symbols,
        pulsar_url = %config.pulsar_url,
        health_addr = %config.health_addr,
        "Loaded ingestor configuration"
    );
    get_source_endpoint(&config.source)?;

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let _signal_task = install_shutdown_signals(shutdown_tx.clone())?;

    let health = Arc::new(HealthState::default());
    let health_listener = TcpListener::bind(config.health_addr)
        .await
        .with_context(|| format!("Failed to bind health endpoint at {}", config.health_addr))?;
    let mut health_task = tokio::spawn(health::serve(
        health_listener,
        health.clone(),
        shutdown_rx.clone(),
    ));

    let pulsar_result = tokio::select! {
        biased;
        _ = wait_for_shutdown(&shutdown_rx) => None,
        result = connect_pulsar(&config, &shutdown_rx) => result?,
        result = &mut health_task => {
            return match result {
                Ok(Err(err)) => Err(err.context("Health endpoint failed during startup")),
                Ok(Ok(())) => Err(anyhow!("Health endpoint exited unexpectedly during startup")),
                Err(err) => Err(anyhow!("Health endpoint task failed during startup: {err}")),
            };
        }
    };

    let Some((_pulsar, producers)) = pulsar_result else {
        let _ = health_task.await;
        info!("Shutdown requested before Pulsar became available");
        return Ok(());
    };
    health.set_pulsar_ready(true);

    info!(
        "Ingesting source {}, symbols {}, publishing to Pulsar",
        config.source,
        config.symbols.join(",")
    );

    let (tick_tx, tick_rx) = async_channel::bounded::<Tick>(TICK_QUEUE_CAPACITY);
    let (batch_tx, batch_rx) = async_channel::bounded::<Vec<Tick>>(BATCH_QUEUE_CAPACITY);

    let mut tasks: JoinSet<Result<()>> = JoinSet::new();
    tasks.spawn(async move { health_task.await.context("Health endpoint task panicked")? });

    tasks.spawn(listen_source_ws::run(
        tick_tx,
        config.source,
        config.symbols.join(","),
        shutdown_rx.clone(),
        health.clone(),
    ));

    tasks.spawn(batch_dispatcher::run(
        tick_rx,
        batch_tx,
        shutdown_rx.clone(),
    ));

    tasks.spawn(pulsar_writer::run(
        producers,
        batch_rx,
        health.clone(),
        shutdown_rx.clone(),
    ));

    let mut shutdown_rx = shutdown_rx;
    let mut task_error = None;
    tokio::select! {
        _ = shutdown_rx.changed() => {
            info!("Shutdown requested; draining in-memory batches");
        }
        result = tasks.join_next() => {
            match result {
                Some(Ok(Ok(()))) if *shutdown_rx.borrow() => {}
                Some(Ok(Ok(()))) => {
                    task_error = Some(anyhow!("Critical task exited unexpectedly"));
                }
                Some(Ok(Err(err))) => {
                    task_error = Some(err.context("Critical task failed"));
                }
                Some(Err(err)) => {
                    task_error = Some(anyhow!("Critical task panicked or was cancelled: {err}"));
                }
                None => {}
            }
        }
    }

    health.set_source_ready(false);
    health.set_pulsar_ready(false);
    let _ = shutdown_tx.send(true);
    match timeout(SHUTDOWN_DRAIN_TIMEOUT, async {
        while let Some(result) = tasks.join_next().await {
            match result {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    if task_error.is_none() {
                        task_error = Some(err.context("Task failed while draining"));
                    } else {
                        error!("Task failed while draining: {err:#}");
                    }
                }
                Err(err) => {
                    if task_error.is_none() {
                        task_error = Some(anyhow!("Task panicked while draining: {err}"));
                    } else {
                        error!("Task panicked while draining: {err}");
                    }
                }
            }
        }
    })
    .await
    {
        Ok(()) => {}
        Err(_) => {
            error!(
                timeout_secs = SHUTDOWN_DRAIN_TIMEOUT.as_secs(),
                "Graceful drain timed out; aborting remaining tasks"
            );
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
            if task_error.is_none() {
                task_error = Some(anyhow!("Timed out draining tasks during shutdown"));
            }
        }
    }

    if let Some(err) = task_error {
        return Err(err);
    }

    Ok(())
}

async fn connect_pulsar(
    config: &Config,
    shutdown: &watch::Receiver<bool>,
) -> Result<
    Option<(
        Pulsar<TokioExecutor>,
        HashMap<String, Producer<TokioExecutor>>,
    )>,
> {
    let mut retry_delay = Duration::from_secs(1);

    loop {
        if *shutdown.borrow() {
            return Ok(None);
        }

        let builder = Pulsar::builder(&config.pulsar_url, TokioExecutor)
            .with_connection_retry_options(ConnectionRetryOptions {
                min_backoff: Duration::from_millis(500),
                max_backoff: Duration::from_secs(30),
                // Keep below 32: the Pulsar client logs `2u32.pow(retries)`.
                max_retries: 30,
                connection_timeout: Duration::from_secs(10),
                keep_alive: Duration::from_secs(30),
                connection_max_idle: Duration::from_secs(120),
            })
            .with_operation_retry_options(OperationRetryOptions::default());
        let attempt = async {
            let pulsar: Pulsar<TokioExecutor> = builder.build().await?;
            let producers =
                pulsar_writer::create_producers(&pulsar, &config.source, &config.symbols).await?;
            Ok::<_, anyhow::Error>((pulsar, producers))
        };

        tokio::select! {
            biased;
            _ = wait_for_shutdown(shutdown) => return Ok(None),
            result = attempt => match result {
                Ok(client_and_producers) => return Ok(Some(client_and_producers)),
                Err(err) => {
                    warn!(
                        error = %err,
                        retry_secs = retry_delay.as_secs(),
                        "Could not connect to Pulsar or create producers; retrying"
                    );
                }
            }
        }

        let jitter_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_millis()
            % 1_000;
        let delay = retry_delay + Duration::from_millis(u64::from(jitter_ms));
        tokio::select! {
            _ = wait_for_shutdown(shutdown) => return Ok(None),
            _ = sleep(delay) => {}
        }
        retry_delay = (retry_delay * 2).min(Duration::from_secs(30));
    }
}

async fn wait_for_shutdown(shutdown: &watch::Receiver<bool>) {
    let mut receiver = shutdown.clone();
    if *receiver.borrow() {
        return;
    }
    let _ = receiver.changed().await;
}

fn install_shutdown_signals(shutdown: watch::Sender<bool>) -> Result<tokio::task::JoinHandle<()>> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};

        let mut terminate =
            signal(SignalKind::terminate()).context("Failed to register SIGTERM handler")?;
        let mut interrupt =
            signal(SignalKind::interrupt()).context("Failed to register SIGINT handler")?;
        Ok(tokio::spawn(async move {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = interrupt.recv() => {}
            }
            info!("Received shutdown signal");
            let _ = shutdown.send(true);
        }))
    }

    #[cfg(not(unix))]
    {
        Ok(tokio::spawn(async move {
            match tokio::signal::ctrl_c().await {
                Ok(()) => {
                    info!("Received shutdown signal");
                    let _ = shutdown.send(true);
                }
                Err(err) => {
                    error!("Failed to listen for Ctrl-C: {err}");
                    let _ = shutdown.send(true);
                }
            }
        }))
    }
}
