import tempfile
import time
import unittest
from pathlib import Path

from feed import database, history
from feed.config import INTERVAL, SYMBOL
from feed.history import bucket_start, bucket_end, load_bucket_candle
from feed.live import LiveHub


class FeedHistoryTests(unittest.TestCase):
    def setUp(self):
        self.temp_dir = tempfile.TemporaryDirectory()
        self.previous_database_path = database.DB_PATH
        self.previous_history_path = history.DB_PATH
        database.DB_PATH = str(Path(self.temp_dir.name) / "feed.db")
        history.DB_PATH = database.DB_PATH
        database.init_db()

    def tearDown(self):
        database.DB_PATH = self.previous_database_path
        history.DB_PATH = self.previous_history_path
        self.temp_dir.cleanup()

    def save_minute(
        self,
        open_time,
        *,
        open_price,
        high,
        low,
        close,
        volume,
        is_closed=True,
    ):
        database.save_candle(
            {
                "open_time": open_time,
                "close_time": open_time + 59_999,
                "open": open_price,
                "high": high,
                "low": low,
                "close": close,
                "volume": volume,
                "quote_volume": volume * 10,
                "trades": 2,
                "taker_buy_base": volume / 2,
                "taker_buy_quote": volume * 5,
                "is_closed": int(is_closed),
                "source": "test",
            }
        )

    def test_binance_source_interval_is_always_one_minute(self):
        self.assertEqual(INTERVAL, "1m")

    def test_aggregates_ohlcv_fields_and_closed_state(self):
        target_start = bucket_start(int(time.time() * 1000) - 30 * 60_000, "5m")
        for minute in range(5):
            self.save_minute(
                target_start + minute * 60_000,
                open_price=100 + minute,
                high=110 + minute,
                low=90 + minute,
                close=105 + minute,
                volume=2,
            )

        candle = load_bucket_candle(SYMBOL, "5m", target_start)

        self.assertEqual(candle["open_time"], target_start)
        self.assertEqual(candle["close_time"], bucket_end(target_start, "5m") - 1)
        self.assertEqual(candle["open"], 100)
        self.assertEqual(candle["high"], 114)
        self.assertEqual(candle["low"], 90)
        self.assertEqual(candle["close"], 109)
        self.assertEqual(candle["volume"], 10)
        self.assertEqual(candle["quote_volume"], 100)
        self.assertEqual(candle["trades"], 10)
        self.assertEqual(candle["source_candles"], 5)
        self.assertTrue(candle["is_closed"])

    def test_live_resampling_replaces_the_current_source_minute(self):
        target_start = bucket_start(int(time.time() * 1000) - 30 * 60_000, "5m")
        for minute in range(2):
            self.save_minute(
                target_start + minute * 60_000,
                open_price=100 + minute,
                high=110 + minute,
                low=90 + minute,
                close=105 + minute,
                volume=2,
            )
        current = {
            "open_time": target_start + 2 * 60_000,
            "close_time": target_start + 3 * 60_000 - 1,
            "open": 102,
            "high": 115,
            "low": 88,
            "close": 112,
            "volume": 3,
            "quote_volume": 30,
            "trades": 3,
            "taker_buy_base": 1.5,
            "taker_buy_quote": 15,
            "is_closed": 0,
            "source": "websocket",
        }
        self.save_minute(
            current["open_time"],
            open_price=current["open"],
            high=current["high"],
            low=current["low"],
            close=current["close"],
            volume=current["volume"],
            is_closed=False,
        )

        hub = LiveHub()
        first = hub._aggregate_update("5m", current)
        self.assertEqual(first["source_candles"], 3)
        self.assertEqual(first["volume"], 7)
        self.assertEqual(first["high"], 115)
        self.assertEqual(first["low"], 88)

        current["high"] = 118
        current["volume"] = 5
        self.save_minute(
            current["open_time"],
            open_price=current["open"],
            high=current["high"],
            low=current["low"],
            close=current["close"],
            volume=current["volume"],
            is_closed=False,
        )
        updated = hub._aggregate_update("5m", current)
        self.assertEqual(updated["source_candles"], 3)
        self.assertEqual(updated["volume"], 9)
        self.assertEqual(updated["high"], 118)


if __name__ == "__main__":
    unittest.main()
