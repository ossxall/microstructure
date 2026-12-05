import base64
import math
import unittest
from types import SimpleNamespace
from unittest.mock import Mock

from mc.mc import (
    _gauge_endpoint,
    ALPHA_SCALE_MIN,
    BAR_MS,
    N_SCALE,
    MCState,
    advance,
    alpha_scale,
    calculate_mc,
    create_figure,
    load_bars,
    parse_server_bars,
)


def server_bar(timestamp, delta=0, revision=1, side_valid=True):
    flags = 0 if side_valid else 1 << 4
    return {
        "schema_version": 4,
        "timestamp": str(timestamp),
        "source": "binance",
        "symbol": "BTCUSDT",
        "timeframe": "5m",
        "revision": str(revision),
        "bar_key": f"binance/BTCUSDT/5m/{timestamp}",
        "header": {
            "schema_version": 4,
            "timestamp": str(timestamp),
            "price_scale": 8,
            "quantity_scale": 8,
            "time_unit": 1,
        },
        "identity": {"coverage_flags": flags},
        "price": {
            "open": "10000000000",
            "high": "10100000000",
            "low": "9900000000",
            "close": str(10000000000 + timestamp // BAR_MS * 10000000),
        },
        "microstructure": {"volume_imbalance": str(delta)},
    }


def normalized_bar(timestamp, close, delta=1.0, side_valid=True):
    return {
        "time": timestamp,
        "revision": 1,
        "close": close,
        "delta": delta,
        "side_valid": side_valid,
        "coverage_flags": 0 if side_valid else 1 << 4,
    }


class MCTests(unittest.TestCase):
    def test_scale_is_cumulative_for_full_warmup_then_ema(self):
        self.assertAlmostEqual(alpha_scale(1), 1.0)
        self.assertAlmostEqual(alpha_scale(N_SCALE), 1.0 / N_SCALE)
        self.assertAlmostEqual(alpha_scale(N_SCALE + 1), ALPHA_SCALE_MIN)

    def test_small_nonzero_price_and_flow_scales_are_normalized(self):
        small_return = 1e-7
        bars = [
            normalized_bar(0, 100.0, delta=1e-7),
            normalized_bar(
                BAR_MS,
                100.0 * math.exp(small_return),
                delta=1e-7,
            ),
            normalized_bar(
                2 * BAR_MS,
                100.0 * math.exp(2 * small_return),
                delta=1e-7,
            ),
        ]

        point = calculate_mc(bars)[-1]

        self.assertAlmostEqual(point["zr"], 1.0, places=6)
        self.assertAlmostEqual(point["zf"], 1.0, places=6)

    def test_beta_readiness_matches_prior_observation_count(self):
        bars = [
            normalized_bar(
                index * BAR_MS,
                100.0 * math.exp(index * 0.001),
                delta=1.0,
            )
            for index in range(32)
        ]

        points = calculate_mc(bars)

        # La primera Bar no tiene retorno: la pareja 30 usa 29 parejas
        # previas; la pareja 31 ya puede usar las 30 requeridas.
        self.assertFalse(points[30]["beta_ready"])
        self.assertTrue(points[31]["beta_ready"])
        self.assertGreater(points[31]["beta"], 0.0)

    def test_parser_uses_bar_scales_and_side_coverage_bit(self):
        bars = parse_server_bars(
            [
                server_bar(BAR_MS, delta=150_000_000),
                server_bar(2 * BAR_MS, delta=-50_000_000, side_valid=False),
            ],
            "binance",
            "BTCUSDT",
        )
        self.assertEqual(bars[0]["open"], 100.0)
        self.assertEqual(bars[0]["close"], 100.1)
        self.assertEqual(bars[0]["high"], 101.0)
        self.assertEqual(bars[0]["low"], 99.0)
        self.assertEqual(bars[0]["delta"], 1.5)
        self.assertTrue(bars[0]["side_valid"])
        self.assertFalse(bars[1]["side_valid"])

    def test_parser_rejects_mismatched_header_timestamp(self):
        bar = server_bar(BAR_MS)
        bar["header"]["timestamp"] = str(2 * BAR_MS)
        with self.assertRaisesRegex(ValueError, "timestamp"):
            parse_server_bars([bar], "binance", "BTCUSDT")

    def test_loader_reads_community_feed_snapshot(self):
        session = Mock()
        response = session.get.return_value
        response.json.return_value = {
            "success": True,
            "data": {
                "source": "binance",
                "symbol": "BTCUSDT",
                "timeframe": "5m",
                "status": "conectado",
                "bars": [server_bar(BAR_MS)],
            },
        }
        bars, status = load_bars(
            session,
            "http://127.0.0.1:8059/",
            "binance",
            "BTCUSDT",
        )
        session.get.assert_called_once_with(
            "http://127.0.0.1:8059/bars", timeout=10
        )
        self.assertEqual(len(bars), 1)
        self.assertEqual(status, "conectado")

    def test_short_gap_does_not_pair_multibar_return_with_current_flow(self):
        state = MCState()
        advance(state, normalized_bar(0, 100.0))
        advance(state, normalized_bar(BAR_MS, 101.0))
        before_price_count = state.n_price
        before_pair_count = state.n_pair

        points = advance(state, normalized_bar(3 * BAR_MS, 110.0, delta=2.0))

        self.assertEqual([point["kind"] for point in points], ["EMPTY", "BAR"])
        bar_point = points[-1]
        self.assertFalse(bar_point["price_valid"])
        self.assertIsNone(bar_point["zr"])
        self.assertIsNone(bar_point["residual"])
        self.assertEqual(state.n_price, before_price_count)
        self.assertEqual(state.n_pair, before_pair_count)
        self.assertEqual(state.n_flow, 3)  # huecos no añaden observaciones de flujo
        self.assertEqual(state.prev_close, 110.0)

        next_point = advance(
            state,
            normalized_bar(4 * BAR_MS, 111.0, delta=1.0),
        )[-1]
        self.assertTrue(next_point["price_valid"])
        self.assertAlmostEqual(
            next_point["zr"],
            math.log(111.0 / 110.0) / math.log(101.0 / 100.0),
        )

    def test_long_gap_resets_momentum_and_emits_single_break_marker(self):
        state = MCState(hist=0.8, signal=0.4)
        advance(state, normalized_bar(0, 100.0, side_valid=False))
        points = advance(
            state,
            normalized_bar((MAX_GAP_FOR_TEST + 2) * BAR_MS, 110.0, side_valid=False),
        )
        self.assertEqual([point["kind"] for point in points], ["GAP_RESET", "BAR"])
        self.assertTrue(points[-1]["gap_reset"])
        self.assertFalse(points[-1]["price_valid"])
        self.assertIsNone(points[-1]["zr"])
        self.assertEqual(points[-1]["hist"], 0.0)

    def test_readiness_separates_current_price_and_flow_quality(self):
        bars = [
            normalized_bar(index * BAR_MS, 100.0 + index, delta=1.0)
            for index in range(N_SCALE + 2)
        ]
        bars[-1]["side_valid"] = False
        point = calculate_mc(bars)[-1]
        self.assertTrue(point["ready"])
        self.assertFalse(point["flow_ready"])
        self.assertIsNone(point["zf"])

    def test_histogram_and_signal_are_bounded(self):
        bars = [
            normalized_bar(index * BAR_MS, 100.0 * (1.01**index), delta=1e9)
            for index in range(300)
        ]
        points = calculate_mc(bars)
        for point in points:
            if point["hist"] is not None:
                self.assertLessEqual(abs(point["hist"]), 3.0)
            if point["signal"] is not None:
                self.assertLessEqual(abs(point["signal"]), 3.0)

    def test_sustained_buy_and_sell_pressure_have_expected_histogram_sign(self):
        buy_bars = [
            normalized_bar(
                index * BAR_MS,
                100.0 * math.exp(index * 0.001),
                delta=2.0,
            )
            for index in range(150)
        ]
        sell_bars = [
            normalized_bar(
                index * BAR_MS,
                100.0 * math.exp(-index * 0.001),
                delta=-2.0,
            )
            for index in range(150)
        ]
        self.assertGreater(calculate_mc(buy_bars)[-1]["hist"], 0)
        self.assertLess(calculate_mc(sell_bars)[-1]["hist"], 0)

    def test_gauge_maps_zero_horizontally_and_signs_to_opposite_sides(self):
        zero_x, zero_y = _gauge_endpoint(0)
        positive_x, positive_y = _gauge_endpoint(1)
        negative_x, negative_y = _gauge_endpoint(-1)
        maximum_x, maximum_y = _gauge_endpoint(3)
        minimum_x, minimum_y = _gauge_endpoint(-3)

        self.assertAlmostEqual(zero_x, 0.82)
        self.assertAlmostEqual(zero_y, 0.0)
        self.assertGreater(positive_y, 0)
        self.assertLess(negative_y, 0)
        self.assertAlmostEqual(maximum_x, 0.0)
        self.assertAlmostEqual(maximum_y, 0.82)
        self.assertAlmostEqual(minimum_x, 0.0)
        self.assertAlmostEqual(minimum_y, -0.82)

    def test_gauge_figure_serializes(self):
        bars = [
            normalized_bar(index * BAR_MS, 100.0 + index, delta=1.0)
            for index in range(10)
        ]
        points = calculate_mc(bars)
        image = create_figure(points, SimpleNamespace(symbol="BTCUSDT"))
        self.assertTrue(image.startswith("data:image/png;base64,"))
        png = base64.b64decode(image.split(",", 1)[1])
        self.assertEqual(png[:8], b"\x89PNG\r\n\x1a\n")


MAX_GAP_FOR_TEST = 5


if __name__ == "__main__":
    unittest.main()
