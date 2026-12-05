import unittest
from types import SimpleNamespace
from unittest.mock import Mock

from cheap.cheap import (
    BAR_MS,
    calculate_indicators,
    create_figure,
    create_ohlcv_figure,
    describe_latest_bar,
    load_bars,
    parse_server_bars,
)


class CheapChartTests(unittest.TestCase):
    @staticmethod
    def server_bar(timestamp):
        return {
            "timestamp": str(timestamp),
            "header": {"price_scale": 2, "quantity_scale": 3},
            "price": {
                "open": "10025",
                "high": "10250",
                "low": "9950",
                "close": "10100",
            },
            "volume_flow": {
                "total_qty": "9000",
                "buy_qty": "2000",
                "sell_qty": "7000",
            },
        }

    def test_parse_server_bars_applies_bar_scales_without_dropping_old_data(self):
        bars = parse_server_bars(
            [self.server_bar(1_000), self.server_bar(2_000)]
        )

        self.assertEqual([bar["time"] for bar in bars], [1_000, 2_000])
        self.assertEqual(
            (bars[0]["open"], bars[0]["close"], bars[0]["volume"]),
            (100.25, 101.0, 9.0),
        )

    def test_load_bars_reads_the_shared_feed_snapshot(self):
        session = Mock()
        response = session.get.return_value
        response.json.return_value = {
            "success": True,
            "data": {
                "source": "binance",
                "symbol": "BTCUSDT",
                "timeframe": "5m",
                "status": "conectado",
                "bars": [self.server_bar(BAR_MS)],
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
        self.assertEqual(bars[0]["time"], BAR_MS)
        self.assertEqual(status, "conectado")

    def test_describe_latest_bar_reports_stale_data_instead_of_hiding_it(self):
        self.assertEqual(
            describe_latest_bar([{"time": 0}], current_ms=25 * 60 * 60_000),
            "última Bar hace 1d 1h",
        )

    def test_indicators_use_recent_history_and_20_bar_relative_volume(self):
        bars = []
        for index in range(330):
            close = 40_000.0 - index
            volume = 100.0 if index == 329 else 10.0
            bars.append(
                {
                    "time": index * BAR_MS,
                    "open": close + 1.0,
                    "high": close + 2.0,
                    "low": close - 2.0,
                    "close": close,
                    "volume": volume,
                    "buy": 0.0,
                    "sell": volume,
                }
            )

        points = calculate_indicators(bars)

        self.assertTrue(points)
        self.assertEqual(points[-1]["time"], bars[-1]["time"])
        self.assertAlmostEqual(points[-1]["percentile"], 100 / 288)
        self.assertGreater(points[-1]["relative_volume"], 1.5)
        self.assertGreaterEqual(points[-1]["score"], 3)

    def test_expensive_score_mirrors_cheap_conditions(self):
        bars = []
        for index in range(330):
            close = 40_000.0 + index
            volume = 100.0 if index == 329 else 10.0
            bars.append(
                {
                    "time": index * BAR_MS,
                    "open": close - 1.0,
                    "high": close + 2.0,
                    "low": close - 2.0,
                    "close": close,
                    "volume": volume,
                    "buy": volume,
                    "sell": 0.0,
                }
            )

        point = calculate_indicators(bars)[-1]
        figure = create_ohlcv_figure(
            bars, SimpleNamespace(symbol="BTCUSDT"), "prueba"
        )

        self.assertGreaterEqual(point["expensive_score"], 3)
        self.assertGreater(point["expensive_score"], point["score"])
        heatmap = next(trace for trace in figure.data if trace.type == "heatmap")
        heat_values = [value for row in heatmap.z for value in row if value is not None]
        self.assertLess(min(heat_values), 0)

    def test_figure_has_3d_scatter_and_cheap_zone(self):
        bars = []
        for index in range(330):
            close = 40_000.0 - index
            bars.append(
                {
                    "time": index * BAR_MS,
                    "open": close + 1.0,
                    "high": close + 2.0,
                    "low": close - 2.0,
                    "close": close,
                    "volume": 10.0,
                    "buy": 2.0,
                    "sell": 8.0,
                }
            )
        args = SimpleNamespace(symbol="BTCUSDT")

        figure = create_figure(bars, args, "prueba")

        self.assertEqual(figure.data[0].type, "mesh3d")
        self.assertTrue(any(trace.type == "scatter3d" for trace in figure.data))
        self.assertIn("Bars /server", figure.layout.title.text)
        figure.to_json()

    def test_ohlcv_chart_has_volume_and_cheap_background_heatmap(self):
        bars = []
        for index in range(330):
            close = 40_000.0 - index
            bars.append(
                {
                    "time": index * BAR_MS,
                    "open": close + 1.0,
                    "high": close + 2.0,
                    "low": close - 2.0,
                    "close": close,
                    "volume": 10.0,
                    "buy": 0.0,
                    "sell": 10.0,
                }
            )
        figure = create_ohlcv_figure(
            bars, SimpleNamespace(symbol="BTCUSDT"), "prueba"
        )

        heatmap = next(trace for trace in figure.data if trace.type == "heatmap")
        heat_values = [value for row in heatmap.z for value in row if value is not None]
        self.assertGreater(max(heat_values), 0)
        self.assertEqual(heatmap.colorbar.ticktext, ("Cara", "Neutral", "Barata"))
        self.assertTrue(any(trace.type == "candlestick" for trace in figure.data))
        self.assertTrue(any(trace.type == "bar" for trace in figure.data))
        self.assertIn("fondo 3D", figure.layout.title.text)
        figure.to_json()


if __name__ == "__main__":
    unittest.main()
