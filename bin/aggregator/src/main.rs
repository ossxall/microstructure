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

mod config;
mod persistence;
mod registry;

use aggregator::bar_store::{BarKey, BarStore};
use aggregator::model;
use aggregator::model::{Bar, Tick, build_bar_for_timeframe};
use anyhow::{Context, Result};
use chrono::Utc;
use config::Config;
use persistence::{BarEvent, PendingEvent};
use pulsar::{Pulsar, TokioExecutor, producer::Producer};
use questdb::QuestDb;
use registry::IdRegistry;
use std::{collections::BTreeMap, fs, sync::Arc, time::Duration};
use tokio::time::{Instant, MissedTickBehavior, interval_at};
use tracing::{debug, error, info};
use tracing_subscriber::EnvFilter;

const MINUTE_MS: u64 = 60_000;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let config = Config::from_file()?;
    fs::create_dir_all(&config.questdb_sf_dir).with_context(|| {
        format!(
            "Failed to create QuestDB store-and-forward directory {}",
            config.questdb_sf_dir.display()
        )
    })?;
    let mut ids = IdRegistry::load(config.id_registry_path.clone())?;
    let bar_store = Arc::new(BarStore::open(
        config.bar_store_dir.clone(),
        config.bar_store_segment_bytes,
    )?);
    let legacy_bar_store = Arc::new(BarStore::open_read_only(
        config.legacy_bar_store_dir.clone(),
        config.bar_store_segment_bytes,
    )?);
    info!(
        directory = %config.bar_store_dir.display(),
        bars = bar_store.len(),
        "Opened mmap Bar store"
    );
    let questdb = connect_questdb(&config).await?;
    let pulsar = Pulsar::builder(&config.pulsar_url, TokioExecutor)
        .build()
        .await
        .context("Failed to connect to Pulsar")?;
    let mut producers = BTreeMap::<String, Producer<TokioExecutor>>::new();

    info!(
        source = %config.source,
        symbol = %config.symbol,
        timeframe = %config.timeframe,
        pulsar_namespace = %config.pulsar_namespace,
        poll_seconds = config.poll_interval_seconds,
        allowed_lateness_seconds = config.allowed_lateness_seconds,
        reprocess_minutes = config.reprocess_minutes,
        "Aggregator started"
    );

    let period = Duration::from_secs(config.poll_interval_seconds);
    let first_tick = aligned_next_poll(&config, period);
    let mut poll = interval_at(first_tick, period);
    let live_period = Duration::from_millis(config.live_poll_interval_ms);
    let mut live_poll = interval_at(Instant::now() + live_period, live_period);
    live_poll.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut live_snapshots = BTreeMap::<(u64, String, String), String>::new();
    #[cfg(unix)]
    let shutdown_signal = {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .context("Failed to register SIGTERM handler")?;
        async move {
            tokio::select! {
                signal = tokio::signal::ctrl_c() => {
                    signal.context("Failed waiting for Ctrl-C")?;
                }
                _ = terminate.recv() => {}
            }
            Ok::<(), anyhow::Error>(())
        }
    };
    #[cfg(not(unix))]
    let shutdown_signal = async {
        tokio::signal::ctrl_c()
            .await
            .context("Failed waiting for Ctrl-C")?;
        Ok::<(), anyhow::Error>(())
    };
    tokio::pin!(shutdown_signal);
    let mut next_bucket_ms = initialize_cursor(
        Arc::clone(&questdb),
        &config.source,
        &config.symbol,
        &config.timeframe,
        config.timeframe_ms,
        Arc::clone(&legacy_bar_store),
    )
    .await?;

    // Run once at startup to recover completed bars and outbox events, then
    // continue on the configured cadence.
    if let Err(error) = run_cycle(
        &config,
        Arc::clone(&questdb),
        &pulsar,
        &mut producers,
        &mut ids,
        &mut next_bucket_ms,
        Arc::clone(&bar_store),
        Arc::clone(&legacy_bar_store),
    )
    .await
    {
        error!(
            error = %format!("{error:#}"),
            "Aggregator startup cycle failed; it will retry on the next poll"
        );
    }
    if let Err(error) = run_live_cycle(
        &config,
        Arc::clone(&questdb),
        &pulsar,
        &mut producers,
        &mut ids,
        &mut live_snapshots,
    )
    .await
    {
        error!(
            error = %format!("{error:#}"),
            "Aggregator startup live-bar cycle failed; it will retry on the next live poll"
        );
    }

    loop {
        tokio::select! {
            _ = poll.tick() => {
                if let Err(error) = run_cycle(
                    &config,
                    Arc::clone(&questdb),
                    &pulsar,
                    &mut producers,
                    &mut ids,
                    &mut next_bucket_ms,
                    Arc::clone(&bar_store),
                    Arc::clone(&legacy_bar_store),
                ).await {
                    error!(
                    error = %format!("{error:#}"),
                    "Aggregator cycle failed; source ticks and the event outbox remain recoverable from QuestDB"
                    );
                }
            }
            _ = live_poll.tick() => {
                if let Err(error) = run_live_cycle(
                    &config,
                    Arc::clone(&questdb),
                    &pulsar,
                    &mut producers,
                    &mut ids,
                    &mut live_snapshots,
                ).await {
                    error!(
                        error = %format!("{error:#}"),
                        "Aggregator live-bar cycle failed; it will retry on the next live poll"
                    );
                }
            }
            signal = &mut shutdown_signal => {
                signal?;
                info!("Aggregator shutdown requested");
                break;
            }
        }
    }

    for producer in producers.values_mut() {
        producer
            .close()
            .await
            .context("Failed to close Pulsar producer")?;
    }
    let bar_store = Arc::clone(&bar_store);
    tokio::task::spawn_blocking(move || bar_store.flush())
        .await
        .context("Bar store checkpoint task failed")??;
    Ok(())
}

async fn connect_questdb(config: &Config) -> Result<Arc<QuestDb>> {
    let connect_string = questdb_connect_string(config);
    let timeframe = config.timeframe.clone();
    let db = tokio::task::spawn_blocking(move || {
        let db = persistence::connect(&connect_string)?;
        persistence::ensure_schema(&db, &timeframe)?;
        Ok::<_, anyhow::Error>(Arc::new(db))
    })
    .await
    .context("QuestDB initialization task failed")??;
    info!(
        store_and_forward = %config.questdb_sf_dir.display(),
        "Connected to QuestDB and verified aggregator schemas"
    );
    Ok(db)
}

fn questdb_connect_string(config: &Config) -> String {
    format!(
        "{};sf_dir={};sf_durability=periodic;request_durable_ack=local;\
         sender_pool_min=1;sender_pool_max=1;max_buf_size={};sf_max_segment_bytes={};",
        config.questdb_connect.trim_end_matches(';'),
        config.questdb_sf_dir.display(),
        config.questdb_max_buf_size_bytes,
        config.questdb_sf_max_segment_bytes
    )
}

fn aligned_next_poll(config: &Config, period: Duration) -> Instant {
    let now_ms = u64::try_from(Utc::now().timestamp_millis()).unwrap_or(0);
    let bucket_start = now_ms.div_euclid(config.timeframe_ms) * config.timeframe_ms;
    let lateness_ms = config.allowed_lateness_seconds.saturating_mul(1_000);
    let target = bucket_start
        .saturating_add(config.timeframe_ms)
        .saturating_add(lateness_ms);
    let delay_ms = target.saturating_sub(now_ms).max(1);
    let configured_ms = u64::try_from(period.as_millis()).unwrap_or(u64::MAX);
    Instant::now() + Duration::from_millis(delay_ms.min(configured_ms))
}

async fn initialize_cursor(
    db: Arc<QuestDb>,
    source: &str,
    symbol: &str,
    timeframe: &str,
    timeframe_ms: u64,
    legacy_bar_store: Arc<BarStore>,
) -> Result<Option<u64>> {
    let saved = {
        let db = Arc::clone(&db);
        let timeframe = timeframe.to_string();
        let state_key = persistence::cursor_state_key(source, symbol);
        tokio::task::spawn_blocking(move || {
            persistence::read_cursor_ms(&db, &timeframe, &state_key)
        })
        .await
        .context("QuestDB cursor query task failed")??
    };
    if saved.is_some() {
        return Ok(saved);
    }
    let has_legacy_bars = {
        let legacy_bar_store = Arc::clone(&legacy_bar_store);
        let source = source.to_string();
        let symbol = symbol.to_string();
        let timeframe = timeframe.to_string();
        tokio::task::spawn_blocking(move || {
            Ok::<_, anyhow::Error>(
                !legacy_bar_store
                    .read_last_n(&source, &symbol, &timeframe, 1)?
                    .is_empty(),
            )
        })
        .await
        .context("Legacy Bar store lookup task failed")??
    };
    if has_legacy_bars {
        let legacy_cursor = {
            let db = Arc::clone(&db);
            let timeframe = timeframe.to_string();
            tokio::task::spawn_blocking(move || persistence::read_legacy_cursor_ms(&db, &timeframe))
                .await
                .context("Legacy QuestDB cursor query task failed")??
        };
        if legacy_cursor.is_some() {
            return Ok(legacy_cursor);
        }
    }
    let first_tick = {
        let db = Arc::clone(&db);
        let source = source.to_string();
        let symbol = symbol.to_string();
        tokio::task::spawn_blocking(move || persistence::first_tick_time(&db, &source, &symbol))
            .await
            .context("QuestDB first tick query task failed")??
    };
    first_tick
        .map(|time_us| {
            let time_ms = u64::try_from(time_us / 1_000)
                .context("First tick timestamp is before the Unix epoch")?;
            Ok(time_ms.div_euclid(timeframe_ms) * timeframe_ms)
        })
        .transpose()
}

async fn run_cycle(
    config: &Config,
    db: Arc<QuestDb>,
    pulsar: &Pulsar<TokioExecutor>,
    producers: &mut BTreeMap<String, Producer<TokioExecutor>>,
    ids: &mut IdRegistry,
    next_bucket_ms: &mut Option<u64>,
    bar_store: Arc<BarStore>,
    legacy_bar_store: Arc<BarStore>,
) -> Result<()> {
    dispatch_pending_events(
        Arc::clone(&db),
        Arc::clone(&bar_store),
        Arc::clone(&legacy_bar_store),
        &config.timeframe,
        &config.source,
        &config.symbol,
        pulsar,
        producers,
        &config.pulsar_namespace,
    )
    .await?;

    if next_bucket_ms.is_none() {
        *next_bucket_ms = initialize_cursor(
            Arc::clone(&db),
            &config.source,
            &config.symbol,
            &config.timeframe,
            config.timeframe_ms,
            Arc::clone(&legacy_bar_store),
        )
        .await?;
    }
    let Some(next) = *next_bucket_ms else {
        return Ok(());
    };
    let first_tick = {
        let db = Arc::clone(&db);
        let source = config.source.clone();
        let symbol = config.symbol.clone();
        tokio::task::spawn_blocking(move || persistence::first_tick_time(&db, &source, &symbol))
            .await
            .context("QuestDB first tick query task failed")??
    };
    let Some(first_tick_us) = first_tick else {
        return Ok(());
    };
    let earliest_tick_ms = u64::try_from(first_tick_us)
        .context("First tick timestamp is before the Unix epoch")?
        / 1_000;
    let interval_ms = config.timeframe_ms;
    let earliest_bucket_ms = earliest_tick_ms.div_euclid(interval_ms) * interval_ms;

    let now_ms = u64::try_from(Utc::now().timestamp_millis())?;
    let deadline_ms = now_ms.saturating_sub(config.allowed_lateness_seconds.saturating_mul(1_000));
    let latest_closed_start =
        (deadline_ms.div_euclid(interval_ms) * interval_ms).checked_sub(interval_ms);
    let Some(latest_closed_start) = latest_closed_start else {
        return Ok(());
    };

    let reprocess_span_ms = config.reprocess_minutes.saturating_mul(MINUTE_MS);
    // Recompute whole timeframe buckets, rounding the time horizon backward to
    // its containing bucket (at least the most recently closed bucket).
    let scan_start = (next.saturating_sub(reprocess_span_ms) / interval_ms * interval_ms)
        .max(earliest_bucket_ms);
    let mut bucket_ms = scan_start;
    while bucket_ms <= latest_closed_start {
        process_bucket(
            Arc::clone(&db),
            &config.source,
            &config.symbol,
            &config.timeframe,
            interval_ms,
            ids,
            bucket_ms,
            Arc::clone(&bar_store),
            Arc::clone(&legacy_bar_store),
        )
        .await?;
        dispatch_pending_events(
            Arc::clone(&db),
            Arc::clone(&bar_store),
            Arc::clone(&legacy_bar_store),
            &config.timeframe,
            &config.source,
            &config.symbol,
            pulsar,
            producers,
            &config.pulsar_namespace,
        )
        .await?;

        if bucket_ms >= next {
            let following = bucket_ms
                .checked_add(interval_ms)
                .context("Aggregator cursor overflows u64")?;
            {
                let db = Arc::clone(&db);
                let timeframe = config.timeframe.clone();
                let state_key = persistence::cursor_state_key(&config.source, &config.symbol);
                tokio::task::spawn_blocking(move || {
                    persistence::persist_cursor(&db, &timeframe, &state_key, following)
                })
                .await
                .context("QuestDB cursor persistence task failed")??;
            }
            *next_bucket_ms = Some(following);
        }
        bucket_ms = bucket_ms
            .checked_add(interval_ms)
            .context("Timeframe bucket timestamp overflows u64")?;
    }
    Ok(())
}

async fn run_live_cycle(
    config: &Config,
    db: Arc<QuestDb>,
    pulsar: &Pulsar<TokioExecutor>,
    producers: &mut BTreeMap<String, Producer<TokioExecutor>>,
    ids: &mut IdRegistry,
    live_snapshots: &mut BTreeMap<(u64, String, String), String>,
) -> Result<()> {
    let now_ms = u64::try_from(Utc::now().timestamp_millis())
        .context("Current timestamp is before the Unix epoch")?;
    let bucket_start_ms = now_ms.div_euclid(config.timeframe_ms) * config.timeframe_ms;
    let bucket_end_ms = bucket_start_ms
        .checked_add(config.timeframe_ms)
        .context("Live timeframe bucket end overflows")?;
    let start_us = i64::try_from(
        bucket_start_ms
            .checked_mul(1_000)
            .context("Live timeframe bucket start overflows")?,
    )?;
    let end_us = i64::try_from(
        bucket_end_ms
            .checked_mul(1_000)
            .context("Live timeframe bucket end overflows")?,
    )?;

    // Only the active timeframe is held in memory. Old snapshots are transient
    // and are never written to the finalized BarStore or its durable outbox.
    live_snapshots.retain(|(timestamp, _, _), _| *timestamp >= bucket_start_ms);

    let ticks = {
        let db = Arc::clone(&db);
        let source = config.source.clone();
        let symbol = config.symbol.clone();
        tokio::task::spawn_blocking(move || {
            persistence::load_ticks(&db, &source, &symbol, start_us, end_us)
        })
        .await
        .context("QuestDB live tick query task failed")??
    };
    let mut groups = BTreeMap::<(String, String), Vec<Tick>>::new();
    for tick in ticks {
        groups
            .entry((tick.source.clone(), tick.symbol.clone()))
            .or_default()
            .push(tick);
    }

    for ((source, symbol), group) in groups {
        let (source_id, symbol_id) = ids.ids_for(&source, &symbol)?;
        let bar = build_bar_for_timeframe(
            &group,
            bucket_start_ms,
            &config.timeframe,
            config.timeframe_ms,
            source_id,
            symbol_id,
        )
        .with_context(|| {
            format!(
                "Failed to build live bar for {source}/{symbol} at {bucket_start_ms} ({})",
                config.timeframe
            )
        })?;
        let snapshot_key = (bar.timestamp, bar.source.clone(), bar.symbol.clone());
        let bar_payload =
            serde_json::to_string(&bar).context("Failed to encode complete live bar snapshot")?;
        if live_snapshots.get(&snapshot_key) == Some(&bar_payload) {
            continue;
        }

        let event_id = live_event_id(&bar);
        let event_type = format!("bar.{}", bar.timeframe);
        let event = BarEvent {
            event_id: &event_id,
            event_type: &event_type,
            timestamp: bar.timestamp,
            source: &bar.source,
            symbol: &bar.symbol,
            timeframe: &bar.timeframe,
            revision: bar.revision,
            is_final: false,
            data: &bar,
        };
        let payload = serde_json::to_string(&event).context("Failed to encode live bar event")?;
        debug!(
            event_id,
            payload_bytes = payload.len(),
            ticks = bar.identity.n_trades,
            "Encoded complete live bar event"
        );
        send_payload(
            pulsar,
            producers,
            &config.pulsar_namespace,
            &bar.source,
            &bar.symbol,
            &bar.timeframe,
            &event_id,
            bar.revision,
            false,
            &payload,
        )
        .await?;
        live_snapshots.insert(snapshot_key, bar_payload);
    }

    Ok(())
}

fn live_event_id(bar: &Bar) -> String {
    format!(
        "{}:live:{}:{}",
        bar.bar_key, bar.identity.n_trades, bar.integrity.checksum
    )
}

async fn process_bucket(
    db: Arc<QuestDb>,
    source: &str,
    symbol: &str,
    timeframe: &str,
    timeframe_ms: u64,
    ids: &mut IdRegistry,
    bucket_start_ms: u64,
    bar_store: Arc<BarStore>,
    legacy_bar_store: Arc<BarStore>,
) -> Result<()> {
    let start_us = i64::try_from(
        bucket_start_ms
            .checked_mul(1_000)
            .context("Timeframe bucket timestamp overflows")?,
    )?;
    let end_us = i64::try_from(
        bucket_start_ms
            .checked_add(timeframe_ms)
            .context("Timeframe bucket end overflows")?
            .checked_mul(1_000)
            .context("Timeframe bucket end timestamp overflows")?,
    )?;
    let ticks = {
        let db = Arc::clone(&db);
        let source = source.to_string();
        let symbol = symbol.to_string();
        tokio::task::spawn_blocking(move || {
            persistence::load_ticks(&db, &source, &symbol, start_us, end_us)
        })
        .await
        .context("QuestDB tick query task failed")??
    };
    if ticks.is_empty() {
        return Ok(());
    }

    let mut groups = BTreeMap::<(String, String), Vec<Tick>>::new();
    for tick in ticks {
        groups
            .entry((tick.source.clone(), tick.symbol.clone()))
            .or_default()
            .push(tick);
    }
    let keys = groups.keys().cloned().collect::<Vec<_>>();
    let existing = {
        let bar_store = Arc::clone(&bar_store);
        let legacy_bar_store = Arc::clone(&legacy_bar_store);
        let timeframe = timeframe.to_string();
        tokio::task::spawn_blocking(move || {
            let mut bars = BTreeMap::new();
            for (source, symbol) in keys {
                let key = BarKey::new(
                    bucket_start_ms,
                    source.clone(),
                    symbol.clone(),
                    timeframe.clone(),
                );
                let current = bar_store.read(&key)?;
                let existing = match current {
                    Some(bar) => Some((bar, false)),
                    None => legacy_bar_store.read(&key)?.map(|bar| (bar, true)),
                };
                bars.insert((source, symbol), existing);
            }
            Ok::<_, anyhow::Error>(bars)
        })
        .await
        .context("Bar store lookup task failed")??
    };

    for ((source, symbol), group) in groups {
        let (source_id, symbol_id) = ids.ids_for(&source, &symbol)?;
        let mut bar = build_bar_for_timeframe(
            &group,
            bucket_start_ms,
            timeframe,
            timeframe_ms,
            source_id,
            symbol_id,
        )
        .with_context(|| {
            format!("Failed to aggregate {source}/{symbol} at {bucket_start_ms} ({timeframe})")
        })?;
        let prior_entry = existing
            .get(&(source.clone(), symbol.clone()))
            .and_then(Option::as_ref);
        let prior = prior_entry.map(|(bar, _)| bar);
        let from_legacy_store = prior_entry.is_some_and(|(_, is_legacy)| *is_legacy);
        let mut changed = true;
        if let Some(prior) = prior {
            bar.revision = prior.revision;
            let current_payload = serde_json::to_string(&bar)?;
            if current_payload == serde_json::to_string(prior)? {
                changed = false;
            } else {
                bar.revision = prior
                    .revision
                    .checked_add(1)
                    .context("Bar revision overflows u64")?;
            }
        }

        let event_id = format!("{}:r{}", bar.bar_key, bar.revision);
        let time_us = start_us;
        let event_exists = {
            let db = Arc::clone(&db);
            let event_id = event_id.clone();
            let timeframe = timeframe.to_string();
            let event_source = source.clone();
            let event_symbol = symbol.clone();
            tokio::task::spawn_blocking(move || {
                persistence::outbox_event_exists(
                    &db,
                    &timeframe,
                    time_us,
                    &event_id,
                    &event_source,
                    &event_symbol,
                )
            })
            .await
            .context("QuestDB outbox lookup task failed")??
        };
        if changed || from_legacy_store {
            persist_bar(Arc::clone(&bar_store), &bar).await?;
        }
        if !changed && event_exists {
            continue;
        }

        persist_event(Arc::clone(&db), timeframe, &bar, &event_id).await?;
        info!(
            source = %bar.source,
            symbol = %bar.symbol,
            timestamp = bar.timestamp,
            revision = bar.revision,
            ticks = bar.identity.n_trades,
            "Persisted timeframe bar and queued Pulsar event"
        );
    }

    Ok(())
}

async fn persist_bar(bar_store: Arc<BarStore>, bar: &Bar) -> Result<()> {
    let bar_store = Arc::clone(&bar_store);
    let bar = bar.clone();
    tokio::task::spawn_blocking(move || bar_store.upsert(&bar))
        .await
        .context("Bar store persistence task failed")??;
    Ok(())
}

async fn persist_event(db: Arc<QuestDb>, timeframe: &str, bar: &Bar, event_id: &str) -> Result<()> {
    let db = Arc::clone(&db);
    let bar = bar.clone();
    let event_id = event_id.to_string();
    let timeframe = timeframe.to_string();
    tokio::task::spawn_blocking(move || {
        persistence::persist_pending_event(&db, &timeframe, &bar, &event_id)
    })
    .await
    .context("QuestDB outbox persistence task failed")??;
    Ok(())
}

async fn dispatch_pending_events(
    db: Arc<QuestDb>,
    bar_store: Arc<BarStore>,
    legacy_bar_store: Arc<BarStore>,
    timeframe: &str,
    source: &str,
    symbol: &str,
    pulsar: &Pulsar<TokioExecutor>,
    producers: &mut BTreeMap<String, Producer<TokioExecutor>>,
    pulsar_namespace: &str,
) -> Result<()> {
    let pending = {
        let db = Arc::clone(&db);
        let timeframe = timeframe.to_string();
        let source = source.to_string();
        let symbol = symbol.to_string();
        tokio::task::spawn_blocking(move || {
            persistence::pending_events(&db, &timeframe, &source, &symbol)
        })
        .await
        .context("QuestDB outbox query task failed")??
    };
    for event in pending {
        let bar_store = Arc::clone(&bar_store);
        let legacy_bar_store = Arc::clone(&legacy_bar_store);
        let event_for_payload = event.clone();
        let payload = tokio::task::spawn_blocking(move || {
            pending_event_payload(&bar_store, &legacy_bar_store, &event_for_payload)
        })
        .await
        .context("Bar event reconstruction task failed")??;
        send_event(pulsar, producers, pulsar_namespace, &event, &payload).await?;
        let db = Arc::clone(&db);
        let timeframe = timeframe.to_string();
        tokio::task::spawn_blocking(move || {
            persistence::mark_event_published(&db, &timeframe, &event)
        })
        .await
        .context("QuestDB outbox acknowledgement task failed")??;
    }
    Ok(())
}

fn pending_event_payload(
    bar_store: &BarStore,
    legacy_bar_store: &BarStore,
    event: &PendingEvent,
) -> Result<String> {
    anyhow::ensure!(
        event.time_us % 1_000 == 0,
        "Outbox event timestamp is not aligned to a Bar millisecond"
    );
    let timestamp_ms = u64::try_from(event.time_us)
        .context("Outbox event timestamp is before the Unix epoch")?
        / 1_000;
    let key = BarKey::new(
        timestamp_ms,
        event.source.clone(),
        event.symbol.clone(),
        event.timeframe.clone(),
    );
    let current = bar_store.read(&key)?;
    let legacy = legacy_bar_store.read(&key)?;
    let bar = [current, legacy]
        .into_iter()
        .flatten()
        .find(|bar| {
            bar.revision == event.revision
                && event.event_id == format!("{}:r{}", bar.bar_key, bar.revision)
        })
        .with_context(|| format!("No Bar matches outbox event {}", event.event_id))?;
    let event_type = format!("bar.{}", bar.timeframe);
    let envelope = BarEvent {
        event_id: &event.event_id,
        event_type: &event_type,
        timestamp: bar.timestamp,
        source: &bar.source,
        symbol: &bar.symbol,
        timeframe: &bar.timeframe,
        revision: bar.revision,
        is_final: true,
        data: &bar,
    };
    serde_json::to_string(&envelope).context("Failed to encode reconstructed bar event")
}

async fn send_event(
    pulsar: &Pulsar<TokioExecutor>,
    producers: &mut BTreeMap<String, Producer<TokioExecutor>>,
    namespace: &str,
    event: &PendingEvent,
    payload: &str,
) -> Result<()> {
    send_payload(
        pulsar,
        producers,
        namespace,
        &event.source,
        &event.symbol,
        &event.timeframe,
        &event.event_id,
        event.revision,
        true,
        payload,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn send_payload(
    pulsar: &Pulsar<TokioExecutor>,
    producers: &mut BTreeMap<String, Producer<TokioExecutor>>,
    namespace: &str,
    source: &str,
    symbol: &str,
    timeframe: &str,
    event_id: &str,
    revision: u64,
    is_final: bool,
    payload: &str,
) -> Result<()> {
    let topic = bar_topic_name(namespace, source, symbol, timeframe)?;
    if !producers.contains_key(&topic) {
        let producer = pulsar
            .producer()
            .with_topic(topic.clone())
            .with_name(format!(
                "microstructure-aggregator-{}-{}-{}",
                source, symbol, timeframe
            ))
            .build()
            .await
            .with_context(|| format!("Failed to create Pulsar producer for {topic}"))?;
        producers.insert(topic.clone(), producer);
    }
    let producer = producers
        .get_mut(&topic)
        .expect("the producer was inserted above");
    producer
        .send_non_blocking(payload.to_string())
        .await
        .context("Failed to enqueue bar event in Pulsar")?
        .await
        .context("Pulsar did not acknowledge bar event")?;
    if is_final {
        info!(
            event_id,
            source,
            symbol,
            timeframe,
            topic = %topic,
            revision,
            "Published finalized bar event"
        );
    } else {
        debug!(
            event_id,
            source,
            symbol,
            timeframe,
            topic = %topic,
            revision,
            "Published live bar event"
        );
    }
    Ok(())
}

fn ensure_topic_segment(value: &str) -> Result<()> {
    anyhow::ensure!(
        !value.is_empty()
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
        "Pulsar topic segment contains invalid characters: {value:?}"
    );
    Ok(())
}

fn bar_topic_name(namespace: &str, source: &str, symbol: &str, timeframe: &str) -> Result<String> {
    ensure_topic_segment(source)?;
    ensure_topic_segment(symbol)?;
    ensure_topic_segment(timeframe)?;
    anyhow::ensure!(
        !namespace.trim().is_empty(),
        "PULSAR_NAMESPACE cannot be empty"
    );
    Ok(format!(
        "{}/bars-{source}-{symbol}-{timeframe}",
        namespace.trim().trim_end_matches('/')
    ))
}

#[cfg(test)]
mod tests {
    use super::{bar_topic_name, live_event_id, pending_event_payload, questdb_connect_string};
    use crate::config::Config;
    use crate::persistence::PendingEvent;
    use aggregator::bar_store::BarStore;
    use aggregator::model::{Tick, build_bar_for_timeframe};
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn questdb_connection_applies_frame_limits_and_keeps_them_above_the_reported_failure() {
        let config = Config {
            pulsar_url: "pulsar://localhost:6650".to_string(),
            pulsar_namespace: "persistent://public/default".to_string(),
            source: "binance".to_string(),
            symbol: "BTCUSDT".to_string(),
            timeframe: "1m".to_string(),
            timeframe_ms: 60_000,
            questdb_connect: "ws::addr=localhost:9000".to_string(),
            questdb_sf_dir: PathBuf::from("/tmp/aggregator-sf"),
            questdb_max_buf_size_bytes: 128 * 1024 * 1024,
            questdb_sf_max_segment_bytes: 128 * 1024 * 1024,
            bar_store_dir: PathBuf::from("/tmp/aggregator-bars"),
            legacy_bar_store_dir: PathBuf::from("/tmp/aggregator-bars-legacy"),
            bar_store_segment_bytes: 256 * 1024 * 1024,
            id_registry_path: PathBuf::from("/tmp/aggregator-ids.json"),
            poll_interval_seconds: 60,
            live_poll_interval_ms: 1_000,
            allowed_lateness_seconds: 5,
            reprocess_minutes: 5,
        };

        let connect_string = questdb_connect_string(&config);
        assert!(connect_string.contains("max_buf_size=134217728"));
        assert!(connect_string.contains("sf_max_segment_bytes=134217728"));
        assert!(
            questdb::ingress::SenderBuilder::from_conf(
                "ws::addr=localhost:9000;max_buf_size=134217728;sf_max_segment_bytes=134217728;"
            )
            .is_ok()
        );
    }

    #[test]
    fn names_the_topic_for_a_source_symbol_and_timeframe() {
        assert_eq!(
            bar_topic_name("persistent://public/default/", "binance", "BTCUSDT", "1m").unwrap(),
            "persistent://public/default/bars-binance-BTCUSDT-1m"
        );
        assert_eq!(
            bar_topic_name("persistent://public/default/", "binance", "BTCUSDT", "5m").unwrap(),
            "persistent://public/default/bars-binance-BTCUSDT-5m"
        );
        assert!(
            bar_topic_name("persistent://public/default", "binance", "BTC/USDT", "1m").is_err()
        );
    }

    #[test]
    fn live_event_ids_are_distinct_from_final_revision_ids_and_change_with_snapshot() {
        let first_ticks = [Tick {
            time_us: 1_000_000,
            source: "binance".to_string(),
            symbol: "BTCUSDT".to_string(),
            id: "1".to_string(),
            price: 100,
            qty: 1,
            is_buyer_maker: 0,
        }];
        let second_ticks = [
            first_ticks[0].clone(),
            Tick {
                time_us: 2_000_000,
                source: "binance".to_string(),
                symbol: "BTCUSDT".to_string(),
                id: "2".to_string(),
                price: 101,
                qty: 2,
                is_buyer_maker: 1,
            },
        ];
        let first = build_bar_for_timeframe(&first_ticks, 0, "1m", 60_000, 1, 1).unwrap();
        let second = build_bar_for_timeframe(&second_ticks, 0, "1m", 60_000, 1, 1).unwrap();

        assert_ne!(live_event_id(&first), format!("{}:r1", first.bar_key));
        assert_ne!(live_event_id(&first), live_event_id(&second));
        assert_eq!(live_event_id(&first), live_event_id(&first));
    }

    #[test]
    fn pending_final_event_can_be_reconstructed_from_the_legacy_bar_store() {
        let unique = NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed);
        let directory = std::env::temp_dir().join(format!(
            "aggregator-outbox-rebuild-{}-{unique}",
            std::process::id()
        ));
        let legacy_directory = directory.with_file_name(format!(
            "aggregator-outbox-legacy-{}-{unique}",
            std::process::id()
        ));
        let store = BarStore::open(&directory, 1024 * 1024).unwrap();
        let legacy_store = BarStore::open(&legacy_directory, 1024 * 1024).unwrap();
        let bar = build_bar_for_timeframe(
            &[Tick {
                time_us: 1_000,
                source: "binance".to_string(),
                symbol: "BTCUSDT".to_string(),
                id: "1".to_string(),
                price: 100,
                qty: 1,
                is_buyer_maker: 0,
            }],
            0,
            "1m",
            60_000,
            1,
            1,
        )
        .unwrap();
        legacy_store.write(&bar).unwrap();
        let event = PendingEvent {
            time_us: 0,
            event_id: format!("{}:r{}", bar.bar_key, bar.revision),
            source: bar.source.clone(),
            symbol: bar.symbol.clone(),
            timeframe: bar.timeframe.clone(),
            revision: bar.revision,
        };

        let payload = pending_event_payload(&store, &legacy_store, &event).unwrap();
        let decoded: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(decoded["event_id"], event.event_id);
        assert_eq!(decoded["is_final"], true);
        assert_eq!(decoded["data"]["timestamp"], "0");

        let mut stale_event = event;
        stale_event.revision += 1;
        assert!(pending_event_payload(&store, &legacy_store, &stale_event).is_err());

        drop(store);
        drop(legacy_store);
        fs::remove_dir_all(directory).unwrap();
        fs::remove_dir_all(legacy_directory).unwrap();
    }
}
