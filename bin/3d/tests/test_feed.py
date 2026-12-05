import unittest

from feed import BarFeed


class SharedBarFeedTests(unittest.TestCase):
    @staticmethod
    def bar(timestamp, revision):
        return {
            "timestamp": str(timestamp),
            "revision": str(revision),
            "raw_ticks": [{"id": "removed-from-shared-cache"}],
        }

    def test_one_shared_snapshot_keeps_latest_revision_and_finality(self):
        feed = BarFeed("http://server", "binance", "BTCUSDT", "5m", 3)
        feed._merge_bar(self.bar(100, 1), is_final=False)
        feed._merge_bar(self.bar(100, 1), is_final=True)
        feed._merge_bar(self.bar(100, 0), is_final=False)

        snapshot = feed.snapshot()

        self.assertEqual(len(snapshot), 1)
        self.assertEqual(snapshot[0]["revision"], "1")
        self.assertNotIn("raw_ticks", snapshot[0])

    def test_live_event_updates_the_same_bar_cache(self):
        feed = BarFeed("http://server", "binance", "BTCUSDT", "5m", 3)
        feed._consume_event(
            '{"source":"binance","symbol":"BTCUSDT","timeframe":"5m",'
            '"is_final":false,"data":{"timestamp":"100","revision":"2"}}'
        )

        self.assertEqual(feed.snapshot()[0]["revision"], "2")


if __name__ == "__main__":
    unittest.main()
