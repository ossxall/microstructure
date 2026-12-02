import unittest
from unittest import mock

from feed import websocket


class WebSocketRecoveryTests(unittest.TestCase):
    def test_failed_connection_attempt_does_not_count_as_stable(self):
        with mock.patch.object(websocket, "WS_STABLE_SECONDS", 60):
            self.assertFalse(websocket._connection_was_stable(0.0, 120.0, 0.0))

    def test_socket_must_receive_data_to_reset_recovery(self):
        with mock.patch.object(websocket, "WS_STABLE_SECONDS", 60):
            self.assertFalse(websocket._connection_was_stable(10.0, 70.0, 10.0))
            self.assertFalse(websocket._connection_was_stable(10.0, 69.9, 69.9))
            self.assertTrue(websocket._connection_was_stable(10.0, 70.0, 70.0))


if __name__ == "__main__":
    unittest.main()
