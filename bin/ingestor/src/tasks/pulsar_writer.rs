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

use crate::health::HealthState;
use crate::models::Tick;
use anyhow::{Context, Result, anyhow};
use async_channel::Receiver;
use pulsar::{
    Error as PulsarError, Producer, Pulsar, SerializeMessage, TokioExecutor, error::ProducerError,
    producer,
};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::watch,
    time::{Duration, Instant, sleep, sleep_until, timeout, timeout_at},
};
use tracing::{debug, info, warn};

const PULSAR_DRAIN_TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Clone, Serialize)]
struct TickBatchMessage {
    ticks: Vec<Tick>,
}

impl SerializeMessage for TickBatchMessage {
    fn serialize_message(input: Self) -> std::result::Result<producer::Message, PulsarError> {
        let payload =
            rmp_serde::to_vec(&input).map_err(|error| PulsarError::Custom(error.to_string()))?;

        Ok(producer::Message {
            payload,
            ..Default::default()
        })
    }
}

/// Creates one producer per symbol, using the topic naming convention shared
/// with the rest of the application: `ticks-{source}-{symbol}`.
pub async fn create_producers(
    pulsar: &Pulsar<TokioExecutor>,
    source: &str,
    symbols: &[String],
) -> Result<HashMap<String, Producer<TokioExecutor>>> {
    let mut producers = HashMap::with_capacity(symbols.len());

    for symbol in symbols {
        let topic = format!("persistent://public/default/ticks-{source}-{symbol}");
        let producer = pulsar
            .producer()
            .with_topic(topic)
            .build()
            .await
            .with_context(|| format!("Failed to create Pulsar producer for {symbol}"))?;
        producers.insert(symbol.clone(), producer);
    }

    Ok(producers)
}

/// Routes each incoming batch to its symbol producer. Transient publish and
/// acknowledgement failures are retried; the merger deduplicates any
/// republishing after an acknowledgement was lost.
pub async fn run(
    mut producers: HashMap<String, Producer<TokioExecutor>>,
    batch_rx: Receiver<Vec<Tick>>,
    health: Arc<HealthState>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()> {
    let mut drain_deadline = None;
    loop {
        if *shutdown.borrow() && drain_deadline.is_none() {
            drain_deadline = Some(Instant::now() + PULSAR_DRAIN_TIMEOUT);
        }

        let Ok(batch) = batch_rx.recv().await else {
            info!("Batch channel closed; Pulsar writer drained");
            health.set_pulsar_ready(false);
            close_producers(&mut producers).await;
            return Ok(());
        };

        let mut ticks_by_symbol: HashMap<String, Vec<Tick>> = HashMap::new();
        for tick in batch {
            ticks_by_symbol
                .entry(tick.symbol.clone())
                .or_default()
                .push(tick);
        }

        for (symbol, ticks) in ticks_by_symbol {
            let producer = producers
                .get_mut(&symbol)
                .with_context(|| format!("No Pulsar producer configured for symbol {symbol}"))?;

            debug!("Publishing {} ticks for {symbol}", ticks.len());

            if let Err(err) = publish_with_retry(
                producer,
                &symbol,
                ticks,
                &health,
                &mut shutdown,
                &mut drain_deadline,
            )
            .await
            {
                close_producers(&mut producers).await;
                return Err(err);
            }
        }
    }
}

async fn close_producers(producers: &mut HashMap<String, Producer<TokioExecutor>>) {
    let close_futures = producers
        .iter_mut()
        .map(|(symbol, producer)| async move { (symbol.clone(), producer.close().await) });

    match timeout(
        Duration::from_secs(3),
        futures_util::future::join_all(close_futures),
    )
    .await
    {
        Ok(results) => {
            for (symbol, result) in results {
                if let Err(err) = result {
                    warn!(symbol, error = %err, "Failed to close Pulsar producer cleanly");
                }
            }
        }
        Err(_) => warn!("Timed out closing Pulsar producers"),
    }
}

async fn publish_with_retry(
    producer: &mut Producer<TokioExecutor>,
    symbol: &str,
    ticks: Vec<Tick>,
    health: &HealthState,
    shutdown: &mut watch::Receiver<bool>,
    drain_deadline: &mut Option<Instant>,
) -> Result<()> {
    let message = TickBatchMessage { ticks };
    let mut retry_delay = Duration::from_millis(250);

    loop {
        if *shutdown.borrow() && drain_deadline.is_none() {
            *drain_deadline = Some(Instant::now() + PULSAR_DRAIN_TIMEOUT);
        }

        let publish = async {
            match producer
                .send_non_blocking(message.clone())
                .await
                .with_context(|| format!("Failed to publish ticks for {symbol}"))
            {
                Ok(delivery) => delivery.await.with_context(|| {
                    format!("Failed to receive Pulsar acknowledgement for {symbol}")
                }),
                Err(err) => Err(err),
            }
        };

        let publish_result = if let Some(deadline) = *drain_deadline {
            match timeout_at(deadline, publish).await {
                Ok(result) => result,
                Err(_) => {
                    return Err(anyhow!(
                        "Timed out draining Pulsar batch for {symbol} during shutdown"
                    ));
                }
            }
        } else {
            tokio::select! {
                biased;
                _ = shutdown.changed() => {
                    *drain_deadline = Some(Instant::now() + PULSAR_DRAIN_TIMEOUT);
                    continue;
                }
                result = publish => result,
            }
        };

        match publish_result {
            Ok(_) => {
                if !*shutdown.borrow() {
                    health.set_pulsar_ready(true);
                }
                return Ok(());
            }
            Err(err) => {
                health.set_pulsar_ready(false);
                if is_terminal_producer_error(&err) {
                    return Err(err);
                }
                warn!(
                    symbol,
                    error = %err,
                    retry_ms = retry_delay.as_millis(),
                    "Pulsar publish failed; retaining and retrying the batch"
                );
            }
        }

        let jitter_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_millis()
            % 500;
        let delay = retry_delay + Duration::from_millis(u64::from(jitter_ms));
        if let Some(deadline) = *drain_deadline {
            if Instant::now() >= deadline {
                return Err(anyhow!(
                    "Timed out retrying Pulsar batch for {symbol} during shutdown"
                ));
            }
            tokio::select! {
                _ = sleep(delay) => {}
                _ = sleep_until(deadline) => {
                    return Err(anyhow!(
                        "Timed out retrying Pulsar batch for {symbol} during shutdown"
                    ));
                }
            }
        } else {
            tokio::select! {
                _ = sleep(delay) => {}
                _ = shutdown.changed() => {
                    *drain_deadline = Some(Instant::now() + PULSAR_DRAIN_TIMEOUT);
                }
            }
        }
        retry_delay = (retry_delay * 2).min(Duration::from_secs(30));
    }
}

fn is_terminal_producer_error(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<PulsarError>(),
        Some(PulsarError::Producer(
            ProducerError::Fenced | ProducerError::Closed
        ))
    )
}
