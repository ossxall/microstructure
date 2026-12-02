#!/usr/bin/env python3
"""Descarga velas OHLCV de 30 minutos de Binance Futures USDⓈ-M."""

import argparse
import csv
import json
import sys
import time
from datetime import datetime, timezone
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode
from urllib.request import Request, urlopen


KLINES_URL = "https://fapi.binance.com/fapi/v1/klines"
INTERVAL = "30m"
INTERVAL_MS = 30 * 60 * 1000
MAX_KLINE_LIMIT = 1500
DEFAULT_LIMIT = 1000


def _utc_iso(timestamp_ms):
    return (
        datetime.fromtimestamp(timestamp_ms / 1000, tz=timezone.utc)
        .isoformat(timespec="seconds")
        .replace("+00:00", "Z")
    )


def _get_json(url, attempts=5):
    for attempt in range(attempts):
        request = Request(url, headers={"User-Agent": "microstructure-ohlcv/1.0"})
        try:
            with urlopen(request, timeout=20) as response:
                return json.loads(response.read())
        except HTTPError as exc:
            retryable = exc.code in (418, 429) or 500 <= exc.code < 600
            if not retryable or attempt == attempts - 1:
                detail = exc.read().decode("utf-8", errors="replace")[:300]
                raise RuntimeError(f"Binance HTTP {exc.code}: {detail}") from exc
            retry_after = exc.headers.get("Retry-After")
            try:
                delay = max(1.0, float(retry_after))
            except (TypeError, ValueError):
                delay = min(2**attempt, 30)
            time.sleep(delay)
        except (URLError, TimeoutError) as exc:
            if attempt == attempts - 1:
                raise RuntimeError(f"No se pudo conectar con Binance: {exc}") from exc
            time.sleep(min(2**attempt, 30))


def fetch_ohlcv(symbol="BTCUSDT", count=DEFAULT_LIMIT, now_ms=None):
    """Descarga las últimas `count` velas cerradas de 30 minutos."""
    if count < 1:
        raise ValueError("limit debe ser mayor que cero")

    symbol = symbol.upper()
    now_ms = int(time.time() * 1000) if now_ms is None else now_ms
    latest_open = (now_ms // INTERVAL_MS - 1) * INTERVAL_MS
    first_open = max(0, latest_open - (count - 1) * INTERVAL_MS)
    end_time = latest_open + INTERVAL_MS - 1
    cursor = first_open
    candles_by_time = {}

    while cursor <= latest_open and len(candles_by_time) < count:
        request_limit = min(MAX_KLINE_LIMIT, count - len(candles_by_time))
        params = urlencode(
            {
                "symbol": symbol,
                "interval": INTERVAL,
                "startTime": cursor,
                "endTime": end_time,
                "limit": request_limit,
            }
        )
        response = _get_json(f"{KLINES_URL}?{params}")
        if not isinstance(response, list):
            raise RuntimeError(f"Respuesta inesperada de Binance: {response!r}")
        if not response:
            break

        for item in response:
            if len(item) < 6:
                raise RuntimeError(f"Vela incompleta recibida de Binance: {item!r}")
            open_time = int(item[0])
            if first_open <= open_time <= latest_open:
                candles_by_time[open_time] = {
                    "timestamp": _utc_iso(open_time),
                    "timestamp_ms": open_time,
                    "open": float(item[1]),
                    "high": float(item[2]),
                    "low": float(item[3]),
                    "close": float(item[4]),
                    "volume": float(item[5]),
                }

        last_open = int(response[-1][0])
        next_cursor = last_open + INTERVAL_MS
        if next_cursor <= cursor:
            raise RuntimeError("Binance devolvió velas fuera de orden")
        cursor = next_cursor

    candles = [candles_by_time[key] for key in sorted(candles_by_time)]
    if not candles:
        raise RuntimeError(f"Binance no devolvió velas para {symbol}")
    if len(candles) < count:
        raise RuntimeError(
            f"Binance devolvió {len(candles)} de las {count} velas solicitadas "
            f"para {symbol}"
        )
    return candles


def write_csv(path, candles):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    columns = [
        "timestamp",
        "timestamp_ms",
        "open",
        "high",
        "low",
        "close",
        "volume",
    ]
    with path.open("w", newline="", encoding="utf-8") as output:
        writer = csv.DictWriter(output, fieldnames=columns)
        writer.writeheader()
        writer.writerows(candles)
    return path


def parse_args(argv=None):
    parser = argparse.ArgumentParser(
        description=(
            "Descarga OHLCV de Binance Futures USDⓈ-M "
            f"({INTERVAL}; BTCUSDT por defecto)."
        )
    )
    parser.add_argument("--symbol", default="BTCUSDT", help="símbolo, por ejemplo BTCUSDT")
    parser.add_argument(
        "--limit",
        type=int,
        default=DEFAULT_LIMIT,
        help=f"número de velas cerradas a descargar (default: {DEFAULT_LIMIT})",
    )
    parser.add_argument(
        "--output",
        help="ruta del CSV (por defecto, junto al script)",
    )
    args = parser.parse_args(argv)
    if args.limit < 1:
        parser.error("--limit debe ser mayor que cero")
    return args


def main(argv=None):
    args = parse_args(argv)
    symbol = args.symbol.upper()
    output = (
        Path(args.output)
        if args.output
        else Path(__file__).with_name(f"ohlcv_{symbol}_{INTERVAL}.csv")
    )
    try:
        candles = fetch_ohlcv(symbol, args.limit)
        write_csv(output, candles)
    except (RuntimeError, ValueError) as exc:
        print(f"Error: {exc}", file=sys.stderr)
        return 1

    print(
        f"Descargadas {len(candles)} velas {symbol} {INTERVAL} "
        f"(última cerrada: {candles[-1]['timestamp']})"
    )
    print(f"CSV: {output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
