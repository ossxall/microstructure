#!/usr/bin/env python3
"""Single shared history/live Bar feed for the 3D dashboards."""

import argparse
import json
import os
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlsplit

import requests


DEFAULT_SERVER_URL = "http://127.0.0.1:3001"
DEFAULT_SOURCE = "binance"
DEFAULT_SYMBOL = "BTCUSDT"
DEFAULT_TIMEFRAME = "5m"
DEFAULT_PORT = 8059
DEFAULT_HISTORY_BARS = 576
HISTORY_ENDPOINT = "/api/market/get-history"
WEBSOCKET_ENDPOINT = "/api/market/ws"


def websocket_url(server_url):
    """Derive the WebSocket endpoint from the market server's base URL."""
    parsed = urlsplit(server_url)
    if parsed.scheme not in ("http", "https") or not parsed.netloc:
        raise ValueError("--server-url debe ser una URL http(s) válida")
    scheme = "wss" if parsed.scheme == "https" else "ws"
    return f"{scheme}://{parsed.netloc}{WEBSOCKET_ENDPOINT}"


class BarFeed:
    """Keeps one bounded, revision-aware Bar snapshot for every dashboard."""

    def __init__(self, server_url, source, symbol, timeframe, history_bars):
        self.server_url = server_url.rstrip("/")
        self.source = source
        self.symbol = symbol
        self.timeframe = timeframe
        self.history_bars = history_bars
        self._session = requests.Session()
        self._lock = threading.Lock()
        self._stop = threading.Event()
        self._bars = {}
        self._status = "iniciando feed"

    def stop(self):
        self._stop.set()

    def status(self):
        with self._lock:
            return self._status

    def snapshot(self):
        with self._lock:
            return [
                dict(self._bars[timestamp][2])
                for timestamp in sorted(self._bars)
            ]

    def _set_status(self, status):
        with self._lock:
            self._status = status

    def _merge_bar(self, bar, is_final):
        timestamp = int(bar["timestamp"])
        revision = int(bar.get("revision", 0))
        # History and live events contain the same canonical Bar schema. Raw
        # ticks are omitted from the shared snapshot to keep every read compact.
        compact_bar = {key: value for key, value in bar.items() if key != "raw_ticks"}
        with self._lock:
            previous = self._bars.get(timestamp)
            if previous is not None and (revision, is_final) < previous[:2]:
                return
            self._bars[timestamp] = (revision, is_final, compact_bar)
            for old_timestamp in sorted(self._bars)[:-self.history_bars]:
                del self._bars[old_timestamp]

    def _load_history(self):
        response = self._session.post(
            f"{self.server_url}{HISTORY_ENDPOINT}",
            json={
                "source": self.source,
                "symbol": self.symbol,
                "timeframe": self.timeframe,
                "limit": self.history_bars,
                "include_raw_ticks": False,
            },
            timeout=30,
        )
        response.raise_for_status()
        payload = response.json()
        try:
            if not payload["success"]:
                raise RuntimeError(payload.get("message", "history request failed"))
            bars = payload["data"]["history"]
        except (KeyError, TypeError) as exc:
            raise ValueError("respuesta /get-history inválida") from exc
        if not isinstance(bars, list):
            raise ValueError("data.history debe ser una lista")
        for bar in bars:
            self._merge_bar(bar, is_final=True)

    def _consume_event(self, message):
        event = json.loads(message)
        if event.get("type") == "error":
            raise RuntimeError(event.get("message", "error en suscripción WebSocket"))
        if event.get("type") != "subscribed":
            if (
                event.get("source") != self.source
                or event.get("symbol") != self.symbol
                or event.get("timeframe") != self.timeframe
            ):
                return
            bar = event.get("data")
            if isinstance(bar, dict):
                self._merge_bar(bar, bool(event.get("is_final", True)))

    def run(self):
        # Keep the optional transport import local so the feed's data/cache
        # behavior can be tested without opening a WebSocket connection.
        try:
            import websocket
        except ImportError as exc:
            self._set_status("error: falta websocket-client")
            print(
                "Falta websocket-client; instala bin/3d/requirements.txt",
                flush=True,
            )
            return

        url = websocket_url(self.server_url)
        retry_seconds = 1
        while not self._stop.is_set():
            connection = None
            try:
                self._set_status("conectando a /server")
                connection = websocket.create_connection(url, timeout=10)
                connection.settimeout(1)
                connection.send(
                    json.dumps(
                        {
                            "action": "subscribe",
                            "source": self.source,
                            "symbol": self.symbol,
                            "timeframe": self.timeframe,
                        }
                    )
                )
                # Subscribe before reading history so live messages are queued
                # by this one socket while the REST snapshot is being loaded.
                self._set_status("cargando history")
                self._load_history()
                self._set_status("conectado · esperando Bars live")
                retry_seconds = 1

                while not self._stop.is_set():
                    try:
                        message = connection.recv()
                    except websocket.WebSocketTimeoutException:
                        continue
                    if not message:
                        raise ConnectionError("WebSocket cerrado por /server")
                    self._consume_event(message)
            except Exception as exc:
                if not self._stop.is_set():
                    self._set_status(f"reconectando: {str(exc)[:100]}")
                    print(f"Feed /server: {exc}", flush=True)
                    self._stop.wait(retry_seconds)
                    retry_seconds = min(retry_seconds * 2, 30)
            finally:
                if connection is not None:
                    connection.close()


class FeedRequestHandler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path not in ("/bars", "/health"):
            self.send_error(404)
            return

        feed = self.server.bar_feed
        body = {
            "success": True,
            "data": {
                "source": feed.source,
                "symbol": feed.symbol,
                "timeframe": feed.timeframe,
                "status": feed.status(),
                "bars": feed.snapshot() if self.path == "/bars" else [],
            },
        }
        encoded = json.dumps(body, separators=(",", ":")).encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(encoded)))
        self.end_headers()
        self.wfile.write(encoded)

    def log_message(self, format_string, *args):
        return


def main():
    parser = argparse.ArgumentParser(
        description="Feed compartido de history y Bars live de /server"
    )
    parser.add_argument(
        "--server-url",
        default=os.getenv("MARKET_SERVER_URL", DEFAULT_SERVER_URL),
    )
    parser.add_argument("--source", default=DEFAULT_SOURCE)
    parser.add_argument("--symbol", default=DEFAULT_SYMBOL)
    parser.add_argument("--timeframe", default=DEFAULT_TIMEFRAME)
    parser.add_argument("--history-bars", type=int, default=DEFAULT_HISTORY_BARS)
    parser.add_argument("--port", type=int, default=DEFAULT_PORT)
    args = parser.parse_args()
    if args.history_bars < 1:
        parser.error("--history-bars debe ser positivo")
    if not 1 <= args.port <= 65535:
        parser.error("--port debe estar entre 1 y 65535")
    try:
        websocket_url(args.server_url)
    except ValueError as exc:
        parser.error(str(exc))

    feed = BarFeed(
        args.server_url,
        args.source,
        args.symbol.upper(),
        args.timeframe,
        args.history_bars,
    )
    threading.Thread(target=feed.run, name="server-bar-feed", daemon=True).start()

    server = ThreadingHTTPServer(("127.0.0.1", args.port), FeedRequestHandler)
    server.daemon_threads = True
    server.bar_feed = feed
    print(f"Feed compartido: http://127.0.0.1:{args.port}/bars", flush=True)
    try:
        server.serve_forever(poll_interval=0.25)
    except KeyboardInterrupt:
        pass
    finally:
        feed.stop()
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    main()
