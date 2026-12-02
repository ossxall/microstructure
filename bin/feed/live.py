"""Live-candle fan-out and the WebSocket server-side protocol."""

import json
import queue
import secrets
import select
import struct
import threading
import time
from dataclasses import dataclass, field

from .config import INTERVAL_MS, SYMBOL, logger
from .history import (
    DEFAULT_SOURCE,
    HistoryUnavailable,
    aggregate_live_source,
    bucket_start,
    load_bucket_aggregate_before,
    load_history,
    validate_source,
    validate_symbol,
    validate_timeframe,
)
from .state import STATE

MAX_CLIENT_FRAME_BYTES = 64 * 1024
LIVE_PING_SECONDS = 20
LIVE_PONG_TIMEOUT_SECONDS = 45


@dataclass(eq=False)
class LiveSubscriber:
    symbol: str
    timeframe: str
    source: str = DEFAULT_SOURCE
    messages: queue.Queue = field(default_factory=lambda: queue.Queue(maxsize=8))


class LiveHub:
    """Thread-safe subscribers, filtered by symbol and requested timeframe."""

    def __init__(self):
        self._lock = threading.RLock()
        self._subscribers = set()
        self._live_buckets = {}

    def subscribe(self, symbol, timeframe, source=DEFAULT_SOURCE):
        subscriber = LiveSubscriber(
            validate_symbol(symbol),
            validate_timeframe(timeframe),
            validate_source(source),
        )
        with self._lock:
            self._subscribers.add(subscriber)
        return subscriber

    def unsubscribe(self, subscriber):
        with self._lock:
            self._subscribers.discard(subscriber)

    def publish_source_update(self, source_candle):
        """Publish the resampled bucket updated by one stored 1m candle."""
        with self._lock:
            subscribers = [
                subscriber
                for subscriber in self._subscribers
                if subscriber.symbol == SYMBOL
                and subscriber.source == DEFAULT_SOURCE
            ]
        if not subscribers:
            return

        by_subscription = {}
        for subscriber in subscribers:
            by_subscription.setdefault(
                (subscriber.timeframe, subscriber.source), []
            ).append(subscriber)

        for (timeframe, source), listeners in by_subscription.items():
            try:
                candle = self._aggregate_update(timeframe, source_candle)
            except HistoryUnavailable:
                logger.exception("No se pudo consultar la vela para WebSocket")
                continue
            if candle is None:
                continue
            message = json.dumps(
                {
                    "type": "candle",
                    "symbol": SYMBOL,
                    "source": source,
                    "timeframe": timeframe,
                    "data": candle,
                },
                separators=(",", ":"),
                allow_nan=False,
            )
            for subscriber in listeners:
                try:
                    subscriber.messages.put_nowait(message)
                except queue.Full:
                    # Preserve the newest candle when a client is slower than
                    # the Binance source stream.
                    try:
                        subscriber.messages.get_nowait()
                    except queue.Empty:
                        pass
                    try:
                        subscriber.messages.put_nowait(message)
                    except queue.Full:
                        pass

    def _aggregate_update(self, timeframe, source_candle):
        source_open_time = int(source_candle["open_time"])
        start = bucket_start(source_open_time, timeframe)
        key = (SYMBOL, timeframe)
        with self._lock:
            state = self._live_buckets.get(key)
            if state is not None and source_open_time < state["source_open_time"]:
                # Ignore late source updates; the stream's current minute is
                # already newer and will be sent independently.
                return None

            history_revision = STATE.history_revision
            history_changed = (
                state is not None
                and state["history_revision"] != history_revision
            )
            must_seed = (
                state is None
                or state["bucket_start"] != start
                or source_open_time > state["source_open_time"] + INTERVAL_MS
                or history_changed
            )
            if must_seed:
                base = load_bucket_aggregate_before(
                    SYMBOL, timeframe, source_open_time
                )
                # If a REST correction committed while the baseline was
                # loading, reload once and retain the earlier generation so
                # the next update can detect any further concurrent change.
                if history_revision != STATE.history_revision:
                    history_revision = STATE.history_revision
                    base = load_bucket_aggregate_before(
                        SYMBOL, timeframe, source_open_time
                    )
                state = {
                    "bucket_start": start,
                    "source_open_time": source_open_time,
                    "base": base,
                    "current": None,
                    "history_revision": history_revision,
                }
                self._live_buckets[key] = state
            elif source_open_time > state["source_open_time"]:
                # Re-read persisted source bars when advancing. REST may have
                # finalized or corrected the previous candle since the last
                # WebSocket update.
                state["base"] = load_bucket_aggregate_before(
                    SYMBOL, timeframe, source_open_time
                )
                state["source_open_time"] = source_open_time
                state["history_revision"] = history_revision

            candle = aggregate_live_source(state["base"], timeframe, source_candle)
            state["current"] = dict(source_candle)
            return candle


LIVE_HUB = LiveHub()


def _send_frame(connection, opcode, payload=b""):
    payload = bytes(payload)
    length = len(payload)
    header = bytearray([0x80 | (opcode & 0x0F)])
    if length < 126:
        header.append(length)
    elif length <= 0xFFFF:
        header.append(126)
        header.extend(struct.pack("!H", length))
    else:
        header.append(127)
        header.extend(struct.pack("!Q", length))
    connection.sendall(header + payload)


def _take_frame(buffer):
    if len(buffer) < 2:
        return None
    first, second = buffer[0], buffer[1]
    fin = bool(first & 0x80)
    if first & 0x70:
        raise ValueError("bits reservados no permitidos")
    opcode = first & 0x0F
    if opcode not in {0x0, 0x1, 0x2, 0x8, 0x9, 0xA}:
        raise ValueError("opcode WebSocket no válido")
    masked = bool(second & 0x80)
    length = second & 0x7F
    offset = 2
    if length == 126:
        if len(buffer) < offset + 2:
            return None
        length = struct.unpack("!H", buffer[offset : offset + 2])[0]
        offset += 2
    elif length == 127:
        if len(buffer) < offset + 8:
            return None
        length = struct.unpack("!Q", buffer[offset : offset + 8])[0]
        offset += 8
    if length > MAX_CLIENT_FRAME_BYTES:
        raise ValueError("frame demasiado grande")
    if opcode >= 0x8 and (not fin or length > 125):
        raise ValueError("frame de control no válido")
    if not masked:
        raise ValueError("el cliente debe enmascarar los frames")
    if len(buffer) < offset + 4 + length:
        return None
    mask = buffer[offset : offset + 4]
    offset += 4
    payload = bytearray(buffer[offset : offset + length])
    for index in range(length):
        payload[index] ^= mask[index % 4]
    return opcode, bytes(payload), offset + length


def serve_live_connection(connection, subscriber, initial_message, stop_event):
    """Stream snapshots and updates until the peer or feed disconnects."""
    buffer = bytearray()
    connection.settimeout(0.5)
    try:
        _send_frame(connection, 0x1, initial_message.encode("utf-8"))
        next_ping_at = time.monotonic() + LIVE_PING_SECONDS
        pending_pong = None
        pong_deadline = None
        while not stop_event.is_set():
            try:
                message = subscriber.messages.get(timeout=0.1)
            except queue.Empty:
                message = None
            if message is not None:
                _send_frame(connection, 0x1, message.encode("utf-8"))

            readable, _, _ = select.select([connection], [], [], 0.1)
            if readable:
                chunk = connection.recv(4096)
                if not chunk:
                    break
                buffer.extend(chunk)
                while True:
                    parsed = _take_frame(buffer)
                    if parsed is None:
                        break
                    opcode, payload, consumed = parsed
                    del buffer[:consumed]
                    if opcode == 0x8:
                        _send_frame(connection, 0x8, payload[:125])
                        return
                    if opcode == 0x9:
                        _send_frame(connection, 0xA, payload)
                    elif opcode == 0xA:
                        if pending_pong == payload:
                            pending_pong = None
                            pong_deadline = None
                    elif opcode in (0x1, 0x2, 0x0):
                        _send_frame(connection, 0x8, struct.pack("!H", 1003))
                        return
                    else:
                        _send_frame(connection, 0x8, struct.pack("!H", 1002))
                        return

            now = time.monotonic()
            if pending_pong is not None and now >= pong_deadline:
                _send_frame(connection, 0x8, struct.pack("!H", 1001))
                return
            if pending_pong is None and now >= next_ping_at:
                pending_pong = secrets.token_bytes(4)
                pong_deadline = now + LIVE_PONG_TIMEOUT_SECONDS
                next_ping_at = now + LIVE_PING_SECONDS
                _send_frame(connection, 0x9, pending_pong)

        if stop_event.is_set():
            _send_frame(connection, 0x8, struct.pack("!H", 1001))
    except (OSError, ValueError, select.error):
        logger.debug("Cliente WebSocket desconectado", exc_info=True)


def initial_live_message(symbol, timeframe, source=DEFAULT_SOURCE):
    """Create the initial snapshot sent immediately after a WS handshake."""
    source = validate_source(source)
    candles = load_history(symbol, timeframe, limit=1, source=source)
    candle = candles[-1] if candles else None
    return json.dumps(
        {
            "type": "snapshot",
            "symbol": symbol,
            "source": source,
            "timeframe": timeframe,
            "data": candle,
        },
        separators=(",", ":"),
        allow_nan=False,
    )
