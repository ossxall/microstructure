from datetime import datetime, timedelta, timezone
import unittest
from zoneinfo import ZoneInfo

from liquid_pairs import matching_quote_volumes, normalize_country


class LiquidPairsTests(unittest.TestCase):
    def test_country_normalization_removes_accents(self):
        self.assertEqual(normalize_country("  ESPAÑA "), "espana")

    def test_matching_volumes_use_local_weekday_hour_and_closed_candles(self):
        local_timezone = ZoneInfo("America/Bogota")
        target = datetime(2026, 3, 16, 14, tzinfo=local_timezone)  # lunes
        now_utc = target.astimezone(timezone.utc) + timedelta(minutes=10)

        def candle(local_open, quote_volume, close_offset_ms=3_599_999):
            open_utc = local_open.astimezone(timezone.utc)
            open_ms = int(open_utc.timestamp() * 1000)
            return [open_ms, "0", "0", "0", "0", "0", open_ms + close_offset_ms, quote_volume]

        klines = [
            candle(target - timedelta(days=7), "100"),
            candle(target - timedelta(days=14), "200"),
            candle(target - timedelta(days=21), "300"),
            candle(target - timedelta(days=1), "900"),  # día distinto
            candle(target, "1000"),  # vela de la hora consultada aún abierta
        ]

        self.assertEqual(
            matching_quote_volumes(klines, target, now_utc, local_timezone),
            [100.0, 200.0, 300.0],
        )


if __name__ == "__main__":
    unittest.main()
