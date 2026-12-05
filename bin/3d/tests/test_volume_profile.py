import unittest
from unittest.mock import Mock

import numpy as np

from vp.volume_profile import (
    BAR_MS,
    calcular_superficie,
    load_bars,
    parse_server_bars,
    value_area,
)


def server_bar(timestamp, revision=1):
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
        "identity": {"coverage_flags": 0},
        "price": {
            "open": "10000000000",
            "high": "10200000000",
            "low": "9900000000",
            "close": "10100000000",
        },
        "footprint": {
            "levels": [
                {
                    "price": "10000000000",
                    "buy_qty": "200000000",
                    "sell_qty": "100000000",
                    "total_qty": "300000000",
                },
                {
                    "price": "10100000000",
                    "buy_qty": "400000000",
                    "sell_qty": "0",
                    "total_qty": "400000000",
                },
            ]
        },
    }


class VolumeProfileFeedTests(unittest.TestCase):
    def test_parser_converts_footprint_and_keeps_latest_revision(self):
        first = server_bar(BAR_MS, revision=1)
        revised = server_bar(BAR_MS, revision=2)
        revised["footprint"]["levels"][0]["total_qty"] = "500000000"
        revised["footprint"]["levels"][0]["buy_qty"] = "400000000"

        bars = parse_server_bars(
            [first, revised, server_bar(2 * BAR_MS)],
            "binance",
            "BTCUSDT",
        )

        self.assertEqual(len(bars), 2)
        self.assertEqual(bars[0]["revision"], 2)
        self.assertEqual(bars[0]["close"], 101.0)
        self.assertAlmostEqual(bars[0]["volume"], 9.0)
        self.assertAlmostEqual(bars[0]["delta"], 7.0)

    def test_loader_reads_the_shared_feed_snapshot(self):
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
        response.raise_for_status.assert_called_once_with()
        self.assertEqual(len(bars), 1)
        self.assertEqual(status, "conectado")

    def test_surface_uses_footprint_prices_and_leaves_empty_time_slices(self):
        bars = parse_server_bars(
            [server_bar(0), server_bar(2 * BAR_MS)],
            "binance",
            "BTCUSDT",
        )

        surface = calcular_superficie(
            bars,
            fin_ms=24 * 60 * 60_000,
            slice_min=5,
            bins=8,
            modo="franja",
        )

        self.assertIsNotNone(surface)
        Z, _time_edges, prices = surface
        self.assertEqual(Z.shape, (288, 8))
        self.assertAlmostEqual(float(Z.sum()), 14.0)
        self.assertEqual(len(prices), 8)

    def test_value_area_starts_at_point_of_control(self):
        prices = np.asarray([1.0, 2.0, 3.0, 4.0])

        poc, vah, val = value_area(np.asarray([1.0, 8.0, 2.0, 1.0]), prices)

        self.assertEqual(poc, 2.0)
        self.assertGreaterEqual(vah, poc)
        self.assertLessEqual(val, poc)


if __name__ == "__main__":
    unittest.main()
