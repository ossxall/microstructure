import sys
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock

ABSORPTION_DIRECTORY = Path(__file__).resolve().parents[1] / "absorption"
sys.path.insert(0, str(ABSORPTION_DIRECTORY))

from absorption_3d import (
    BAR_MS,
    absorption_points,
    absorption_surface,
    create_figure,
    load_bars,
    parse_absorption_bars,
)
from vp.volume_profile import parse_server_bars


def server_bar(timestamp, side_valid=True):
    return {
        "schema_version": 4,
        "timestamp": str(timestamp),
        "source": "binance",
        "symbol": "BTCUSDT",
        "timeframe": "5m",
        "revision": "1",
        "bar_key": f"binance/BTCUSDT/5m/{timestamp}",
        "header": {
            "schema_version": 4,
            "timestamp": str(timestamp),
            "price_scale": 8,
            "quantity_scale": 8,
            "time_unit": 1,
        },
        "identity": {"coverage_flags": 0 if side_valid else 1 << 4},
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


class AbsorptionTests(unittest.TestCase):
    @staticmethod
    def parse_raw_bars(bars, start_ms=None):
        parsed = parse_server_bars(bars, "binance", "BTCUSDT")
        return parse_absorption_bars(parsed, start_ms)

    def test_parser_uses_ohlc_and_footprint_from_shared_bars(self):
        candles = self.parse_raw_bars([server_bar(BAR_MS)])

        self.assertEqual(len(candles), 1)
        self.assertEqual(candles[0]["time"], BAR_MS)
        self.assertEqual(
            (
                candles[0]["open"],
                candles[0]["high"],
                candles[0]["low"],
                candles[0]["close"],
            ),
            (100.0, 102.0, 99.0, 101.0),
        )
        self.assertEqual((candles[0]["buy"], candles[0]["sell"]), (6.0, 1.0))
        self.assertEqual(len(candles[0]["levels"]), 2)

    def test_parser_ignores_footprint_with_unknown_aggressor_side(self):
        candles = self.parse_raw_bars([server_bar(BAR_MS, side_valid=False)])

        self.assertEqual((candles[0]["buy"], candles[0]["sell"]), (0, 0))
        self.assertEqual(candles[0]["levels"], [])

    def test_parser_filters_bars_before_visible_window(self):
        candles = self.parse_raw_bars(
            [server_bar(0), server_bar(BAR_MS)], start_ms=BAR_MS
        )

        self.assertEqual([candle["time"] for candle in candles], [BAR_MS])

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

        candles, status = load_bars(
            session,
            "http://127.0.0.1:8059/",
            "binance",
            "BTCUSDT",
        )

        session.get.assert_called_once_with(
            "http://127.0.0.1:8059/bars", timeout=10
        )
        self.assertEqual(len(candles), 1)
        self.assertEqual(status, "conectado")

    def test_buy_pressure_rejected_near_high_is_sell_absorption(self):
        candle = {
            "time": 0,
            "open": 100.0,
            "close": 99.5,
            "high": 102.0,
            "low": 99.0,
            "buy": 800.0,
            "sell": 200.0,
            "levels": [
                {"price": 101.5, "buy": 500.0, "sell": 10.0},
                {"price": 100.5, "buy": 200.0, "sell": 20.0},
            ],
        }

        events = absorption_points([candle], price_step=0.1)

        self.assertTrue(events)
        self.assertTrue(all(event["kind"] == "buy" for event in events))
        self.assertTrue(all(event["price"] >= 100.5 for event in events))

    def test_sell_pressure_rejected_near_low_is_buy_absorption(self):
        candle = {
            "time": 0,
            "open": 100.0,
            "close": 100.6,
            "high": 101.0,
            "low": 98.0,
            "buy": 200.0,
            "sell": 800.0,
            "levels": [
                {"price": 98.5, "buy": 10.0, "sell": 500.0},
                {"price": 99.2, "buy": 20.0, "sell": 200.0},
            ],
        }

        events = absorption_points([candle], price_step=0.1)

        self.assertTrue(events)
        self.assertTrue(all(event["kind"] == "sell" for event in events))
        self.assertTrue(all(event["price"] <= 99.5 for event in events))

    def test_strong_delta_with_matching_price_progress_is_not_absorption(self):
        candle = {
            "time": 0,
            "open": 100.0,
            "close": 101.0,
            "high": 101.0,
            "low": 100.0,
            "buy": 900.0,
            "sell": 100.0,
            "levels": [{"price": 100.75, "buy": 900.0, "sell": 100.0}],
        }

        self.assertEqual(absorption_points([candle], price_step=0.1), [])

    def test_max_points_caps_events_during_collection(self):
        candle = {
            "time": 0,
            "open": 100.0,
            "close": 100.6,
            "high": 101.0,
            "low": 98.0,
            "buy": 200.0,
            "sell": 800.0,
            "levels": [
                {"price": 98.5, "buy": 10.0, "sell": 500.0},
                {"price": 99.2, "buy": 20.0, "sell": 200.0},
                {"price": 99.4, "buy": 5.0, "sell": 100.0},
            ],
        }

        events = absorption_points([candle], price_step=0.1, max_points=1)

        self.assertEqual(len(events), 1)

    def test_surface_forms_positive_and_negative_relief_by_absorption_side(self):
        candles = [
            {"time": 0, "low": 98.0, "high": 102.0},
            {"time": BAR_MS, "low": 98.0, "high": 102.0},
        ]
        events = [
            {"time": 0, "price": 99.0, "score": 4.0, "kind": "sell"},
            {"time": BAR_MS, "price": 101.0, "score": 3.0, "kind": "buy"},
        ]

        _, relief = absorption_surface(candles, events, price_bins=9)

        self.assertGreater(max(max(row) for row in relief), 0)
        self.assertLess(min(min(row) for row in relief), 0)

    def test_figure_renders_surface_with_contour_lines(self):
        candle = {
            "time": 0,
            "open": 100.0,
            "close": 100.6,
            "high": 101.0,
            "low": 98.0,
            "buy": 200.0,
            "sell": 800.0,
            "levels": [
                {"price": 98.5, "buy": 10.0, "sell": 500.0},
                {"price": 99.2, "buy": 20.0, "sell": 200.0},
            ],
        }
        args = SimpleNamespace(
            symbol="BTCUSDT",
            price_bins=12,
            price_step=0,
            min_strength=0.08,
            max_points=100,
            hours=1,
        )

        figure = create_figure([candle], args, "prueba")

        self.assertEqual(figure.data[0].type, "surface")
        self.assertTrue(figure.data[0].contours.z.show)
        self.assertEqual(len(figure.data[0].z), 1)
        self.assertGreater(figure.layout.scene.camera.eye.y, 0)
        figure.to_json()


if __name__ == "__main__":
    unittest.main()
