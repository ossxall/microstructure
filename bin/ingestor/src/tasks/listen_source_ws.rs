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

use crate::{
    health::HealthState,
    models::Tick,
    sources::endpoint::{
        get_source_endpoint, parse_source_trade, parse_subscription_ack, prepare_source_endpoint,
    },
};
use anyhow::{Context, Result, anyhow};
use async_channel::Sender;
use futures_util::{SinkExt, StreamExt};
use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::watch,
    time::{Instant as TokioInstant, interval, sleep, sleep_until, timeout},
};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};
use tracing::{debug, error, info, warn};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const SUBSCRIPTION_ACK_TIMEOUT: Duration = Duration::from_secs(30);
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);
const PONG_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_WS_MESSAGE_SIZE: usize = 8 * 1024 * 1024;
const MAX_RECONNECT_BACKOFF: Duration = Duration::from_secs(30);

/// Connects to a source, verifies subscriptions, and streams normalized ticks.
async fn run_connection(
    tx: Sender<Tick>,
    source: &str,
    symbols: &str,
    shutdown: &mut watch::Receiver<bool>,
    health: &HealthState,
) -> Result<()> {
    let source_url = get_source_endpoint(source)?;
    info!("Connecting to source {source}");

    let ws_config = WebSocketConfig::default().max_message_size(Some(MAX_WS_MESSAGE_SIZE));
    let (ws_stream, _) = tokio::select! {
        biased;
        _ = wait_for_shutdown(shutdown) => return Ok(()),
        result = timeout(
            CONNECT_TIMEOUT,
            connect_async_with_config(source_url, Some(ws_config), true)
        ) => result
            .context("Timed out connecting to source")??
    };
    let (mut write, mut read) = ws_stream.split();

    info!("Connected to source {source}");
    tokio::select! {
        biased;
        _ = wait_for_shutdown(shutdown) => return Ok(()),
        result = prepare_source_endpoint(source, symbols, &mut write) => result?,
    }

    let mut pending_subscriptions: HashSet<String> = if source == "binance" {
        HashSet::from(["*".to_string()])
    } else {
        symbols
            .split(',')
            .map(str::trim)
            .filter(|symbol| !symbol.is_empty())
            .map(str::to_string)
            .collect()
    };
    let expected_symbols: HashSet<String> = symbols
        .split(',')
        .map(str::trim)
        .filter(|symbol| !symbol.is_empty())
        .map(str::to_string)
        .collect();
    let subscription_deadline = TokioInstant::now() + SUBSCRIPTION_ACK_TIMEOUT;

    let mut heartbeat = tokio::time::interval(HEARTBEAT_INTERVAL);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    heartbeat.tick().await; // The first interval tick is immediate.
    let mut stats = interval(Duration::from_secs(60));
    stats.tick().await;
    let mut pong_deadline = Box::pin(sleep(Duration::from_secs(24 * 60 * 60)));
    let mut awaiting_pong = false;
    let mut ping_sequence = 0_u64;
    let mut expected_pong: Option<Vec<u8>> = None;
    let mut forwarded_ticks = 0_u64;

    info!(
        "Waiting for {} source subscription acknowledgement(s)",
        pending_subscriptions.len()
    );

    loop {
        tokio::select! {
            biased;
            _ = wait_for_shutdown(shutdown) => {
                health.set_source_ready(false);
                let _ = timeout(Duration::from_secs(2), write.send(Message::Close(None))).await;
                return Ok(());
            }
            _ = &mut pong_deadline, if awaiting_pong => {
                return Err(anyhow!("Source did not answer the WebSocket heartbeat"));
            }
            _ = sleep_until(subscription_deadline), if !pending_subscriptions.is_empty() => {
                return Err(anyhow!(
                    "Timed out waiting for subscription acknowledgements: {}",
                    pending_subscriptions.iter().cloned().collect::<Vec<_>>().join(",")
                ));
            }
            _ = heartbeat.tick() => {
                if awaiting_pong {
                    return Err(anyhow!("Source did not answer the WebSocket heartbeat"));
                }
                ping_sequence = ping_sequence.wrapping_add(1);
                let payload = ping_sequence.to_be_bytes().to_vec();
                write.send(Message::Ping(payload.clone().into())).await?;
                expected_pong = Some(payload);
                awaiting_pong = true;
                pong_deadline
                    .as_mut()
                    .reset(TokioInstant::now() + PONG_TIMEOUT);
            }
            _ = stats.tick() => {
                info!(
                    source,
                    forwarded_ticks,
                    tick_queue_depth = tx.len(),
                    pending_subscriptions = pending_subscriptions.len(),
                    "Ingestor source health"
                );
                forwarded_ticks = 0;
            }
            message = read.next() => {
                let Some(message) = message else {
                    info!("WebSocket stream ended");
                    return Ok(());
                };

                match message? {
                    Message::Text(text) => {
                        if let Some(acknowledged) = parse_subscription_ack(source, &text)
                            && pending_subscriptions.remove(&acknowledged)
                        {
                            info!(
                                remaining = pending_subscriptions.len(),
                                "Source subscription acknowledged"
                            );
                            if pending_subscriptions.is_empty() {
                                health.set_source_ready(true);
                            }
                        }

                        let ticks = parse_source_trade(source, &text)?;
                        for tick in ticks {
                            if !expected_symbols.contains(&tick.symbol) {
                                warn!(
                                    symbol = %tick.symbol,
                                    "Ignoring tick for a symbol that was not configured"
                                );
                                continue;
                            }
                            tokio::select! {
                                biased;
                                _ = wait_for_shutdown(shutdown) => {
                                    health.set_source_ready(false);
                                    return Ok(());
                                }
                                result = tx.send(tick) => {
                                    result.context("Tick dispatcher channel closed")?;
                                }
                            }
                            forwarded_ticks += 1;
                        }
                    }
                    Message::Ping(_) => {
                        // tungstenite queues the protocol Pong while reading the Ping.
                        write.flush().await?;
                    }
                    Message::Pong(payload)
                        if expected_pong.as_deref() == Some(payload.as_ref()) =>
                    {
                        awaiting_pong = false;
                        expected_pong = None;
                    }
                    Message::Pong(_) => debug!("Ignoring unmatched WebSocket Pong"),
                    Message::Binary(_) => {
                        warn!("Ignoring unexpected binary market-data message");
                    }
                    Message::Close(frame) => {
                        info!(?frame, "WebSocket closed by source");
                        return Ok(());
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Maintains the source connection with capped exponential backoff.
pub async fn run(
    tx: Sender<Tick>,
    source: String,
    symbols: String,
    mut shutdown: watch::Receiver<bool>,
    health: Arc<HealthState>,
) -> Result<()> {
    let mut backoff = Duration::from_secs(1);

    loop {
        if *shutdown.borrow() {
            health.set_source_ready(false);
            return Ok(());
        }

        health.set_source_ready(false);
        let connected_at = Instant::now();
        match run_connection(tx.clone(), &source, &symbols, &mut shutdown, &health).await {
            Ok(()) if *shutdown.borrow() => {
                health.set_source_ready(false);
                return Ok(());
            }
            Ok(()) => {
                health.set_source_ready(false);
                info!("WebSocket disconnected");
            }
            Err(err) => {
                health.set_source_ready(false);
                error!(error = %err, "WebSocket connection failed");
            }
        }

        if connected_at.elapsed() >= Duration::from_secs(60) {
            backoff = Duration::from_secs(1);
        }

        let jitter_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_millis()
            % 1_000;
        let retry_delay = backoff + Duration::from_millis(u64::from(jitter_ms));
        info!(retry_ms = retry_delay.as_millis(), "Reconnecting to source");

        tokio::select! {
            _ = wait_for_shutdown(&mut shutdown) => return Ok(()),
            _ = sleep(retry_delay) => {}
        }
        backoff = (backoff * 2).min(MAX_RECONNECT_BACKOFF);
    }
}

async fn wait_for_shutdown(shutdown: &mut watch::Receiver<bool>) {
    if *shutdown.borrow() {
        return;
    }
    let _ = shutdown.changed().await;
}
