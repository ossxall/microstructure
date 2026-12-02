use crate::{
    charts::{ReversalIndicatorData, ReversalPoint, ReversalSide, ReversalTrade},
    market::BarSnapshot,
};

#[cfg(test)]
#[path = "property_tests.rs"]
mod property_tests;

const ENVELOPE_LEN: usize = 55;
const ENVELOPE_MULTIPLIER: f64 = 4.0;
const TRAP_WINDOW: usize = 10;
const SIGNAL_GAP: usize = 10;
const RSI_LEN: usize = 20;
const STOP_ATR_LEN: usize = 100;
const STOP_MULTIPLIER: f64 = 0.5;
const MAX_LOOKBACK: usize = 5_000;
const MAX_TRADES: usize = 500;

#[derive(Clone, Copy, Debug)]
struct Row {
    time: f64,
    high: f64,
    low: f64,
    close: f64,
    basis: f64,
    upper_band: Option<f64>,
    lower_band: Option<f64>,
    atr_stop: Option<f64>,
    rsi: Option<f64>,
    rsi_bucket: Option<usize>,
    bull_trap: bool,
    bear_trap: bool,
    bull_entry: bool,
    bear_entry: bool,
}

pub(super) fn calculate(bars: &[BarSnapshot]) -> ReversalIndicatorData {
    if bars.is_empty() {
        return ReversalIndicatorData::default();
    }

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

    let basis = ema(&closes, ENVELOPE_LEN);
    let envelope_atr = rma(
        &true_ranges.iter().copied().map(Some).collect::<Vec<_>>(),
        ENVELOPE_LEN,
    );
    let stop_atr = rma(
        &true_ranges.iter().copied().map(Some).collect::<Vec<_>>(),
        STOP_ATR_LEN,
    );
    let average_gain = rma(&gains, RSI_LEN);
    let average_loss = rma(&losses, RSI_LEN);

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
            let rsi_bucket = rsi.map(|value| ((value / 10.0 + 0.5).floor() as usize).min(10));
            let atr = envelope_atr[index];

            Row {
                time: bar.candle.timestamp_ms as f64 / 1_000.0,
                high: bar.candle.high,
                low: bar.candle.low,
                close: bar.candle.close,
                basis: basis[index],
                upper_band: atr.map(|atr| basis[index] + ENVELOPE_MULTIPLIER * atr),
                lower_band: atr.map(|atr| basis[index] - ENVELOPE_MULTIPLIER * atr),
                atr_stop: stop_atr[index].map(|atr| atr * STOP_MULTIPLIER),
                rsi,
                rsi_bucket,
                bull_trap: false,
                bear_trap: false,
                bull_entry: false,
                bear_entry: false,
            }
        })
        .collect::<Vec<_>>();

    find_traps(&mut rows);
    let trades = simulate_trades(&mut rows);
    let points = rows
        .iter()
        .map(|row| ReversalPoint {
            time: row.time,
            high: row.high,
            low: row.low,
            upper_band: row.upper_band,
            lower_band: row.lower_band,
            rsi: row.rsi,
            bull_entry: row.bull_entry,
            bear_entry: row.bear_entry,
        })
        .collect::<Vec<_>>();

    ReversalIndicatorData {
        points: points.into(),
        trades: trades.into(),
    }
}

fn ema(values: &[f64], length: usize) -> Vec<f64> {
    let Some((&first, remaining)) = values.split_first() else {
        return Vec::new();
    };
    let alpha = 2.0 / (length as f64 + 1.0);
    let mut previous = first;
    let mut result = Vec::with_capacity(values.len());
    result.push(previous);
    for value in remaining {
        previous = alpha * value + (1.0 - alpha) * previous;
        result.push(previous);
    }
    result
}

fn rma(values: &[Option<f64>], length: usize) -> Vec<Option<f64>> {
    let mut result = vec![None; values.len()];
    let mut seed_sum = 0.0;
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
            seed_sum += value;
            seed_count += 1;
            if seed_count == length {
                let seed = seed_sum / length as f64;
                previous = Some(seed);
                result[index] = Some(seed);
            }
        }
    }

    result
}

fn find_traps(rows: &mut [Row]) {
    let mut above_count = 0;
    let mut below_count = 0;
    let mut last_signal_bar = None;

    for index in 0..rows.len() {
        let mut raw_bear = false;
        let mut raw_bull = false;
        if index > 0
            && let (Some(upper), Some(lower)) = (rows[index].upper_band, rows[index].lower_band)
        {
            let previous_close = rows[index - 1].close;
            if rows[index].close < upper {
                raw_bear = (rows[index].high > upper && previous_close < upper
                    || previous_close > upper)
                    && above_count <= TRAP_WINDOW;
            }
            if rows[index].close > lower {
                raw_bull = (rows[index].low < lower && previous_close > lower
                    || previous_close < lower)
                    && below_count <= TRAP_WINDOW;
            }
        }

        above_count = match rows[index].upper_band {
            Some(upper) if rows[index].close > upper => above_count + 1,
            _ => 0,
        };
        below_count = match rows[index].lower_band {
            Some(lower) if rows[index].close < lower => below_count + 1,
            _ => 0,
        };

        let can_fire = last_signal_bar.is_none_or(|last| index.saturating_sub(last) >= SIGNAL_GAP);
        let bear_trap = raw_bear && can_fire;
        let bull_trap = raw_bull && can_fire;
        if bull_trap || bear_trap {
            last_signal_bar = Some(index);
        }
        rows[index].bear_trap = bear_trap;
        rows[index].bull_trap = bull_trap;
    }
}

fn simulate_trades(rows: &mut [Row]) -> Vec<ReversalTrade> {
    let mut bull_total = [0_u32; 11];
    let mut bull_wins = [0_u32; 11];
    let mut bear_total = [0_u32; 11];
    let mut bear_wins = [0_u32; 11];
    let mut trades = Vec::<ReversalTrade>::new();
    let mut active = [None, None];
    let mut total_entries = 0;
    let mut last_signal_bar = None;

    for index in 0..rows.len() {
        if rows[index].bull_trap || rows[index].bear_trap {
            last_signal_bar = Some(index);
        }
        let allowed_by_limits =
            rows.len() - 1 - index <= MAX_LOOKBACK && total_entries < MAX_TRADES;

        if rows[index].bull_trap && active[0].is_none() && allowed_by_limits {
            open_trade(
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
            && last_signal_bar.is_none_or(|last| index.saturating_sub(last) > 1)
        {
            let trade = trades[trade_index];
            if rows[index].high >= trade.target {
                trades[trade_index].exit_time = Some(rows[index].time);
                trades[trade_index].is_win = Some(true);
                bull_total[trade.rsi_bucket] += 1;
                bull_wins[trade.rsi_bucket] += 1;
                active[0] = None;
            } else if trade.stop.is_some_and(|stop| rows[index].low < stop) {
                trades[trade_index].exit_time = Some(rows[index].time);
                trades[trade_index].is_win = Some(false);
                bull_total[trade.rsi_bucket] += 1;
                active[0] = None;
            }
        }

        if rows[index].bear_trap && active[1].is_none() && allowed_by_limits {
            open_trade(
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
            && last_signal_bar.is_none_or(|last| index.saturating_sub(last) > 1)
        {
            let trade = trades[trade_index];
            if rows[index].low <= trade.target {
                trades[trade_index].exit_time = Some(rows[index].time);
                trades[trade_index].is_win = Some(true);
                bear_total[trade.rsi_bucket] += 1;
                bear_wins[trade.rsi_bucket] += 1;
                active[1] = None;
            } else if trade.stop.is_some_and(|stop| rows[index].high > stop) {
                trades[trade_index].exit_time = Some(rows[index].time);
                trades[trade_index].is_win = Some(false);
                bear_total[trade.rsi_bucket] += 1;
                active[1] = None;
            }
        }
    }

    trades
}

fn open_trade(
    rows: &mut [Row],
    trades: &mut Vec<ReversalTrade>,
    active: &mut [Option<usize>; 2],
    total_entries: &mut usize,
    index: usize,
    side: ReversalSide,
    totals: &[u32; 11],
    wins: &[u32; 11],
) {
    let recent_start = index.saturating_sub(1);
    let stop = rows[index].atr_stop.map(|stop_distance| match side {
        ReversalSide::Bull => {
            rows[recent_start..=index]
                .iter()
                .map(|row| row.low)
                .fold(f64::INFINITY, f64::min)
                - stop_distance
        }
        ReversalSide::Bear => {
            rows[recent_start..=index]
                .iter()
                .map(|row| row.high)
                .fold(f64::NEG_INFINITY, f64::max)
                + stop_distance
        }
    });
    let bucket = rows[index].rsi_bucket.unwrap_or(0);
    let attempts = totals[bucket];
    let win_probability_pct = (attempts > 0)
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
        win_probability_pct,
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

#[cfg(test)]
mod tests {
    use crate::market::{BarSnapshot, Candle};

    use super::{ENVELOPE_LEN, Row, STOP_ATR_LEN, calculate, find_traps, rma, simulate_trades};

    fn bar(index: usize, close: f64, high: f64, low: f64) -> BarSnapshot {
        BarSnapshot {
            timestamp_ms: index as u64 * 60_000,
            candle: Candle {
                timestamp_ms: index as u64 * 60_000,
                open: close,
                high,
                low,
                close,
                volume: 1.0,
            },
            is_final: true,
        }
    }

    #[test]
    fn bands_rsi_and_stop_atr_match_their_wilder_warmups() {
        let bars = (0..STOP_ATR_LEN)
            .map(|index| {
                let close = 100.0 + index as f64;
                bar(index, close, close + 1.0, close - 1.0)
            })
            .collect::<Vec<_>>();

        let data = calculate(&bars);
        assert!(data.points[ENVELOPE_LEN - 2].upper_band.is_none());
        assert!(data.points[ENVELOPE_LEN - 1].upper_band.is_some());
        assert_eq!(data.points[19].rsi, None);
        assert_eq!(data.points[20].rsi, Some(100.0));
        let last = data.points[ENVELOPE_LEN - 1];
        assert!((last.upper_band.unwrap() - last.lower_band.unwrap() - 16.0).abs() < 1e-10);
        let stop_atr = rma(&vec![Some(2.0); STOP_ATR_LEN], STOP_ATR_LEN);
        assert_eq!(stop_atr[STOP_ATR_LEN - 2], None);
        assert_eq!(stop_atr[STOP_ATR_LEN - 1], Some(2.0));
    }

    #[test]
    fn rma_seeds_with_an_sma_and_skips_missing_values() {
        assert_eq!(
            rma(&[None, Some(2.0), Some(4.0), Some(6.0)], 2),
            [None, None, Some(3.0), Some(4.5)]
        );
    }

    #[test]
    fn trap_window_and_signal_gap_follow_close_based_rules() {
        let mut rows = (0..3)
            .map(|index| super::Row {
                time: index as f64,
                high: 11.0,
                low: 5.0,
                close: if index == 0 { 10.0 } else { 9.0 },
                basis: 9.0,
                upper_band: Some(10.0),
                lower_band: Some(0.0),
                atr_stop: None,
                rsi: Some(50.0),
                rsi_bucket: Some(5),
                bull_trap: false,
                bear_trap: false,
                bull_entry: false,
                bear_entry: false,
            })
            .collect::<Vec<_>>();

        find_traps(&mut rows);
        assert!(rows[2].bear_trap);
    }

    #[test]
    fn trade_simulation_respects_signal_cooldown_and_updates_bucket_probability() {
        let mut rows = (0..6)
            .map(|index| Row {
                time: index as f64,
                high: if matches!(index, 1 | 2 | 5) {
                    11.0
                } else {
                    9.0
                },
                low: 8.0,
                close: 9.0,
                basis: 10.0,
                upper_band: None,
                lower_band: None,
                atr_stop: None,
                rsi: Some(50.0),
                rsi_bucket: Some(5),
                bull_trap: matches!(index, 0 | 3),
                bear_trap: false,
                bull_entry: false,
                bear_entry: false,
            })
            .collect::<Vec<_>>();

        let trades = simulate_trades(&mut rows);

        assert_eq!(trades.len(), 2);
        assert!(rows[0].bull_entry);
        assert_eq!(trades[0].exit_time, Some(2.0));
        assert_eq!(trades[0].is_win, Some(true));
        assert_eq!(trades[1].win_probability_pct, Some(100));
        assert_eq!(trades[1].exit_time, Some(5.0));
    }

    #[test]
    fn empty_input_returns_empty_indicator_data() {
        let data = calculate(&[]);
        assert!(data.points.is_empty());
        assert!(data.trades.is_empty());
    }
}
