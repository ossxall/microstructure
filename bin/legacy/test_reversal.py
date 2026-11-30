import unittest

from reversal import (
    _ema,
    _rma,
    calculate_indicators,
    find_traps,
    simulate_trades,
)


def candle(index, **values):
    row = {
        "timestamp_ms": index * 300_000,
        "timestamp": f"2026-01-01T00:{index:02d}:00Z",
        "open": 100.0,
        "high": 101.0,
        "low": 99.0,
        "close": 100.0,
        "volume": 1.0,
    }
    row.update(values)
    return row


class ReversalTests(unittest.TestCase):
    def test_ema_starts_at_first_value(self):
        self.assertEqual(_ema([10.0, 13.0, 16.0], 2), [10.0, 12.0, 14.666666666666666])

    def test_rma_uses_sma_seed_then_wilder_smoothing(self):
        self.assertEqual(_rma([1.0, 2.0, 3.0, 4.0], 3), [None, None, 2.0, 8.0 / 3.0])

    def test_indicator_outputs_expected_columns_and_warmup(self):
        candles = [
            candle(i, open=100 + i, high=102 + i, low=99 + i, close=101 + i)
            for i in range(205)
        ]
        rows = calculate_indicators(candles)
        self.assertIsNone(rows[53]["atr"])
        self.assertIsNotNone(rows[54]["atr"])
        self.assertIsNone(rows[19]["rsi"])
        self.assertIsNotNone(rows[20]["rsi"])
        self.assertAlmostEqual(rows[-1]["rsi"], 100.0)
        self.assertIsNotNone(rows[-1]["ema200"])

    def test_trap_cooldown_limits_signals(self):
        rows = [
            candle(i, upper_band=110.0, lower_band=90.0)
            for i in range(5)
        ]
        # Vela 1: barrida de la banda superior y cierre de vuelta dentro.
        rows[1].update(high=111.0, close=105.0)
        # Vela 2 también sería una trampa, pero entra en cooldown.
        rows[2].update(high=112.0, close=105.0)
        result = find_traps(rows, trap_window=10, signal_gap=2)
        self.assertEqual(result[1]["bear_trap"], 1)
        self.assertEqual(result[2]["raw_bear_trap"], 1)
        self.assertEqual(result[2]["bear_trap"], 0)

    def test_trade_waits_two_bars_and_updates_bucket_statistics(self):
        rows = [
            candle(
                0,
                close=100.0,
                high=101.0,
                low=95.0,
                basis=110.0,
                atr_stop=1.0,
                rsi=40.0,
                rsi_bucket=4,
                bull_trap=1,
                bear_trap=0,
            ),
            candle(
                1,
                close=105.0,
                high=111.0,
                low=100.0,
                basis=110.0,
                atr_stop=1.0,
                rsi=40.0,
                rsi_bucket=4,
                bull_trap=0,
                bear_trap=0,
            ),
            candle(
                2,
                close=110.0,
                high=111.0,
                low=105.0,
                basis=110.0,
                atr_stop=1.0,
                rsi=40.0,
                rsi_bucket=4,
                bull_trap=0,
                bear_trap=0,
            ),
        ]
        trades = simulate_trades(rows, max_lookback=10, max_trades=10)
        self.assertEqual(len(trades), 1)
        self.assertEqual(trades[0]["result"], "win")
        self.assertEqual(trades[0]["bars_held"], 2)
        self.assertEqual(rows[1]["bull_active"], 1)
        self.assertEqual(rows[2]["bull_exit"], "win")

    def test_first_signal_probability_is_unavailable(self):
        rows = [
            candle(
                0,
                high=101.0,
                low=95.0,
                close=100.0,
                basis=110.0,
                atr_stop=1.0,
                rsi=40.0,
                rsi_bucket=4,
                bull_trap=1,
                bear_trap=0,
            )
        ]
        trades = simulate_trades(rows, max_lookback=10, max_trades=10)
        self.assertEqual(trades[0]["win_probability_pct"], "")


if __name__ == "__main__":
    unittest.main()
