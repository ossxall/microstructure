"""History queries and UTC resampling from the Binance 1m source candles."""

import re
import sqlite3
import time
from datetime import datetime, timezone

from .config import DB_PATH, INTERVAL, STATUS_DB_TIMEOUT, SYMBOL
from .sqlite_config import connect_sqlite

DAY_MS = 86_400_000
WEEK_MS = 7 * DAY_MS
MINUTE_MS = 60_000
WEEK_ANCHOR_MS = 4 * DAY_MS  # Binance weekly candles open on Monday 00:00 UTC.
THREE_DAY_ANCHOR_MS = 1_483_228_800_000  # 2017-01-01 00:00:00 UTC.

SUPPORTED_TIMEFRAMES = {
    "1m",
    "3m",
    "5m",
    "15m",
    "30m",
    "1h",
    "2h",
    "4h",
    "6h",
    "8h",
    "12h",
    "1d",
    "3d",
    "1w",
    "1M",
}
MAX_HISTORY_LIMIT = 1500
DEFAULT_HISTORY_LIMIT = 500
DEFAULT_SOURCE = "binance"
SUPPORTED_SOURCES = {DEFAULT_SOURCE}
_SYMBOL_PATTERN = re.compile(r"^[A-Z0-9]{2,30}$")
_CANDLE_COLUMNS = """
    open_time, close_time, open, high, low, close, volume,
    quote_volume, trades, taker_buy_base, taker_buy_quote, is_closed
"""


class InvalidHistoryRequest(ValueError):
    """A query parameter is malformed or outside the supported range."""


class UnsupportedSymbol(InvalidHistoryRequest):
    """This feed process collects only its configured Binance symbol."""


class UnsupportedSource(InvalidHistoryRequest):
    """This feed process does not collect the requested provider yet."""


class HistoryUnavailable(RuntimeError):
    """The local candle database is not available."""


def validate_symbol(value):
    symbol = str(value).strip().upper()
    if not _SYMBOL_PATTERN.fullmatch(symbol):
        raise InvalidHistoryRequest("symbol no es válido")
    if symbol != SYMBOL:
        raise UnsupportedSymbol(
            f"este feed sirve {SYMBOL}; configura FEED_SYMBOL para otro símbolo"
        )
    return symbol


def validate_source(value=DEFAULT_SOURCE):
    source = str(value).strip().lower()
    if source not in SUPPORTED_SOURCES:
        supported = ", ".join(sorted(SUPPORTED_SOURCES))
        raise UnsupportedSource(
            f"source no soportado; este feed sirve: {supported}"
        )
    return source


def validate_timeframe(value):
    timeframe = str(value).strip()
    if timeframe not in SUPPORTED_TIMEFRAMES:
        supported = ", ".join(sorted(SUPPORTED_TIMEFRAMES))
        raise InvalidHistoryRequest(
            f"timeframe no soportado; usa uno de: {supported}"
        )
    return timeframe


def validate_limit(value=DEFAULT_HISTORY_LIMIT):
    try:
        limit = int(value)
    except (TypeError, ValueError, OverflowError) as exc:
        raise InvalidHistoryRequest("limit debe ser un entero") from exc
    if not 1 <= limit <= MAX_HISTORY_LIMIT:
        raise InvalidHistoryRequest(
            f"limit debe estar entre 1 y {MAX_HISTORY_LIMIT}"
        )
    return limit


def timeframe_milliseconds(timeframe):
    timeframe = validate_timeframe(timeframe)
    if timeframe.endswith("M"):
        raise InvalidHistoryRequest("1M es un timeframe de calendario")
    unit = timeframe[-1]
    amount = int(timeframe[:-1])
    multiplier = {
        "m": MINUTE_MS,
        "h": 60 * MINUTE_MS,
        "d": DAY_MS,
        "w": WEEK_MS,
    }[unit]
    return amount * multiplier


def bucket_start(open_time_ms, timeframe):
    timeframe = validate_timeframe(timeframe)
    open_time_ms = int(open_time_ms)
    if timeframe == "1M":
        current = datetime.fromtimestamp(open_time_ms / 1000, timezone.utc)
        return int(
            datetime(current.year, current.month, 1, tzinfo=timezone.utc).timestamp()
            * 1000
        )
    duration = timeframe_milliseconds(timeframe)
    if timeframe.endswith("w"):
        return (
            (open_time_ms - WEEK_ANCHOR_MS) // duration * duration
            + WEEK_ANCHOR_MS
        )
    if timeframe == "3d":
        return (
            (open_time_ms - THREE_DAY_ANCHOR_MS) // duration * duration
            + THREE_DAY_ANCHOR_MS
        )
    return open_time_ms // duration * duration


def bucket_end(start_time_ms, timeframe):
    timeframe = validate_timeframe(timeframe)
    if timeframe != "1M":
        return int(start_time_ms) + timeframe_milliseconds(timeframe)
    current = datetime.fromtimestamp(int(start_time_ms) / 1000, timezone.utc)
    if current.month == 12:
        following = datetime(current.year + 1, 1, 1, tzinfo=timezone.utc)
    else:
        following = datetime(current.year, current.month + 1, 1, tzinfo=timezone.utc)
    return int(following.timestamp() * 1000)


def _subtract_buckets(start_time_ms, timeframe, count):
    if timeframe != "1M":
        return start_time_ms - timeframe_milliseconds(timeframe) * count
    current = datetime.fromtimestamp(start_time_ms / 1000, timezone.utc)
    month_index = current.year * 12 + current.month - 1 - count
    year, month = divmod(month_index, 12)
    return int(datetime(year, month + 1, 1, tzinfo=timezone.utc).timestamp() * 1000)


def _new_aggregate(start_time_ms):
    return {
        "open_time": int(start_time_ms),
        "open": None,
        "high": float("-inf"),
        "low": float("inf"),
        "close": None,
        "volume": 0.0,
        "quote_volume": 0.0,
        "trades": 0,
        "taker_buy_base": 0.0,
        "taker_buy_quote": 0.0,
        "source_candles": 0,
        "_all_closed": True,
    }


def _add_source_candle(aggregate, row):
    (
        open_time,
        _source_close_time,
        open_price,
        high,
        low,
        close,
        volume,
        quote_volume,
        trades,
        taker_buy_base,
        taker_buy_quote,
        is_closed,
    ) = row
    if aggregate["source_candles"] == 0:
        aggregate["open"] = float(open_price)
    aggregate["high"] = max(aggregate["high"], float(high))
    aggregate["low"] = min(aggregate["low"], float(low))
    aggregate["close"] = float(close)
    aggregate["volume"] += float(volume)
    aggregate["quote_volume"] += float(quote_volume)
    aggregate["trades"] += int(trades)
    aggregate["taker_buy_base"] += float(taker_buy_base)
    aggregate["taker_buy_quote"] += float(taker_buy_quote)
    aggregate["source_candles"] += 1
    aggregate["_all_closed"] = aggregate["_all_closed"] and bool(is_closed)


def _finish_aggregate(aggregate, timeframe, now_ms):
    start = aggregate["open_time"]
    end = bucket_end(start, timeframe)
    expected_source_candles = (end - start) // MINUTE_MS
    aggregate.update(
        close_time=end - 1,
        is_closed=bool(
            end <= now_ms
            and aggregate["source_candles"] == expected_source_candles
            and aggregate["_all_closed"]
        ),
    )
    aggregate.pop("_all_closed", None)
    return aggregate


def _aggregate_rows(rows, timeframe, now_ms):
    candles = []
    current = None
    current_start = None
    for row in rows:
        start = bucket_start(row[0], timeframe)
        if current is not None and start != current_start:
            candles.append(_finish_aggregate(current, timeframe, now_ms))
            current = None
        if current is None:
            current = _new_aggregate(start)
            current_start = start
        _add_source_candle(current, row)
    if current is not None:
        candles.append(_finish_aggregate(current, timeframe, now_ms))
    return candles


def _read_bucket_rows(symbol, timeframe, source_open_time, *, before_source=False):
    start = bucket_start(source_open_time, timeframe)
    end = int(source_open_time) if before_source else bucket_end(start, timeframe)
    connection = None
    try:
        connection = connect_sqlite(
            DB_PATH,
            timeout_ms=max(1, int(STATUS_DB_TIMEOUT * 1000)),
            read_only=True,
            query_only=True,
        )
        rows = connection.execute(
            f"""
            SELECT {_CANDLE_COLUMNS}
            FROM candles
            WHERE symbol=? AND interval=? AND open_time>=? AND open_time<?
            ORDER BY open_time
            """,
            (symbol, INTERVAL, start, end),
        ).fetchall()
        return start, rows
    except (OSError, sqlite3.Error, ValueError, OverflowError) as exc:
        raise HistoryUnavailable("No se pudo consultar la vela viva") from exc
    finally:
        if connection is not None:
            connection.close()


def load_bucket_aggregate_before(symbol, timeframe, source_open_time):
    """Load the historical part of a target bucket, excluding its live 1m bar."""
    symbol = validate_symbol(symbol)
    timeframe = validate_timeframe(timeframe)
    start, rows = _read_bucket_rows(
        symbol, timeframe, source_open_time, before_source=True
    )
    aggregate = _new_aggregate(start)
    for row in rows:
        _add_source_candle(aggregate, row)
    return aggregate


def add_source_to_aggregate(aggregate, source_candle):
    """Accumulate one normalized 1m source candle into a bucket summary."""
    _add_source_candle(
        aggregate,
        (
            source_candle["open_time"],
            source_candle["close_time"],
            source_candle["open"],
            source_candle["high"],
            source_candle["low"],
            source_candle["close"],
            source_candle["volume"],
            source_candle["quote_volume"],
            source_candle["trades"],
            source_candle["taker_buy_base"],
            source_candle["taker_buy_quote"],
            source_candle["is_closed"],
        ),
    )


def aggregate_live_source(base_aggregate, timeframe, source_candle):
    """Combine cached earlier 1m bars with the latest cumulative live 1m bar."""
    aggregate = base_aggregate.copy()
    add_source_to_aggregate(aggregate, source_candle)
    return _finish_aggregate(aggregate, timeframe, int(time.time() * 1000))


def load_history(
    symbol,
    timeframe,
    limit=DEFAULT_HISTORY_LIMIT,
    source=DEFAULT_SOURCE,
):
    """Return up to ``limit`` candles, aggregating only stored 1m source bars."""
    symbol = validate_symbol(symbol)
    timeframe = validate_timeframe(timeframe)
    limit = validate_limit(limit)
    validate_source(source)
    now_ms = int(time.time() * 1000)
    latest_bucket = bucket_start(now_ms, timeframe)
    # Read one extra bucket so a just-started/temporarily missing current
    # bucket can still fall back to the latest available candle.
    first_bucket = _subtract_buckets(latest_bucket, timeframe, limit)
    connection = None
    try:
        connection = connect_sqlite(
            DB_PATH,
            timeout_ms=max(1, int(STATUS_DB_TIMEOUT * 1000)),
            read_only=True,
            query_only=True,
        )
        cursor = connection.execute(
            f"""
            SELECT {_CANDLE_COLUMNS}
            FROM candles
            WHERE symbol=? AND interval=? AND open_time>=? AND open_time<=?
            ORDER BY open_time
            """,
            (symbol, INTERVAL, first_bucket, now_ms),
        )
        candles = _aggregate_rows(cursor, timeframe, now_ms)
        return candles[-limit:]
    except (OSError, sqlite3.Error, ValueError, OverflowError) as exc:
        raise HistoryUnavailable("No se pudo consultar el historial OHLCV") from exc
    finally:
        if connection is not None:
            connection.close()


def load_bucket_candle(symbol, timeframe, source_open_time):
    """Aggregate the target timeframe bucket touched by one live 1m candle."""
    symbol = validate_symbol(symbol)
    timeframe = validate_timeframe(timeframe)
    now_ms = int(time.time() * 1000)
    _, rows = _read_bucket_rows(symbol, timeframe, source_open_time)
    candles = _aggregate_rows(rows, timeframe, now_ms)
    return candles[0] if candles else None
