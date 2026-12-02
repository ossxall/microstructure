import json
import tempfile
import time
import unittest
from io import BytesIO
from pathlib import Path
from unittest import mock

from feed import database, history, rest, status, websocket
from feed.config import INTERVAL, SYMBOL
from feed.history import (
    UnsupportedSource,
    bucket_start,
    bucket_end,
    load_bucket_candle,
    validate_source,
)
from feed.live import LiveHub, initial_live_message
from feed.state import STATE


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

    def test_websocket_upgrade_response_uses_http_11(self):
        handler = object.__new__(status._StatusHandler)
        handler.wfile = BytesIO()
        handler.requestline = "GET /live/feed/ws HTTP/1.1"
        handler.request_version = "HTTP/1.1"
        handler.client_address = ("127.0.0.1", 12345)

        handler.send_response(101, "Switching Protocols")
        handler.send_header("Upgrade", "websocket")
        handler.send_header("Connection", "Upgrade")
        handler.end_headers()

        response_line = handler.wfile.getvalue().split(b"\r\n", 1)[0]
        self.assertEqual(response_line, b"HTTP/1.1 101 Switching Protocols")

    def test_source_parameter_is_supported_by_history_and_websocket_routes(self):
        self.assertEqual(validate_source("BINANCE"), "binance")
        with self.assertRaises(UnsupportedSource):
            validate_source("other")

        history_handler = object.__new__(status._StatusHandler)
        history_handler.send_json = mock.Mock()
        with mock.patch.object(status, "load_history", return_value=[]):
            history_handler.handle_history(
                "symbol=BTCUSDT&timeframe=1m&source=binance"
            )
        history_handler.send_json.assert_called_once()
        status_code, payload = history_handler.send_json.call_args.args
        self.assertEqual(status_code, 200)
        self.assertEqual(payload["source"], "binance")

        websocket_handler = object.__new__(status._StatusHandler)
        websocket_handler.headers = {}
        websocket_handler.send_json = mock.Mock()
        websocket_handler.handle_live_websocket(
            "symbol=BTCUSDT&timeframe=1m&source=binance"
        )
        # A valid source reaches the handshake check; this fake request lacks
        # the WebSocket headers and therefore receives the expected 426.
        self.assertEqual(websocket_handler.send_json.call_args.args[0], 426)

        snapshot = json.loads(initial_live_message(SYMBOL, "1m", "binance"))
        self.assertEqual(snapshot["source"], "binance")

    def test_three_day_bucket_uses_binance_epoch_anchor(self):
        binance_open_time = 1_795_824_000_000  # 2026-11-28 00:00 UTC
        self.assertEqual(bucket_start(binance_open_time, "3d"), binance_open_time)
        self.assertEqual(
            bucket_end(binance_open_time, "3d"),
            binance_open_time + 3 * 24 * 60 * 60 * 1000,
        )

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

    def test_live_resampling_reloads_baseline_after_rest_history_correction(self):
        target_start = bucket_start(int(time.time() * 1000) - 30 * 60_000, "5m")
        for minute, high in ((0, 110), (1, 115)):
            self.save_minute(
                target_start + minute * 60_000,
                open_price=100,
                high=high,
                low=90,
                close=105,
                volume=2,
            )

        hub = LiveHub()
        current = {
            "open_time": target_start + 2 * 60_000,
            "close_time": target_start + 3 * 60_000 - 1,
            "open": 100,
            "high": 116,
            "low": 90,
            "close": 105,
            "volume": 2,
            "quote_volume": 20,
            "trades": 2,
            "taker_buy_base": 1,
            "taker_buy_quote": 10,
            "is_closed": 0,
            "source": "websocket",
        }
        first = hub._aggregate_update("5m", current)
        self.assertEqual(first["high"], 116)

        # REST corrects a closed 1m candle already included in the cached base.
        self.save_minute(
            target_start + 60_000,
            open_price=100,
            high=130,
            low=90,
            close=105,
            volume=2,
        )
        updated_current = {**current, "high": 117}

        updated = hub._aggregate_update("5m", updated_current)
        self.assertEqual(updated["high"], 130)

    def test_late_provisional_update_cannot_regress_live_aggregate(self):
        target_start = bucket_start(int(time.time() * 1000) - 30 * 60_000, "5m")
        for minute in range(2):
            self.save_minute(
                target_start + minute * 60_000,
                open_price=100,
                high=105,
                low=95,
                close=101,
                volume=2,
            )

        hub = LiveHub()
        subscriber = hub.subscribe(SYMBOL, "5m")
        previous_hub = websocket.LIVE_HUB
        websocket.LIVE_HUB = hub
        provisional = {
            "open_time": target_start + 2 * 60_000,
            "close_time": target_start + 3 * 60_000 - 1,
            "open": 101,
            "high": 110,
            "low": 95,
            "close": 102,
            "volume": 2.0,
            "quote_volume": 20.0,
            "trades": 2,
            "taker_buy_base": 1.0,
            "taker_buy_quote": 10.0,
            "is_closed": 0,
            "source": "websocket",
        }
        try:
            self.assertTrue(websocket._save_and_publish(provisional))
            subscriber.messages.get_nowait()

            corrected = {
                **provisional,
                "high": 120,
                "volume": 5.0,
                "quote_volume": 50.0,
                "is_closed": 1,
                "source": "rest",
            }
            self.assertTrue(database.save_candle(corrected))

            # A delayed WS update must be rejected both by persistence and fan-out.
            self.assertFalse(websocket._save_and_publish(provisional))
            self.assertTrue(subscriber.messages.empty())

            next_minute = {
                **provisional,
                "open_time": target_start + 3 * 60_000,
                "close_time": target_start + 4 * 60_000 - 1,
                "volume": 1.0,
                "quote_volume": 10.0,
            }
            self.assertTrue(websocket._save_and_publish(next_minute))
            message = json.loads(subscriber.messages.get_nowait())
            emitted = message["data"]
            self.assertEqual(message["source"], "binance")
            self.assertEqual(emitted["high"], 120)
            self.assertEqual(emitted["volume"], 10.0)
        finally:
            websocket.LIVE_HUB = previous_hub
            hub.unsubscribe(subscriber)

    def test_closed_history_revision_tracks_auxiliary_field_corrections(self):
        open_time = bucket_start(int(time.time() * 1000) - 30 * 60_000, "1m")
        candle = {
            "open_time": open_time,
            "close_time": open_time + 59_999,
            "open": 100.0,
            "high": 105.0,
            "low": 95.0,
            "close": 101.0,
            "volume": 2.0,
            "quote_volume": 20.0,
            "trades": 2,
            "taker_buy_base": 1.0,
            "taker_buy_quote": 10.0,
            "is_closed": 1,
            "source": "rest",
        }
        self.assertTrue(database.save_candle(candle))
        corrected = {**candle, "quote_volume": 21.0}
        self.assertTrue(database.save_candle(corrected))

        connection = database.db_connect()
        try:
            revision = connection.execute(
                "SELECT value FROM collector_state WHERE key=?",
                (database.history_revision_key(SYMBOL, INTERVAL),),
            ).fetchone()
        finally:
            connection.close()
        self.assertEqual(revision[0], "1")

    def test_unaligned_start_date_rounds_up_to_first_source_minute(self):
        start_time = 1_790_000_070_000
        first_candle_time = 1_790_000_100_000
        self.save_minute(
            first_candle_time,
            open_price=100,
            high=105,
            low=95,
            close=101,
            volume=2,
        )
        self.assertIsNone(database.get_first_missing_candle_range(start_time))

    def test_unavailable_prefix_before_symbol_listing_does_not_fail_backfill(self):
        start_time = 1_790_000_040_000
        self.save_minute(
            start_time + 60 * 60_000,
            open_price=100,
            high=105,
            low=95,
            close=101,
            volume=2,
        )
        with (
            mock.patch.object(rest, "START_TIME_MS", start_time),
            mock.patch.object(rest, "_fetch_backfill_range", return_value=0) as fetch,
        ):
            self.assertEqual(rest._backfill_historical_gaps(object()), 0)
        fetch.assert_called_once()

    def test_interrupted_initial_backfill_is_not_marked_completed(self):
        STATE.stop_event.clear()
        STATE.backfill_done.clear()
        STATE.update_diagnostics("backfill", progress_percent=0.0)
        session = mock.Mock()

        def stop_during_fetch(*args, **kwargs):
            STATE.stop_event.set()
            return 10

        try:
            with (
                mock.patch.object(rest, "create_session", return_value=session),
                mock.patch.object(rest, "get_latest_open_time", return_value=None),
                mock.patch.object(
                    rest, "_fetch_backfill_range", side_effect=stop_during_fetch
                ),
            ):
                rest.initial_backfill_worker()

            self.assertEqual(STATE.backfill_diagnostics["status"], "stopped")
            self.assertNotEqual(
                STATE.backfill_diagnostics["progress_percent"], 100.0
            )
            connection = database.db_connect()
            try:
                status = connection.execute(
                    "SELECT value FROM collector_state WHERE key='backfill_status'"
                ).fetchone()[0]
            finally:
                connection.close()
            self.assertEqual(status, "stopped")
            session.close.assert_called_once()
        finally:
            STATE.stop_event.clear()
            STATE.backfill_done.clear()


if __name__ == "__main__":
    unittest.main()
