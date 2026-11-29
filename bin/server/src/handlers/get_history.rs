use anyhow::{Context, Result as AnyResult};
use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Instant};
use tracing::{error, info, warn};

use crate::{
    market::{DEFAULT_TIMEFRAME, is_supported_timeframe, is_topic_segment},
    state::AppState,
};

fn default_timeframe() -> String {
    DEFAULT_TIMEFRAME.to_string()
}

#[derive(Debug, Deserialize)]
pub struct HistoryRequest {
    pub source: String,
    pub symbol: String,
    #[serde(default = "default_timeframe")]
    pub timeframe: String,
    pub limit: u64,
    #[serde(default = "default_include_raw_ticks")]
    pub include_raw_ticks: bool,
}

fn default_include_raw_ticks() -> bool {
    true
}

pub async fn handler(
    State(state): State<AppState>,
    Json(request): Json<HistoryRequest>,
) -> std::result::Result<Json<Value>, (StatusCode, String)> {
    if request.source.trim().is_empty() || request.symbol.trim().is_empty() {
        warn!("Rejected history request: source and symbol must not be empty");
        return Err((
            StatusCode::BAD_REQUEST,
            "source and symbol must not be empty".to_string(),
        ));
    }
    if !is_topic_segment(&request.source) || !is_topic_segment(&request.symbol) {
        warn!("Rejected history request: invalid source or symbol");
        return Err((
            StatusCode::BAD_REQUEST,
            "source and symbol must be alphanumeric topic segments".to_string(),
        ));
    }
    if !is_supported_timeframe(&request.timeframe) {
        warn!(
            timeframe = %request.timeframe,
            "Rejected history request: unsupported timeframe"
        );
        return Err((
            StatusCode::BAD_REQUEST,
            "timeframe is not supported".to_string(),
        ));
    }
    let limit = usize::try_from(request.limit).map_err(|_| {
        warn!(
            requested_limit = request.limit,
            "Rejected history request: limit does not fit server address space"
        );
        (
            StatusCode::BAD_REQUEST,
            "limit does not fit this server's address space".to_string(),
        )
    })?;

    let request_started_at = Instant::now();
    info!(
        source = %request.source,
        symbol = %request.symbol,
        timeframe = %request.timeframe,
        limit = request.limit,
        include_raw_ticks = request.include_raw_ticks,
        "History request started"
    );

    let bar_stores =
        match state.bar_stores_for_series(&request.timeframe, &request.source, &request.symbol) {
            Ok(bar_stores) => bar_stores,
            Err(error) => {
                error!(
                    source = %request.source,
                    symbol = %request.symbol,
                    timeframe = %request.timeframe,
                    error = %error,
                    "Failed to open history stores"
                );
                return Err((StatusCode::INTERNAL_SERVER_ERROR, error.to_string()));
            }
        };
    let source = request.source;
    let symbol = request.symbol;
    let timeframe = request.timeframe;
    let include_raw_ticks = request.include_raw_ticks;
    let read_source = source.clone();
    let read_symbol = symbol.clone();
    let read_timeframe = timeframe.clone();
    let store_count = bar_stores.len();
    let history_result = tokio::task::spawn_blocking(move || {
        let read_started_at = Instant::now();
        info!(
            source = %read_source,
            symbol = %read_symbol,
            timeframe = %read_timeframe,
            limit,
            store_count,
            "History store read started"
        );

        let mut bars_by_time = BTreeMap::<u64, aggregator::model::Bar>::new();
        for bar_store in bar_stores {
            bar_store.refresh()?;
            for bar in bar_store.read_last_n(&read_source, &read_symbol, &read_timeframe, limit)? {
                match bars_by_time.get(&bar.timestamp) {
                    Some(previous) if previous.revision > bar.revision => {}
                    _ => {
                        bars_by_time.insert(bar.timestamp, bar);
                    }
                }
            }
        }
        let bars: Vec<aggregator::model::Bar> =
            bars_by_time.into_values().rev().take(limit).collect();
        let bar_count = bars.len();
        let raw_tick_count = bars.iter().map(|bar| bar.raw_ticks.len()).sum::<usize>();
        let read_duration_ms = read_started_at.elapsed().as_millis();
        info!(
            source = %read_source,
            symbol = %read_symbol,
            timeframe = %read_timeframe,
            bars = bar_count,
            raw_ticks = raw_tick_count,
            duration_ms = read_duration_ms,
            "History store read completed"
        );

        info!(
            source = %read_source,
            symbol = %read_symbol,
            timeframe = %read_timeframe,
            bars = bar_count,
            raw_ticks = raw_tick_count,
            include_raw_ticks,
            "History serialization started"
        );
        let serialization_started_at = Instant::now();
        let history = serialize_history(bars, include_raw_ticks)?;
        let serialization_duration_ms = serialization_started_at.elapsed().as_millis();
        info!(
            source = %read_source,
            symbol = %read_symbol,
            timeframe = %read_timeframe,
            bars = bar_count,
            raw_ticks = raw_tick_count,
            duration_ms = serialization_duration_ms,
            "History serialization completed"
        );

        Ok::<_, anyhow::Error>((
            history,
            bar_count,
            raw_tick_count,
            read_duration_ms,
            serialization_duration_ms,
        ))
    })
    .await;

    let (history, bar_count, raw_tick_count, read_duration_ms, serialization_duration_ms) =
        match history_result {
            Ok(Ok(result)) => result,
            Ok(Err(error)) => {
                error!(
                    source = %source,
                    symbol = %symbol,
                    timeframe = %timeframe,
                    error = %error,
                    "History request failed"
                );
                return Err((StatusCode::INTERNAL_SERVER_ERROR, error.to_string()));
            }
            Err(error) => {
                error!(
                    source = %source,
                    symbol = %symbol,
                    timeframe = %timeframe,
                    error = %error,
                    "History worker task failed"
                );
                return Err((StatusCode::INTERNAL_SERVER_ERROR, error.to_string()));
            }
        };

    info!(
        source = %source,
        symbol = %symbol,
        timeframe = %timeframe,
        bars = bar_count,
        raw_ticks = raw_tick_count,
        include_raw_ticks,
        read_duration_ms,
        serialization_duration_ms,
        duration_ms = request_started_at.elapsed().as_millis(),
        "History request completed"
    );

    Ok(Json(json!({
        "success": true,
        "message": "ok",
        "data": {
            "history": history
        }
    })))
}

fn serialize_history(
    mut bars: Vec<aggregator::model::Bar>,
    include_raw_ticks: bool,
) -> AnyResult<Vec<Value>> {
    // BarStore returns newest-first; the API contract is ascending time order.
    bars.reverse();
    bars.into_iter()
        .map(|bar| {
            let mut value =
                serde_json::to_value(bar).context("Failed to encode stored Bar for history")?;
            if !include_raw_ticks {
                strip_raw_ticks(&mut value);
            }
            Ok(value)
        })
        .collect()
}

fn strip_raw_ticks(bar: &mut Value) {
    if let Some(fields) = bar.as_object_mut() {
        fields.remove("raw_ticks");
    }
}

#[cfg(test)]
mod tests {
    use super::{HistoryRequest, serialize_history, strip_raw_ticks};
    use aggregator::model::{Tick, build_bar_for_timeframe};
    use serde_json::json;

    fn bar(timestamp: u64) -> aggregator::model::Bar {
        build_bar_for_timeframe(
            &[Tick {
                time_us: i64::try_from(timestamp * 1_000).unwrap(),
                source: "exchange".to_string(),
                symbol: "BTCUSD".to_string(),
                id: timestamp.to_string(),
                price: 100,
                qty: 1,
                is_buyer_maker: 0,
            }],
            timestamp,
            "1m",
            60_000,
            1,
            1,
        )
        .unwrap()
    }

    #[test]
    fn history_requests_default_to_one_minute() {
        let request: HistoryRequest =
            serde_json::from_str(r#"{"source":"binance","symbol":"BTCUSDT","limit":500}"#).unwrap();

        assert_eq!(request.timeframe, "1m");
        assert!(request.include_raw_ticks);
    }

    #[test]
    fn history_requests_can_omit_raw_ticks() {
        let request: HistoryRequest = serde_json::from_str(
            r#"{"source":"binance","symbol":"BTCUSDT","limit":500,"include_raw_ticks":false}"#,
        )
        .unwrap();

        assert!(!request.include_raw_ticks);
    }

    #[test]
    fn compact_history_omits_raw_ticks_but_preserves_bar_fields() {
        let mut bar = json!({
            "timestamp": "123",
            "raw_ticks": [{"price": "100", "qty": "2"}],
            "footprint": {"levels": [{"price": "100"}]}
        });

        strip_raw_ticks(&mut bar);

        assert!(bar.get("raw_ticks").is_none());
        assert_eq!(bar["timestamp"], "123");
        assert_eq!(bar["footprint"]["levels"][0]["price"], "100");
    }

    #[test]
    fn local_history_is_ascending_and_can_omit_raw_ticks() {
        let history = serialize_history(vec![bar(120_000), bar(60_000)], false).unwrap();

        assert_eq!(history.len(), 2);
        assert_eq!(history[0]["timestamp"], "60000");
        assert_eq!(history[1]["timestamp"], "120000");
        assert!(history[0].get("raw_ticks").is_none());
    }
}
