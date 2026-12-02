use crate::{
    charts::{ReversalSide, ReversalTrade},
    market::{BarSnapshot, Candle},
};

use super::{Row, calculate, simulate_trades};

const PINE_SOURCE: &str = include_str!("../../../../indicators/reversal.pine");
const FLOAT_EPSILON: f64 = 1e-9;
const PINE_ENVELOPE_LEN: usize = 55;
const PINE_ENVELOPE_MULTIPLIER: f64 = 4.0;
const PINE_TRAP_WINDOW: usize = 10;
const PINE_SIGNAL_GAP: usize = 10;
const PINE_RSI_LEN: usize = 20;
const PINE_STOP_ATR_LEN: usize = 100;
const PINE_STOP_MULTIPLIER: f64 = 0.5;
const PINE_MAX_LOOKBACK: usize = 5_000;
const PINE_MAX_TRADES: usize = 500;

#[derive(Clone, Copy, Debug)]
struct PineRow {
    time: f64,
    high: f64,
    low: f64,
    close: f64,
    basis: f64,
    upper: Option<f64>,
    lower: Option<f64>,
    stop_distance: Option<f64>,
    rsi: Option<f64>,
    bucket: Option<usize>,
    bull_trap: bool,
    bear_trap: bool,
    bull_entry: bool,
    bear_entry: bool,
}

fn pine_reference(bars: &[BarSnapshot]) -> (Vec<PineRow>, Vec<ReversalTrade>) {
    let closes = bars.iter().map(|bar| bar.candle.close).collect::<Vec<_>>();
    let mut true_ranges = Vec::with_capacity(bars.len());
    let mut gains = vec![None; bars.len()];
    let mut losses = vec![None; bars.len()];

    for (index, bar) in bars.iter().enumerate() {
        let candle = bar.candle;
        if index == 0 {
            true_ranges.push(candle.high - candle.low);
            continue;
        }
        let previous_close = closes[index - 1];
        true_ranges.push(
            (candle.high - candle.low)
                .max((candle.high - previous_close).abs())
                .max((candle.low - previous_close).abs()),
        );
        let change = closes[index] - previous_close;
        gains[index] = Some(change.max(0.0));
        losses[index] = Some((-change).max(0.0));
    }

    let basis = pine_ema(&closes, PINE_ENVELOPE_LEN);
    let true_ranges = true_ranges.into_iter().map(Some).collect::<Vec<_>>();
    let envelope_atr = pine_rma(&true_ranges, PINE_ENVELOPE_LEN);
    let stop_atr = pine_rma(&true_ranges, PINE_STOP_ATR_LEN);
    let average_gain = pine_rma(&gains, PINE_RSI_LEN);
    let average_loss = pine_rma(&losses, PINE_RSI_LEN);

    let mut rows = bars
        .iter()
        .enumerate()
        .map(|(index, bar)| {
            let rsi = average_gain[index]
                .zip(average_loss[index])
                .map(|(gain, loss)| {
                    if loss == 0.0 {
                        100.0
                    } else {
                        100.0 - 100.0 / (1.0 + gain / loss)
                    }
                });
            let bucket = rsi.map(|value| ((value / 10.0 + 0.5).floor() as usize).min(10));
            let atr = envelope_atr[index];

            PineRow {
                time: bar.candle.timestamp_ms as f64 / 1_000.0,
                high: bar.candle.high,
                low: bar.candle.low,
                close: bar.candle.close,
                basis: basis[index],
                upper: atr.map(|value| basis[index] + PINE_ENVELOPE_MULTIPLIER * value),
                lower: atr.map(|value| basis[index] - PINE_ENVELOPE_MULTIPLIER * value),
                stop_distance: stop_atr[index].map(|value| value * PINE_STOP_MULTIPLIER),
                rsi,
                bucket,
                bull_trap: false,
                bear_trap: false,
                bull_entry: false,
                bear_entry: false,
            }
        })
        .collect::<Vec<_>>();

    pine_traps(&mut rows);
    let trades = pine_trades(&mut rows);
    (rows, trades)
}

fn pine_ema(values: &[f64], length: usize) -> Vec<f64> {
    let alpha = 2.0 / (length as f64 + 1.0);
    let Some((&first, remaining)) = values.split_first() else {
        return Vec::new();
    };
    let mut previous = first;
    let mut result = vec![previous];
    for value in remaining {
        previous += alpha * (value - previous);
        result.push(previous);
    }
    result
}

fn pine_rma(values: &[Option<f64>], length: usize) -> Vec<Option<f64>> {
    let mut result = vec![None; values.len()];
    let mut seed = 0.0;
    let mut seed_count = 0;
    let mut previous = None;
    for (index, value) in values.iter().copied().enumerate() {
        let Some(value) = value else {
            continue;
        };
        if let Some(previous_value) = previous {
            let next = ((length - 1) as f64 * previous_value + value) / length as f64;
            previous = Some(next);
            result[index] = Some(next);
        } else {
            seed += value;
            seed_count += 1;
            if seed_count == length {
                let first_rma = seed / length as f64;
                previous = Some(first_rma);
                result[index] = Some(first_rma);
            }
        }
    }
    result
}

fn pine_traps(rows: &mut [PineRow]) {
    let mut above_count = 0;
    let mut below_count = 0;
    let mut last_signal_bar = -1_000_i64;

    for index in 0..rows.len() {
        let mut raw_bear = false;
        let mut raw_bull = false;
        if index > 0
            && let (Some(upper), Some(lower)) = (rows[index].upper, rows[index].lower)
        {
            let previous_close = rows[index - 1].close;
            if rows[index].close < upper {
                raw_bear = (rows[index].high > upper && previous_close < upper
                    || previous_close > upper)
                    && above_count <= PINE_TRAP_WINDOW;
            }
            if rows[index].close > lower {
                raw_bull = (rows[index].low < lower && previous_close > lower
                    || previous_close < lower)
                    && below_count <= PINE_TRAP_WINDOW;
            }
        }

        above_count = match rows[index].upper {
            Some(upper) if rows[index].close > upper => above_count + 1,
            _ => 0,
        };
        below_count = match rows[index].lower {
            Some(lower) if rows[index].close < lower => below_count + 1,
            _ => 0,
        };

        let can_fire = index as i64 - last_signal_bar >= PINE_SIGNAL_GAP as i64;
        rows[index].bear_trap = raw_bear && can_fire;
        rows[index].bull_trap = raw_bull && can_fire;
        if rows[index].bull_trap || rows[index].bear_trap {
            last_signal_bar = index as i64;
        }
    }
}

fn pine_trades(rows: &mut [PineRow]) -> Vec<ReversalTrade> {
    let mut bull_total = [0_u32; 11];
    let mut bull_wins = [0_u32; 11];
    let mut bear_total = [0_u32; 11];
    let mut bear_wins = [0_u32; 11];
    let mut trades = Vec::new();
    let mut active = [None, None];
    let mut total_entries = 0;
    let mut last_signal_bar = -1_000_i64;

    for index in 0..rows.len() {
        if rows[index].bull_trap || rows[index].bear_trap {
            last_signal_bar = index as i64;
        }
        let allowed_by_limits =
            rows.len() - 1 - index <= PINE_MAX_LOOKBACK && total_entries < PINE_MAX_TRADES;

        if rows[index].bull_trap && active[0].is_none() && allowed_by_limits {
            open_pine_trade(
                rows,
                &mut trades,
                &mut active,
                &mut total_entries,
                index,
                ReversalSide::Bull,
                &bull_total,
                &bull_wins,
            );
        }
        if let Some(trade_index) = active[0]
            && index as i64 - last_signal_bar > 1
        {
            let trade = trades[trade_index];
            if rows[index].high >= trade.target {
                finish_trade(
                    &mut trades,
                    &mut active,
                    trade_index,
                    rows[index].time,
                    true,
                    &mut bull_total,
                    &mut bull_wins,
                );
            } else if trade.stop.is_some_and(|stop| rows[index].low < stop) {
                finish_trade(
                    &mut trades,
                    &mut active,
                    trade_index,
                    rows[index].time,
                    false,
                    &mut bull_total,
                    &mut bull_wins,
                );
            }
        }

        if rows[index].bear_trap && active[1].is_none() && allowed_by_limits {
            open_pine_trade(
                rows,
                &mut trades,
                &mut active,
                &mut total_entries,
                index,
                ReversalSide::Bear,
                &bear_total,
                &bear_wins,
            );
        }
        if let Some(trade_index) = active[1]
            && index as i64 - last_signal_bar > 1
        {
            let trade = trades[trade_index];
            if rows[index].low <= trade.target {
                finish_trade(
                    &mut trades,
                    &mut active,
                    trade_index,
                    rows[index].time,
                    true,
                    &mut bear_total,
                    &mut bear_wins,
                );
            } else if trade.stop.is_some_and(|stop| rows[index].high > stop) {
                finish_trade(
                    &mut trades,
                    &mut active,
                    trade_index,
                    rows[index].time,
                    false,
                    &mut bear_total,
                    &mut bear_wins,
                );
            }
        }
    }
    trades
}

#[allow(clippy::too_many_arguments)]
fn open_pine_trade(
    rows: &mut [PineRow],
    trades: &mut Vec<ReversalTrade>,
    active: &mut [Option<usize>; 2],
    total_entries: &mut usize,
    index: usize,
    side: ReversalSide,
    totals: &[u32; 11],
    wins: &[u32; 11],
) {
    let stop = rows[index].stop_distance.map(|distance| match side {
        ReversalSide::Bull => {
            rows[index.saturating_sub(1)..=index]
                .iter()
                .map(|row| row.low)
                .fold(f64::INFINITY, f64::min)
                - distance
        }
        ReversalSide::Bear => {
            rows[index.saturating_sub(1)..=index]
                .iter()
                .map(|row| row.high)
                .fold(f64::NEG_INFINITY, f64::max)
                + distance
        }
    });
    let bucket = rows[index].bucket.unwrap_or(0);
    let attempts = totals[bucket];
    let probability = (attempts > 0)
        .then(|| ((wins[bucket] as f64 / attempts as f64 * 100.0) + 0.5).floor() as u32);
    let trade_index = trades.len();
    trades.push(ReversalTrade {
        side,
        entry_time: rows[index].time,
        entry_price: rows[index].close,
        target: rows[index].basis,
        stop,
        exit_time: None,
        rsi: rows[index].rsi,
        rsi_bucket: bucket,
        win_probability_pct: probability,
        is_win: None,
    });
    active[match side {
        ReversalSide::Bull => 0,
        ReversalSide::Bear => 1,
    }] = Some(trade_index);
    match side {
        ReversalSide::Bull => rows[index].bull_entry = true,
        ReversalSide::Bear => rows[index].bear_entry = true,
    }
    *total_entries += 1;
}

fn finish_trade(
    trades: &mut [ReversalTrade],
    active: &mut [Option<usize>; 2],
    trade_index: usize,
    exit_time: f64,
    is_win: bool,
    totals: &mut [u32; 11],
    wins: &mut [u32; 11],
) {
    let trade = trades[trade_index];
    trades[trade_index].exit_time = Some(exit_time);
    trades[trade_index].is_win = Some(is_win);
    totals[trade.rsi_bucket] += 1;
    if is_win {
        wins[trade.rsi_bucket] += 1;
    }
    active[match trade.side {
        ReversalSide::Bull => 0,
        ReversalSide::Bear => 1,
    }] = None;
}

#[test]
fn pine_source_still_matches_the_reference_parameters_and_formulas() {
    for fragment in [
        "input.int(55, \"Envelope Smoothness\"",
        "input.float(4.0, \"Envelope Width\"",
        "input.int(10, \"Trap Window (Candles)\"",
        "input.int(10, \"Minimum Bars Between Signals\"",
        "rsi_len       = 20",
        "input.float(0.5, \"ATR Stop Multiplier\"",
        "input.int(5000, \"Max Lookback Bars\"",
        "input.int(500, \"Max Total Trades\"",
        "basis = ta.ema(close, envelope_len)",
        "vola  = ta.atr(envelope_len)",
        "rsi   = ta.rsi(close, rsi_len)",
        "atr        = ta.atr(100) * stop_mult",
        "if close < upper_band",
        "close_above_envelope_count[1] <= trap_window",
        "if close > lower_band",
        "close_below_envelope_count[1] <= trap_window",
        "can_fire = (bar_index - last_signal_bar) >= signal_gap",
        "Bull_Stop = ta.lowest(low, 2) - atr",
        "Bear_Stop = ta.highest(high, 2) + atr",
        "if high >= bull_target.get_price(bar_index)",
        "low < bull_stop.get_price(bar_index)",
        "if low <= bear_target.get_price(bar_index)",
        "high > bear_stop.get_price(bar_index)",
    ] {
        assert!(
            PINE_SOURCE.contains(fragment),
            "Pine reference changed; review the property-test oracle for `{fragment}`"
        );
    }
}

#[test]
fn generated_ohlc_series_match_the_pine_reference() {
    let mut saw_bull_trade = false;
    let mut saw_bear_trade = false;
    let mut saw_win = false;
    for seed in 0..128_u64 {
        let len = 64 + (seed as usize * 37 % 240);
        let bars = generated_bars(seed, len);
        let expected = pine_reference(&bars);
        let actual = calculate(&bars);

        assert_eq!(actual.points.len(), expected.0.len(), "seed={seed}");
        for (index, (point, expected)) in actual.points.iter().zip(&expected.0).enumerate() {
            assert_close(point.time, expected.time, seed, index, "time");
            assert_close(point.high, expected.high, seed, index, "high");
            assert_close(point.low, expected.low, seed, index, "low");
            assert_option_close(point.upper_band, expected.upper, seed, index, "upper");
            assert_option_close(point.lower_band, expected.lower, seed, index, "lower");
            assert_option_close(point.rsi, expected.rsi, seed, index, "rsi");
            assert_eq!(
                point.bull_entry, expected.bull_entry,
                "seed={seed}, bar={index}, bull entry"
            );
            assert_eq!(
                point.bear_entry, expected.bear_entry,
                "seed={seed}, bar={index}, bear entry"
            );
        }

        assert_trades_equal(&actual.trades, &expected.1, seed);
        for trade in actual.trades.iter() {
            saw_bull_trade |= trade.side == ReversalSide::Bull;
            saw_bear_trade |= trade.side == ReversalSide::Bear;
            saw_win |= trade.is_win == Some(true);
        }
    }
    assert!(saw_bull_trade, "generated cases must exercise bull trades");
    assert!(saw_bear_trade, "generated cases must exercise bear trades");
    assert!(saw_win, "generated cases must exercise winning exits");
}

#[test]
fn generated_stop_scenarios_match_the_pine_reference() {
    for seed in 0..64 {
        let entry = 80.0 + seed as f64 * 1.25;
        let stop_distance = 0.25 + seed as f64 / 32.0;
        for side in [ReversalSide::Bull, ReversalSide::Bear] {
            let target = match side {
                ReversalSide::Bull => entry + 4.0 * stop_distance,
                ReversalSide::Bear => entry - 4.0 * stop_distance,
            };
            let mut rows = Vec::new();
            let mut pine_rows = Vec::new();
            for index in 0..3 {
                let (high, low) = match (side, index) {
                    (ReversalSide::Bull, 2) => (entry + stop_distance, entry - 2.0 * stop_distance),
                    (ReversalSide::Bear, 2) => (entry + 2.0 * stop_distance, entry - stop_distance),
                    _ => (entry + 0.2 * stop_distance, entry - 0.2 * stop_distance),
                };
                let signal = index == 0;
                let (bull_trap, bear_trap) = match side {
                    ReversalSide::Bull => (signal, false),
                    ReversalSide::Bear => (false, signal),
                };
                let time = index as f64 * 60.0;
                rows.push(Row {
                    time,
                    high,
                    low,
                    close: entry,
                    basis: target,
                    upper_band: None,
                    lower_band: None,
                    atr_stop: Some(stop_distance),
                    rsi: Some(50.0),
                    rsi_bucket: Some(5),
                    bull_trap,
                    bear_trap,
                    bull_entry: false,
                    bear_entry: false,
                });
                pine_rows.push(PineRow {
                    time,
                    high,
                    low,
                    close: entry,
                    basis: target,
                    upper: None,
                    lower: None,
                    stop_distance: Some(stop_distance),
                    rsi: Some(50.0),
                    bucket: Some(5),
                    bull_trap,
                    bear_trap,
                    bull_entry: false,
                    bear_entry: false,
                });
            }

            let expected = pine_trades(&mut pine_rows);
            let actual = simulate_trades(&mut rows);
            assert_trades_equal(&actual, &expected, seed);
            assert_eq!(actual.len(), 1, "seed={seed}, side={side:?}");
            assert_eq!(actual[0].is_win, Some(false), "seed={seed}, side={side:?}");
        }
    }
}

fn assert_trades_equal(actual: &[ReversalTrade], expected: &[ReversalTrade], seed: u64) {
    assert_eq!(actual.len(), expected.len(), "seed={seed}, trade count");
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(
            actual.side, expected.side,
            "seed={seed}, trade={index}, side"
        );
        assert_close(
            actual.entry_time,
            expected.entry_time,
            seed,
            index,
            "entry time",
        );
        assert_close(
            actual.entry_price,
            expected.entry_price,
            seed,
            index,
            "entry price",
        );
        assert_close(actual.target, expected.target, seed, index, "target");
        assert_option_close(actual.stop, expected.stop, seed, index, "stop");
        assert_option_close(
            actual.exit_time,
            expected.exit_time,
            seed,
            index,
            "exit time",
        );
        assert_option_close(actual.rsi, expected.rsi, seed, index, "trade RSI");
        assert_eq!(
            actual.rsi_bucket, expected.rsi_bucket,
            "seed={seed}, trade={index}, RSI bucket"
        );
        assert_eq!(
            actual.win_probability_pct, expected.win_probability_pct,
            "seed={seed}, trade={index}, probability"
        );
        assert_eq!(
            actual.is_win, expected.is_win,
            "seed={seed}, trade={index}, result"
        );
    }
}

fn assert_option_close(
    actual: Option<f64>,
    expected: Option<f64>,
    seed: u64,
    index: usize,
    field: &str,
) {
    match (actual, expected) {
        (Some(actual), Some(expected)) => assert_close(actual, expected, seed, index, field),
        (None, None) => {}
        _ => panic!("seed={seed}, index={index}, {field}: {actual:?} != {expected:?}"),
    }
}

fn assert_close(actual: f64, expected: f64, seed: u64, index: usize, field: &str) {
    let tolerance = FLOAT_EPSILON * expected.abs().max(1.0);
    assert!(
        (actual - expected).abs() <= tolerance,
        "seed={seed}, index={index}, {field}: actual={actual}, expected={expected}, tolerance={tolerance}"
    );
}

fn generated_bars(seed: u64, len: usize) -> Vec<BarSnapshot> {
    let mut random = DeterministicRng(seed + 1);
    let base = 100.0 + seed as f64 * 0.1;
    let mut close = base;
    let mut bars = Vec::with_capacity(len);
    for index in 0..len {
        let open = close;
        close = match index % 89 {
            37 => base + 45.0,
            38 => base,
            67 => base - 45.0,
            68 => base,
            _ => close + (random.unit() - 0.5) * 4.0,
        };
        let wick = 0.1 + random.unit() * 2.0;
        let high = open.max(close) + wick;
        let low = open.min(close) - wick;
        let timestamp_ms = index as u64 * 60_000;
        bars.push(BarSnapshot {
            timestamp_ms,
            candle: Candle {
                timestamp_ms,
                open,
                high,
                low,
                close,
                volume: 1.0 + random.unit() * 100.0,
            },
            is_final: true,
        });
    }
    bars
}

struct DeterministicRng(u64);

impl DeterministicRng {
    fn unit(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1_u64 << 53) as f64
    }
}
