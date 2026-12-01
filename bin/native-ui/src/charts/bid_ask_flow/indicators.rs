use serde_json::Value;

use crate::{
    charts::{
        BidAskDeltaData, BidAskDeltaPoint, BidAskFlowCandle, BidAskFlowData,
        BidAskFlowOscillatorPoint, BidAskFlowPattern, BidAskFlowPatternKind,
    },
    market::BarSnapshot,
};
use ta_lib::{
    Core,
    abstract_api::{self, Group, OutputFlags},
};

use super::OSCILLATOR_LOOKBACK_BARS;

const IMPORTANT_PATTERN_NAMES: [&str; 7] = [
    "CDLENGULFING",
    "CDLMORNINGSTAR",
    "CDLEVENINGSTAR",
    "CDL3WHITESOLDIERS",
    "CDL3BLACKCROWS",
    "CDLPIERCING",
    "CDLDARKCLOUDCOVER",
];

pub(super) fn calculate(bars: &[BarSnapshot]) -> BidAskFlowData {
    calculate_attributes(bars.iter().map(|bar| (bar.timestamp_ms, bar.attributes())))
}

pub(super) fn calculate_delta(bars: &[BarSnapshot]) -> BidAskDeltaData {
    calculate_delta_attributes(bars.iter().map(|bar| (bar.timestamp_ms, bar.attributes())))
}

fn calculate_delta_attributes<'a>(
    bars: impl IntoIterator<Item = (u64, &'a Value)>,
) -> BidAskDeltaData {
    let mut previous_close = 0.0;
    let points = bars
        .into_iter()
        .filter_map(|(timestamp_ms, attributes)| {
            let candle = build_candle(timestamp_ms, attributes, previous_close)?;
            previous_close = candle.close;
            Some(BidAskDeltaPoint {
                time: candle.time,
                ask_qty: candle.ask_qty,
                bid_qty: candle.bid_qty,
                delta: candle.ask_qty - candle.bid_qty,
            })
        })
        .collect::<Vec<_>>();
    BidAskDeltaData {
        points: points.into(),
    }
}

fn calculate_attributes<'a>(bars: impl IntoIterator<Item = (u64, &'a Value)>) -> BidAskFlowData {
    let mut candles = Vec::new();
    let mut previous_close = 0.0;

    for (timestamp_ms, attributes) in bars {
        let Some(candle) = build_candle(timestamp_ms, attributes, previous_close) else {
            continue;
        };
        previous_close = candle.close;
        candles.push(candle);
    }

    let patterns = detect_patterns(&candles);
    let oscillator = calculate_oscillator(&candles);
    BidAskFlowData {
        candles: candles.into(),
        oscillator: oscillator.into(),
        patterns: patterns.into(),
    }
}

fn calculate_oscillator(candles: &[BidAskFlowCandle]) -> Vec<BidAskFlowOscillatorPoint> {
    candles
        .iter()
        .enumerate()
        .map(|(index, candle)| {
            let first = index.saturating_sub(OSCILLATOR_LOOKBACK_BARS - 1);
            let (ask, bid) = candles[first..=index]
                .iter()
                .fold((0.0, 0.0), |(ask, bid), candle| {
                    (ask + candle.ask_qty, bid + candle.bid_qty)
                });
            let total = ask + bid;
            let value =
                (total.is_finite() && total > 0.0).then(|| (ask / total * 100.0).clamp(0.0, 100.0));

            BidAskFlowOscillatorPoint {
                time: candle.time,
                value,
            }
        })
        .collect()
}

fn is_important_pattern(name: &str) -> bool {
    IMPORTANT_PATTERN_NAMES.contains(&name)
}

fn detect_patterns(candles: &[BidAskFlowCandle]) -> Vec<BidAskFlowPattern> {
    if candles.is_empty() {
        return Vec::new();
    }

    let open = candles.iter().map(|candle| candle.open).collect::<Vec<_>>();
    let high = candles.iter().map(|candle| candle.high).collect::<Vec<_>>();
    let low = candles.iter().map(|candle| candle.low).collect::<Vec<_>>();
    let close = candles
        .iter()
        .map(|candle| candle.close)
        .collect::<Vec<_>>();
    let core = Core::new();
    let mut matches = (0..candles.len())
        .map(|_| std::array::from_fn::<_, 2, _>(|_| Vec::new()))
        .collect::<Vec<[Vec<&'static str>; 2]>>();

    for function in abstract_api::funcs_in_group(Group::PatternRecognition) {
        if !is_important_pattern(function.name) {
            continue;
        }
        let Some(output_info) = function.outputs.first() else {
            continue;
        };
        let flags = output_info.flags;
        if !flags.contains(OutputFlags::PATTERN_BULL_BEAR) {
            continue;
        }
        let mut output = vec![0_i32; candles.len()];
        let call_result = {
            let mut call = function.id.new_call(&core);
            if call
                .set_price_input(
                    0,
                    Some(&open),
                    Some(&high),
                    Some(&low),
                    Some(&close),
                    None,
                    None,
                )
                .is_err()
                || call.set_int_output(0, &mut output).is_err()
            {
                continue;
            }
            call.call(0, candles.len() - 1)
        };
        let Ok(range) = call_result else {
            continue;
        };

        for (offset, value) in output.into_iter().take(range.count).enumerate() {
            if value == 0 {
                continue;
            }

            let index = range.beg_idx + offset;
            let kind_index = if value > 0 { 0 } else { 1 };
            matches[index][kind_index].push(function.name);
        }
    }

    let min_y = candles
        .iter()
        .map(|candle| candle.low)
        .fold(f64::INFINITY, f64::min);
    let max_y = candles
        .iter()
        .map(|candle| candle.high)
        .fold(f64::NEG_INFINITY, f64::max);
    let range = max_y - min_y;
    let spacing = if range.is_finite() && range > 0.0 {
        range * 0.02
    } else {
        max_y.abs().max(min_y.abs()).max(1.0) * 0.001
    };

    let mut patterns = Vec::new();
    for (index, [bullish, bearish]) in matches.into_iter().enumerate() {
        let candle = candles[index];
        if !bullish.is_empty() {
            patterns.push(BidAskFlowPattern {
                time: candle.time,
                y: candle.low - spacing,
                kind: BidAskFlowPatternKind::Bullish,
                names: bullish.into(),
            });
        }
        if !bearish.is_empty() {
            patterns.push(BidAskFlowPattern {
                time: candle.time,
                y: candle.high + spacing,
                kind: BidAskFlowPatternKind::Bearish,
                names: bearish.into(),
            });
        }
    }

    patterns
}

fn build_candle(
    timestamp_ms: u64,
    attributes: &Value,
    previous_close: f64,
) -> Option<BidAskFlowCandle> {
    let quantity_scale = numeric(
        attributes
            .get("header")
            .and_then(|header| header.get("quantity_scale")),
    );
    if !quantity_scale.is_finite()
        || quantity_scale.fract() != 0.0
        || !(0.0..=18.0).contains(&quantity_scale)
    {
        return None;
    }

    let ticks = attributes.get("raw_ticks")?.as_array()?;
    if ticks.is_empty() {
        return None;
    }
    let divisor = 10_f64.powi(quantity_scale as i32);
    let mut ordered = ticks
        .iter()
        .enumerate()
        .map(|(index, tick)| OrderedTick {
            tick,
            index,
            time: numeric(tick.get("time")),
            time_us: numeric(tick.get("time_us")),
        })
        .collect::<Vec<_>>();
    ordered.sort_by(|left, right| {
        finite_or_infinity(left.time)
            .total_cmp(&finite_or_infinity(right.time))
            .then_with(|| {
                finite_or_infinity(left.time_us).total_cmp(&finite_or_infinity(right.time_us))
            })
            .then_with(|| left.index.cmp(&right.index))
    });

    let mut running = if previous_close.is_finite() {
        previous_close
    } else {
        0.0
    };
    let open = running;
    let mut high = open;
    let mut low = open;
    let mut ask_qty = 0.0;
    let mut bid_qty = 0.0;
    let mut has_valid_tick = false;

    for ordered_tick in ordered {
        let tick = ordered_tick.tick;
        let qty = numeric(tick.get("qty"));
        let buyer_maker = numeric(tick.get("is_buyer_maker"));
        if !qty.is_finite() || qty < 0.0 || (buyer_maker != 0.0 && buyer_maker != 1.0) {
            continue;
        }

        has_valid_tick = true;
        let signed_qty = if buyer_maker == 0.0 { qty } else { -qty } / divisor;
        running += signed_qty;
        if signed_qty > 0.0 {
            ask_qty += signed_qty;
        } else {
            bid_qty += -signed_qty;
        }
        high = high.max(running);
        low = low.min(running);
    }

    has_valid_tick.then_some(BidAskFlowCandle {
        time: timestamp_ms as f64 / 1_000.0,
        open,
        high,
        low,
        close: running,
        ask_qty,
        bid_qty,
    })
}

struct OrderedTick<'a> {
    tick: &'a Value,
    index: usize,
    time: f64,
    time_us: f64,
}

fn numeric(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(value)) => value.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(value)) if !value.trim().is_empty() => value.parse().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

fn finite_or_infinity(value: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        f64::INFINITY
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::charts::BidAskFlowCandle;

    use super::{
        calculate_attributes, calculate_delta_attributes, calculate_oscillator, detect_patterns,
        is_important_pattern,
    };

    #[test]
    fn delta_is_ask_minus_bid_for_each_bar() {
        let first = json!({
            "header": {"quantity_scale": "2"},
            "raw_ticks": [
                {"time": "2", "qty": "300", "is_buyer_maker": 1},
                {"time": "1", "qty": "500", "is_buyer_maker": "0"}
            ]
        });
        let second = json!({
            "header": {"quantity_scale": 2},
            "raw_ticks": [
                {"time": 3, "qty": 100, "is_buyer_maker": 1}
            ]
        });

        let result = calculate_delta_attributes([(60_000, &first), (120_000, &second)]);

        assert_eq!(result.points.len(), 2);
        assert_eq!(result.points[0].time, 60.0);
        assert_eq!(result.points[0].ask_qty, 5.0);
        assert_eq!(result.points[0].bid_qty, 3.0);
        assert_eq!(result.points[0].delta, 2.0);
        assert_eq!(result.points[1].time, 120.0);
        assert_eq!(result.points[1].ask_qty, 0.0);
        assert_eq!(result.points[1].bid_qty, 1.0);
        assert_eq!(result.points[1].delta, -1.0);
    }

    #[test]
    fn cumulative_candles_scale_and_order_raw_ticks_without_reading_prices() {
        let first = json!({
            "header": {"quantity_scale": "2"},
            "raw_ticks": [
                {"time": "2", "qty": "300", "is_buyer_maker": 1},
                {"time": "1", "qty": "500", "is_buyer_maker": "0"}
            ]
        });
        let second = json!({
            "header": {"quantity_scale": 2},
            "raw_ticks": [
                {"time": 3, "qty": 100, "is_buyer_maker": 1}
            ]
        });

        let result = calculate_attributes([(60_000, &first), (120_000, &second)]);

        assert_eq!(result.candles.len(), 2);
        assert_eq!(
            result.candles[0],
            crate::charts::BidAskFlowCandle {
                time: 60.0,
                open: 0.0,
                high: 5.0,
                low: 0.0,
                close: 2.0,
                ask_qty: 5.0,
                bid_qty: 3.0,
            }
        );
        assert_eq!(result.candles[1].open, 2.0);
        assert_eq!(result.candles[1].low, 1.0);
        assert_eq!(result.candles[1].close, 1.0);
        assert_eq!(result.candles[1].bid_qty, 1.0);
    }

    #[test]
    fn invalid_bars_are_skipped_without_resetting_the_cumulative_close() {
        let first = json!({
            "header": {"quantity_scale": 0},
            "raw_ticks": [{"qty": 4, "is_buyer_maker": 0}]
        });
        let invalid = json!({
            "header": {"quantity_scale": 19},
            "raw_ticks": [{"qty": 100, "is_buyer_maker": 0}]
        });
        let last = json!({
            "header": {"quantity_scale": 0},
            "raw_ticks": [
                {"qty": -1, "is_buyer_maker": 0},
                {"qty": 2, "is_buyer_maker": 1}
            ]
        });

        let result =
            calculate_attributes([(60_000, &first), (120_000, &invalid), (180_000, &last)]);

        assert_eq!(result.candles.len(), 2);
        assert_eq!(result.candles[1].open, 4.0);
        assert_eq!(result.candles[1].close, 2.0);
    }

    #[test]
    fn bid_ask_oscillator_measures_rolling_ask_share_with_neutral_at_fifty() {
        let candles = [
            BidAskFlowCandle {
                time: 1.0,
                open: 0.0,
                high: 0.0,
                low: 0.0,
                close: 0.0,
                ask_qty: 3.0,
                bid_qty: 1.0,
            },
            BidAskFlowCandle {
                time: 2.0,
                open: 0.0,
                high: 0.0,
                low: 0.0,
                close: 0.0,
                ask_qty: 1.0,
                bid_qty: 3.0,
            },
            BidAskFlowCandle {
                time: 3.0,
                open: 0.0,
                high: 0.0,
                low: 0.0,
                close: 0.0,
                ask_qty: 0.0,
                bid_qty: 0.0,
            },
        ];

        let oscillator = calculate_oscillator(&candles);

        assert_eq!(oscillator[0].value, Some(75.0));
        assert_eq!(oscillator[1].value, Some(50.0));
        assert_eq!(oscillator[2].value, Some(50.0));
    }

    #[test]
    fn bid_ask_oscillator_has_no_value_when_the_window_has_no_volume() {
        let candles = [BidAskFlowCandle {
            time: 1.0,
            open: 0.0,
            high: 0.0,
            low: 0.0,
            close: 0.0,
            ask_qty: 0.0,
            bid_qty: 0.0,
        }];

        assert_eq!(calculate_oscillator(&candles)[0].value, None);
    }

    #[test]
    fn bid_ask_oscillator_drops_volume_older_than_fourteen_bars() {
        let candles = (0..15)
            .map(|index| BidAskFlowCandle {
                time: index as f64,
                open: 0.0,
                high: 0.0,
                low: 0.0,
                close: 0.0,
                ask_qty: if index == 0 { 1.0 } else { 0.0 },
                bid_qty: if index == 0 { 0.0 } else { 1.0 },
            })
            .collect::<Vec<_>>();

        let oscillator = calculate_oscillator(&candles);

        assert_eq!(oscillator[0].value, Some(100.0));
        assert_eq!(oscillator[14].value, Some(0.0));
    }

    #[test]
    fn only_selected_directional_reversal_patterns_are_enabled() {
        for name in [
            "CDLENGULFING",
            "CDLMORNINGSTAR",
            "CDLEVENINGSTAR",
            "CDL3WHITESOLDIERS",
            "CDL3BLACKCROWS",
            "CDLPIERCING",
            "CDLDARKCLOUDCOVER",
        ] {
            assert!(is_important_pattern(name));
        }
        for name in [
            "CDLDOJI",
            "CDLHARAMI",
            "CDLHAMMER",
            "CDLSHOOTINGSTAR",
            "CDLSPINNINGTOP",
        ] {
            assert!(!is_important_pattern(name));
        }
    }

    #[test]
    fn flat_flow_candles_do_not_emit_selected_reversal_patterns() {
        let candles = (0..32)
            .map(|index| BidAskFlowCandle {
                time: index as f64,
                open: 0.0,
                high: 0.0,
                low: 0.0,
                close: 0.0,
                ask_qty: 0.0,
                bid_qty: 0.0,
            })
            .collect::<Vec<_>>();

        let patterns = detect_patterns(&candles);

        assert!(patterns.is_empty());
        assert!(patterns.iter().all(|pattern| {
            pattern.time.is_finite() && pattern.y.is_finite() && !pattern.names.is_empty()
        }));
    }
}
