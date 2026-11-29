// BLACKER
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

use crate::models::Tick;
use anyhow::Result;
use async_channel::{Receiver, Sender};
use std::time::Duration;
use tokio::{
    sync::watch,
    time::{Instant, sleep_until},
};
use tracing::info;

const MAX_BATCH_SIZE: usize = 10_000;
const MAX_BATCH_AGE: Duration = Duration::from_millis(250);

/// Collects incoming ticks into batches and dispatches them when either:
/// - the batch reaches `MAX_BATCH_SIZE`, or
/// - the batch age reaches `MAX_BATCH_AGE`.
///
/// On shutdown or input closure, queued ticks and the current batch are drained.
pub async fn run(
    tick_rx: Receiver<Tick>,
    batch_tx: Sender<Vec<Tick>>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()> {
    let mut batch: Vec<Tick> = Vec::with_capacity(MAX_BATCH_SIZE);
    let mut batch_deadline: Option<Instant> = None;
    let mut stopping = *shutdown.borrow();

    loop {
        let idle_deadline = Instant::now() + Duration::from_secs(24 * 60 * 60);
        tokio::select! {
            _ = shutdown.changed(), if !stopping => {
                stopping = true;
            }
            _ = sleep_until(batch_deadline.unwrap_or(idle_deadline)), if batch_deadline.is_some() => {
                if !batch.is_empty() {
                    info!("Dispatching batch (timeout): {} ticks", batch.len());
                    batch_tx.send(std::mem::take(&mut batch)).await?;
                    batch = Vec::with_capacity(MAX_BATCH_SIZE);
                }
                batch_deadline = None;
            }
            result = tick_rx.recv() => {
                match result {
                    Ok(tick) => {
                        if batch.is_empty() {
                            batch_deadline = Some(Instant::now() + MAX_BATCH_AGE);
                        }
                        batch.push(tick);
                    }
                    Err(_) => {
                        if !batch.is_empty() {
                            info!("Flushing final batch: {} ticks", batch.len());
                            batch_tx.send(batch).await?;
                        }
                        return Ok(());
                    }
                }

                if batch.len() >= MAX_BATCH_SIZE {
                    info!("Dispatching batch: {} ticks", batch.len());
                    batch_tx.send(std::mem::take(&mut batch)).await?;
                    batch = Vec::with_capacity(MAX_BATCH_SIZE);
                    batch_deadline = None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::run;
    use crate::models::Tick;
    use async_channel::bounded;
    use tokio::sync::watch;

    fn tick(id: &str) -> Tick {
        Tick {
            source: "binance".to_string(),
            symbol: "BTCUSDT".to_string(),
            id: id.to_string(),
            time: 1,
            price: 1,
            qty: 1,
            is_buyer_maker: 0,
            time_us: 1_000,
        }
    }

    #[tokio::test]
    async fn flushes_pending_ticks_when_source_channel_closes() {
        let (tick_tx, tick_rx) = bounded(4);
        let (batch_tx, batch_rx) = bounded(1);
        let (_shutdown_tx, shutdown_rx) = watch::channel(false);

        let dispatcher = tokio::spawn(run(tick_rx, batch_tx, shutdown_rx));
        tick_tx.send(tick("1")).await.unwrap();
        tick_tx.send(tick("2")).await.unwrap();
        drop(tick_tx);

        dispatcher.await.unwrap().unwrap();
        let batch = batch_rx.recv().await.unwrap();
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[0].id, "1");
        assert_eq!(batch[1].id, "2");
    }

    #[tokio::test]
    async fn shutdown_drains_ticks_queued_before_the_source_stops() {
        let (tick_tx, tick_rx) = bounded(4);
        let (batch_tx, batch_rx) = bounded(1);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let dispatcher = tokio::spawn(run(tick_rx, batch_tx, shutdown_rx));
        tick_tx.send(tick("queued")).await.unwrap();
        shutdown_tx.send(true).unwrap();
        drop(tick_tx);

        dispatcher.await.unwrap().unwrap();
        let batch = batch_rx.recv().await.unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].id, "queued");
    }
}
