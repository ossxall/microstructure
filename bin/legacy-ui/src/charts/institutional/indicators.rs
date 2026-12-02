use serde_json::Value;

use crate::{charts::InstitutionalTradesData, market::ChartSnapshot};

const MAX_RETAINED_LIVE_TRADES: usize = 2_000;

pub(super) fn calculate(snapshot: &ChartSnapshot) -> InstitutionalTradesData {
    let mut trades = snapshot
        .full_bars
        .iter()
        .filter(|bar| bar.is_live)
        .flat_map(|bar| {
            let attributes = bar.attributes();
            let price_scale = scale(attributes, "price_scale");
            let quantity_scale = scale(attributes, "quantity_scale");
            let ticks = attributes.get("raw_ticks").and_then(Value::as_array);

            ticks
                .into_iter()
                .flatten()
                .enumerate()
                .filter_map(move |(index, tick)| {
                    build_trade(tick, bar.timestamp_ms, index, price_scale, quantity_scale)
                })
        })
        .collect::<Vec<_>>();

    trades.sort_by(|left, right| {
        left.timestamp_ms
            .cmp(&right.timestamp_ms)
            .then_with(|| left.id.cmp(&right.id))
    });
    if trades.len() > MAX_RETAINED_LIVE_TRADES {
        trades.drain(..trades.len() - MAX_RETAINED_LIVE_TRADES);
    }

    InstitutionalTradesData {
        trades: trades.into(),
    }
}

fn scale(attributes: &Value, name: &str) -> Option<i32> {
    let value =
        decimal_u64(attributes.get("header").and_then(|header| header.get(name))).unwrap_or(8);
    (value <= 18).then_some(value as i32)
}

fn build_trade(
    tick: &Value,
    bar_timestamp_ms: u64,
    index: usize,
    price_scale: Option<i32>,
    quantity_scale: Option<i32>,
) -> Option<super::InstitutionalTrade> {
    let (Some(price_scale), Some(quantity_scale)) = (price_scale, quantity_scale) else {
        return None;
    };
    let raw_price = decimal_u64(tick.get("price"))?;
    let raw_quantity = decimal_u64(tick.get("qty"))?;
    let side = match decimal_u64(tick.get("is_buyer_maker"))? {
        0 => super::AggressorSide::Buy,
        1 => super::AggressorSide::Sell,
        _ => return None,
    };
    if raw_price == 0 || raw_quantity == 0 {
        return None;
    }

    let price = raw_price as f64 / 10_f64.powi(price_scale);
    let quantity = raw_quantity as f64 / 10_f64.powi(quantity_scale);
    let notional = price * quantity;
    if !price.is_finite()
        || !quantity.is_finite()
        || !notional.is_finite()
        || price <= 0.0
        || quantity <= 0.0
    {
        return None;
    }

    let timestamp_ms = decimal_u64(tick.get("time")).unwrap_or(bar_timestamp_ms);
    let trade_id = tick
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("tick-{index}"));

    Some(super::InstitutionalTrade {
        id: format!("{bar_timestamp_ms}:{trade_id}"),
        timestamp_ms,
        price,
        quantity,
        notional,
        side,
    })
}

fn decimal_u64(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(number) => number.as_u64(),
        Value::String(value) => value.parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::market::{ChartSnapshot, FeedStatus, test_bar_snapshot};

    use super::calculate;

    fn bar(mut payload: serde_json::Value, is_live: bool) -> crate::market::BarSnapshot {
        payload["price"] =
            json!({"open": "10000", "high": "10000", "low": "10000", "close": "10000"});
        payload["volume_flow"] = json!({"total_qty": "0"});
        let mut bar = test_bar_snapshot(payload, 1, false, false);
        bar.is_live = is_live;
        bar
    }

    #[test]
    fn only_trades_from_live_bars_are_collected_and_scaled() {
        let live = json!({
            "timestamp": "60000",
            "header": {"price_scale": 2, "quantity_scale": 3},
            "raw_ticks": [
                {"id": "buy-1", "time": "60010", "price": "123456", "qty": "2500", "is_buyer_maker": 0},
                {"id": "sell-1", "time": "60020", "price": "123400", "qty": "1000", "is_buyer_maker": "1"}
            ]
        });
        let history = json!({
            "timestamp": "120000",
            "header": {"price_scale": 2, "quantity_scale": 3},
            "raw_ticks": [
                {"id": "history-only", "time": "120010", "price": "123456", "qty": "9000", "is_buyer_maker": 0}
            ]
        });
        let snapshot = ChartSnapshot {
            generation: 1,
            status: FeedStatus::Live,
            history_error: None,
            full_bars: vec![bar(history, false), bar(live, true)].into(),
        };

        let result = calculate(&snapshot);

        assert_eq!(result.trades.len(), 2);
        assert_eq!(result.trades[0].id, "60000:buy-1");
        assert_eq!(result.trades[0].timestamp_ms, 60_010);
        assert_eq!(result.trades[0].price, 1_234.56);
        assert_eq!(result.trades[0].quantity, 2.5);
        assert!((result.trades[0].notional - 3_086.4).abs() < f64::EPSILON * 10_000.0);
        assert_eq!(result.trades[0].side, crate::charts::AggressorSide::Buy);
        assert_eq!(result.trades[1].side, crate::charts::AggressorSide::Sell);
    }

    #[test]
    fn invalid_scale_or_unknown_aggressor_side_is_skipped() {
        let payload = json!({
            "timestamp": "60000",
            "header": {"price_scale": 19, "quantity_scale": 3},
            "raw_ticks": [
                {"id": "invalid-scale", "price": "1000", "qty": "1000", "is_buyer_maker": 0}
            ]
        });
        let unknown_side = json!({
            "timestamp": "120000",
            "header": {"price_scale": 2, "quantity_scale": 3},
            "raw_ticks": [
                {"id": "unknown", "price": "1000", "qty": "1000", "is_buyer_maker": 2}
            ]
        });
        let snapshot = ChartSnapshot {
            generation: 1,
            status: FeedStatus::Live,
            history_error: None,
            full_bars: vec![bar(payload, true), bar(unknown_side, true)].into(),
        };

        assert!(calculate(&snapshot).trades.is_empty());
    }
}
