import sys
import unittest
from pathlib import Path


THREED_DIRECTORY = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(THREED_DIRECTORY / "footprint"))

from footprint_3d import (  # noqa: E402
    create_figure,
    resample_footprint,
)


def bar(timestamp, open_price, close, levels, side_valid=True):
    return {
        "time": timestamp,
        "open": open_price,
        "high": max(open_price, close) + 1,
        "low": min(open_price, close) - 1,
        "close": close,
        "side_valid": side_valid,
        "levels": levels,
    }


class Footprint3DTests(unittest.TestCase):
    def test_resamples_five_minute_bars_and_sums_price_levels(self):
        bars = [
            bar(
                0,
                100,
                101,
                [
                    {"price": 100.1, "buy": 4.0, "sell": 1.0},
                    {"price": 101.1, "buy": 1.0, "sell": 3.0},
                ],
            ),
            bar(
                5 * 60_000,
                101,
                102,
                [
                    {"price": 100.2, "buy": 2.0, "sell": 1.0},
                    {"price": 101.2, "buy": 0.0, "sell": 2.0},
                ],
            ),
            bar(
                60 * 60_000,
                102,
                103,
                [{"price": 102.1, "buy": 6.0, "sell": 1.0}],
            ),
        ]

        candles, stats = resample_footprint(
            bars, "1h", price_step=1.0, visible_bars=10
        )

        self.assertEqual(len(candles), 2)
        self.assertEqual(candles[0]["time"], 0)
        self.assertEqual(
            (candles[0]["open"], candles[0]["close"]), (100, 102)
        )
        self.assertEqual(len(candles[0]["levels"]), 2)
        self.assertEqual(candles[0]["levels"][0]["delta"], 4.0)
        self.assertEqual(candles[0]["levels"][1]["delta"], -4.0)
        self.assertEqual(stats["price_step"], 1.0)

    def test_unknown_side_bars_do_not_contribute_to_delta(self):
        bars = [
            bar(
                0,
                100,
                101,
                [{"price": 100, "buy": 100, "sell": 0}],
                side_valid=False,
            )
        ]

        candles, stats = resample_footprint(bars, "5m", price_step=1.0)

        self.assertEqual(candles[0]["levels"], [])
        self.assertEqual(stats["unknown_side_bars"], 1)

    def test_figure_contains_deformable_surface_and_numeric_labels(self):
        bars = [
            bar(
                0,
                100,
                101,
                [
                    {"price": 100, "buy": 5, "sell": 1},
                    {"price": 101, "buy": 1, "sell": 5},
                ],
            )
        ]

        figure = create_figure(
            bars,
            "BTCUSDT",
            "feed conectado",
            timeframe="5m",
            price_step=1,
        )

        surface = figure.data[0]
        self.assertEqual(surface.type, "surface")
        self.assertEqual(surface.name, "Superficie footprint")
        self.assertEqual(len(surface.z), 4)
        self.assertGreater(surface.z[0][-1], surface.z[0][0])
        labels = next(trace for trace in figure.data if trace.name == "Delta numérico")
        self.assertEqual(set(labels.text), {"+4", "-4"})
        self.assertIn("Inclinación alcista", figure.layout.title.text)
        self.assertIn("relieve local", figure.layout.title.text)
        figure.to_json()

    def test_bearish_price_move_tilts_surface_down(self):
        bars = [
            bar(
                0,
                102,
                101,
                [{"price": 101, "buy": 1, "sell": 4}],
            ),
            bar(
                5 * 60_000,
                101,
                99,
                [{"price": 100, "buy": 1, "sell": 5}],
            ),
        ]
        figure = create_figure(
            bars,
            "BTCUSDT",
            "feed conectado",
            timeframe="5m",
            price_step=1,
        )

        surface = figure.data[0]
        self.assertEqual(surface.type, "surface")
        self.assertLess(surface.z[0][-1], surface.z[0][0])
        self.assertIn("Inclinación bajista", figure.layout.title.text)
        figure.to_json()

    def test_neutral_only_levels_still_render_surface_and_zero_delta(self):
        bars = [
            bar(
                0,
                100,
                101,
                [{"price": 100, "buy": 2, "sell": 2}],
            )
        ]

        figure = create_figure(
            bars,
            "BTCUSDT",
            "feed conectado",
            timeframe="5m",
            price_step=1,
        )

        self.assertEqual(len(figure.data), 2)
        self.assertEqual(figure.data[0].type, "surface")
        self.assertEqual(list(figure.data[1].text), ["+0"])
        figure.to_json()


if __name__ == "__main__":
    unittest.main()
