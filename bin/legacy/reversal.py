#!/usr/bin/env python3
"""Port en Python de Reversal Trap Probability Bands [BigBeluga].

Descarga velas cerradas de Binance Futures USDⓈ-M (5m), calcula el indicador
y exporta las velas y las operaciones simuladas a CSV y un gráfico HTML Plotly.

Uso:
    pip install -r bin/legacy/requirements.txt
    python bin/legacy/reversal.py --symbol BTCUSDT

El Pine Script original está bajo CC BY-NC-SA 4.0. Este port conserva la
atribución y está sujeto a la misma licencia:
https://creativecommons.org/licenses/by-nc-sa/4.0/
© BigBeluga — Reversal Trap Probability Bands [BigBeluga]
"""

import argparse
import csv
import json
import math
import sys
import time
from datetime import datetime, timezone
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode
from urllib.request import Request, urlopen


BINANCE_KLINES_URL = "https://fapi.binance.com/fapi/v1/klines"
INTERVAL = "5m"
INTERVAL_MS = 5 * 60 * 1000
MAX_KLINE_LIMIT = 1500

# Valores por defecto del indicador Pine.
ENVELOPE_LEN = 55
ENVELOPE_MULTIPLIER = 4.0
TRAP_WINDOW = 10
SIGNAL_GAP = 10
RSI_LEN = 20
STOP_ATR_LEN = 100
STOP_MULTIPLIER = 0.5
MAX_LOOKBACK = 5000
MAX_TRADES = 500
WARMUP_BARS = 250


def _utc_iso(timestamp_ms):
    return (
        datetime.fromtimestamp(timestamp_ms / 1000, tz=timezone.utc)
        .isoformat(timespec="seconds")
        .replace("+00:00", "Z")
    )


def _get_json(url, attempts=5):
    for attempt in range(attempts):
        request = Request(url, headers={"User-Agent": "reversal-indicator/1.0"})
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


def fetch_klines(symbol, count, now_ms=None):
    """Descarga las últimas `count` velas completas de 5 minutos."""
    if count < 1:
        raise ValueError("count debe ser mayor que cero")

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
        response = _get_json(f"{BINANCE_KLINES_URL}?{params}")
        if not isinstance(response, list):
            raise RuntimeError(f"Respuesta inesperada de Binance: {response!r}")
        if not response:
            break

        for item in response:
            open_time = int(item[0])
            if first_open <= open_time <= latest_open:
                candles_by_time[open_time] = {
                    "timestamp_ms": open_time,
                    "timestamp": _utc_iso(open_time),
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
    return candles


def _ema(values, length):
    """EMA con inicialización en el primer dato, como ta.ema de Pine."""
    result = [None] * len(values)
    alpha = 2.0 / (length + 1)
    previous = None
    for index, value in enumerate(values):
        previous = value if previous is None else alpha * value + (1 - alpha) * previous
        result[index] = previous
    return result


def _rma(values, length):
    """RMA de Wilder (SMA inicial y luego suavizado de Wilder)."""
    result = [None] * len(values)
    seed = []
    previous = None
    for index, value in enumerate(values):
        if value is None:
            continue
        if previous is None:
            seed.append(value)
            if len(seed) == length:
                previous = sum(seed) / length
                result[index] = previous
        else:
            previous = ((length - 1) * previous + value) / length
            result[index] = previous
    return result


def calculate_indicators(candles):
    """Añade bandas, ATR, RSI y EMAs a las velas."""
    closes = [candle["close"] for candle in candles]
    true_ranges = []
    gains = [None]
    losses = [None]

    for index, candle in enumerate(candles):
        if index == 0:
            true_range = candle["high"] - candle["low"]
        else:
            previous_close = closes[index - 1]
            true_range = max(
                candle["high"] - candle["low"],
                abs(candle["high"] - previous_close),
                abs(candle["low"] - previous_close),
            )
            change = closes[index] - previous_close
            gains.append(max(change, 0.0))
            losses.append(max(-change, 0.0))
        true_ranges.append(true_range)

    basis = _ema(closes, ENVELOPE_LEN)
    envelope_atr = _rma(true_ranges, ENVELOPE_LEN)
    stop_atr = _rma(true_ranges, STOP_ATR_LEN)
    average_gain = _rma(gains, RSI_LEN)
    average_loss = _rma(losses, RSI_LEN)
    ema55 = _ema(closes, 55)
    ema200 = _ema(closes, 200)

    result = []
    for index, candle in enumerate(candles):
        atr = envelope_atr[index]
        stop_atr_value = stop_atr[index]
        gain = average_gain[index]
        loss = average_loss[index]
        rsi = None
        if gain is not None and loss is not None:
            rsi = 100.0 if loss == 0 else 100.0 - 100.0 / (1.0 + gain / loss)

        row = dict(candle)
        row.update(
            {
                "basis": basis[index],
                "atr": atr,
                "atr_stop": (
                    stop_atr_value * STOP_MULTIPLIER
                    if stop_atr_value is not None
                    else None
                ),
                "upper_band": (
                    basis[index] + ENVELOPE_MULTIPLIER * atr
                    if atr is not None
                    else None
                ),
                "lower_band": (
                    basis[index] - ENVELOPE_MULTIPLIER * atr
                    if atr is not None
                    else None
                ),
                "rsi": rsi,
                "rsi_bucket": (
                    max(0, min(10, math.floor(rsi / 10.0 + 0.5)))
                    if rsi is not None
                    else None
                ),
                "ema55": ema55[index],
                "ema200": ema200[index],
            }
        )
        result.append(row)
    return result


def find_traps(rows, trap_window=TRAP_WINDOW, signal_gap=SIGNAL_GAP):
    """Replica contadores de fuera de banda y cooldown del Pine Script."""
    above_count = 0
    below_count = 0
    last_signal_bar = -1000

    for index, row in enumerate(rows):
        upper = row["upper_band"]
        lower = row["lower_band"]
        raw_bear = False
        raw_bull = False

        if index > 0 and upper is not None and lower is not None:
            previous_close = rows[index - 1]["close"]
            if row["close"] < upper:
                if (
                    row["high"] > upper
                    and previous_close < upper
                    and above_count <= trap_window
                ):
                    raw_bear = True
                elif previous_close > upper and above_count <= trap_window:
                    raw_bear = True

            if row["close"] > lower:
                if (
                    row["low"] < lower
                    and previous_close > lower
                    and below_count <= trap_window
                ):
                    raw_bull = True
                elif previous_close < lower and below_count <= trap_window:
                    raw_bull = True

        # Los contadores se actualizan después de comprobar [1], igual que Pine.
        above_count = above_count + 1 if upper is not None and row["high"] > upper else 0
        below_count = below_count + 1 if lower is not None and row["low"] < lower else 0

        can_fire = index - last_signal_bar >= signal_gap
        bear_trap = raw_bear and can_fire
        bull_trap = raw_bull and can_fire
        if bull_trap or bear_trap:
            last_signal_bar = index

        row["raw_bear_trap"] = int(raw_bear)
        row["raw_bull_trap"] = int(raw_bull)
        row["bear_trap"] = int(bear_trap)
        row["bull_trap"] = int(bull_trap)
    return rows


def simulate_trades(rows, max_lookback=MAX_LOOKBACK, max_trades=MAX_TRADES):
    """Simula los niveles de stop/target y las estadísticas por bucket RSI."""
    bull_total = [0] * 11
    bull_wins = [0] * 11
    bear_total = [0] * 11
    bear_wins = [0] * 11
    trades = []
    active = {"bull": None, "bear": None}
    total_entries = 0
    last_signal_bar = -1000

    def open_trade(side, index, row, bucket, probability):
        nonlocal total_entries
        lows = [item["low"] for item in rows[max(0, index - 1) : index + 1]]
        highs = [item["high"] for item in rows[max(0, index - 1) : index + 1]]
        stop_distance = row["atr_stop"]
        target = row["basis"]
        stop = None
        if stop_distance is not None:
            stop = (
                min(lows) - stop_distance
                if side == "bull"
                else max(highs) + stop_distance
            )
        trade = {
            "trade_id": len(trades) + 1,
            "side": side,
            "entry_time": row["timestamp"],
            "entry_time_ms": row["timestamp_ms"],
            "entry_bar": index,
            "entry_price": row["close"],
            "target": target,
            "stop": stop,
            "rsi": row["rsi"],
            "rsi_bucket": bucket,
            "win_probability_pct": probability,
            "result": "open",
            "exit_time": "",
            "exit_time_ms": "",
            "exit_price": "",
            "exit_reason": "",
            "bars_held": "",
        }
        trades.append(trade)
        active[side] = trade
        total_entries += 1
        row[f"{side}_entry"] = 1
        row[f"{side}_trade_id"] = trade["trade_id"]

    for index, row in enumerate(rows):
        row.update(
            {
                "bull_entry": 0,
                "bear_entry": 0,
                "bull_trade_id": "",
                "bear_trade_id": "",
                "bull_active": 0,
                "bear_active": 0,
                "bull_exit": "",
                "bear_exit": "",
            }
        )
        if row["bull_trap"] or row["bear_trap"]:
            last_signal_bar = index

        # Pine calcula allowed_by_limits una vez al inicio de cada vela.
        allowed_by_limits = (
            len(rows) - 1 - index <= max_lookback and total_entries < max_trades
        )

        if row["bull_trap"] and active["bull"] is None and allowed_by_limits:
            bucket = row["rsi_bucket"]
            attempts = bull_total[bucket]
            probability = (
                math.floor(bull_wins[bucket] / attempts * 100 + 0.5)
                if attempts
                else ""
            )
            open_trade("bull", index, row, bucket, probability)

        bull_trade = active["bull"]
        if bull_trade is not None and index - last_signal_bar > 1:
            if row["high"] >= bull_trade["target"]:
                bull_trade.update(
                    result="win",
                    exit_time=row["timestamp"],
                    exit_time_ms=row["timestamp_ms"],
                    exit_price=bull_trade["target"],
                    exit_reason="target",
                    bars_held=index - bull_trade["entry_bar"],
                )
                bull_total[bull_trade["rsi_bucket"]] += 1
                bull_wins[bull_trade["rsi_bucket"]] += 1
                row["bull_exit"] = "win"
                active["bull"] = None
            elif (
                bull_trade["stop"] is not None
                and row["low"] < bull_trade["stop"]
            ):
                bull_trade.update(
                    result="loss",
                    exit_time=row["timestamp"],
                    exit_time_ms=row["timestamp_ms"],
                    exit_price=bull_trade["stop"],
                    exit_reason="stop",
                    bars_held=index - bull_trade["entry_bar"],
                )
                bull_total[bull_trade["rsi_bucket"]] += 1
                row["bull_exit"] = "loss"
                active["bull"] = None

        if row["bear_trap"] and active["bear"] is None and allowed_by_limits:
            bucket = row["rsi_bucket"]
            attempts = bear_total[bucket]
            probability = (
                math.floor(bear_wins[bucket] / attempts * 100 + 0.5)
                if attempts
                else ""
            )
            open_trade("bear", index, row, bucket, probability)

        bear_trade = active["bear"]
        if bear_trade is not None and index - last_signal_bar > 1:
            if row["low"] <= bear_trade["target"]:
                bear_trade.update(
                    result="win",
                    exit_time=row["timestamp"],
                    exit_time_ms=row["timestamp_ms"],
                    exit_price=bear_trade["target"],
                    exit_reason="target",
                    bars_held=index - bear_trade["entry_bar"],
                )
                bear_total[bear_trade["rsi_bucket"]] += 1
                bear_wins[bear_trade["rsi_bucket"]] += 1
                row["bear_exit"] = "win"
                active["bear"] = None
            elif (
                bear_trade["stop"] is not None
                and row["high"] > bear_trade["stop"]
            ):
                bear_trade.update(
                    result="loss",
                    exit_time=row["timestamp"],
                    exit_time_ms=row["timestamp_ms"],
                    exit_price=bear_trade["stop"],
                    exit_reason="stop",
                    bars_held=index - bear_trade["entry_bar"],
                )
                bear_total[bear_trade["rsi_bucket"]] += 1
                row["bear_exit"] = "loss"
                active["bear"] = None

        row["bull_active"] = int(active["bull"] is not None)
        row["bear_active"] = int(active["bear"] is not None)

    return trades


def write_csv(path, rows, columns):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", newline="", encoding="utf-8") as output:
        writer = csv.DictWriter(output, fieldnames=columns, extrasaction="ignore")
        writer.writeheader()
        writer.writerows(rows)
    return path


def write_plotly_html(path, rows, trades, symbol):
    """Escribe un gráfico interactivo con precio, señales, trades y RSI."""
    try:
        import plotly.graph_objects as go
        from plotly.subplots import make_subplots
    except ImportError as exc:
        raise RuntimeError(
            "Falta Plotly. Instálalo con: "
            "python3 -m pip install -r bin/legacy/requirements.txt"
        ) from exc

    times = [row["timestamp"] for row in rows]
    fig = make_subplots(
        rows=2,
        cols=1,
        shared_xaxes=True,
        vertical_spacing=0.04,
        row_heights=[0.76, 0.24],
        subplot_titles=("Precio y Reversal Trap", "RSI (20)"),
    )

    fig.add_trace(
        go.Scatter(
            x=times,
            y=[row["upper_band"] for row in rows],
            name="Envelope Ceiling",
            line={"color": "rgba(236,51,51,0.75)", "width": 1},
            hovertemplate="Superior: %{y:.4f}<extra></extra>",
        ),
        row=1,
        col=1,
    )
    fig.add_trace(
        go.Scatter(
            x=times,
            y=[row["basis"] for row in rows],
            name="Envelope Baseline",
            line={"color": "rgba(190,190,200,0.9)", "width": 1, "dash": "dash"},
            fill="tonexty",
            fillcolor="rgba(236,51,51,0.08)",
            hovertemplate="Basis: %{y:.4f}<extra></extra>",
        ),
        row=1,
        col=1,
    )
    fig.add_trace(
        go.Scatter(
            x=times,
            y=[row["lower_band"] for row in rows],
            name="Envelope Floor",
            line={"color": "rgba(18,175,159,0.75)", "width": 1},
            fill="tonexty",
            fillcolor="rgba(18,175,159,0.08)",
            hovertemplate="Inferior: %{y:.4f}<extra></extra>",
        ),
        row=1,
        col=1,
    )
    fig.add_trace(
        go.Scatter(
            x=times,
            y=[row["ema55"] for row in rows],
            name="EMA 55",
            line={"color": "#ff9800", "width": 1.4},
            hovertemplate="EMA 55: %{y:.4f}<extra></extra>",
        ),
        row=1,
        col=1,
    )
    fig.add_trace(
        go.Scatter(
            x=times,
            y=[row["ema200"] for row in rows],
            name="EMA 200",
            line={"color": "#e0e0e0", "width": 1.4},
            hovertemplate="EMA 200: %{y:.4f}<extra></extra>",
        ),
        row=1,
        col=1,
    )
    fig.add_trace(
        go.Candlestick(
            x=times,
            open=[row["open"] for row in rows],
            high=[row["high"] for row in rows],
            low=[row["low"] for row in rows],
            close=[row["close"] for row in rows],
            name="OHLC",
            increasing_line_color="#12af9f",
            decreasing_line_color="#ec3333",
        ),
        row=1,
        col=1,
    )

    bull_entries = [row for row in rows if row["bull_entry"]]
    if bull_entries:
        fig.add_trace(
            go.Scatter(
                x=[row["timestamp"] for row in bull_entries],
                y=[row["low"] for row in bull_entries],
                mode="markers",
                name="Bull trap",
                marker={
                    "symbol": "triangle-up",
                    "size": 12,
                    "color": "#12af9f",
                    "line": {"color": "#ffffff", "width": 1},
                },
                customdata=[
                    [row["rsi"], row["rsi_bucket"], row["bull_trade_id"]]
                    for row in bull_entries
                ],
                hovertemplate=(
                    "Bull trap<br>RSI: %{customdata[0]:.1f}"
                    "<br>Bucket: %{customdata[1]}"
                    "<br>Trade: #%{customdata[2]}<extra></extra>"
                ),
            ),
            row=1,
            col=1,
        )

    bear_entries = [row for row in rows if row["bear_entry"]]
    if bear_entries:
        fig.add_trace(
            go.Scatter(
                x=[row["timestamp"] for row in bear_entries],
                y=[row["high"] for row in bear_entries],
                mode="markers",
                name="Bear trap",
                marker={
                    "symbol": "triangle-down",
                    "size": 12,
                    "color": "#ec3333",
                    "line": {"color": "#ffffff", "width": 1},
                },
                customdata=[
                    [row["rsi"], row["rsi_bucket"], row["bear_trade_id"]]
                    for row in bear_entries
                ],
                hovertemplate=(
                    "Bear trap<br>RSI: %{customdata[0]:.1f}"
                    "<br>Bucket: %{customdata[1]}"
                    "<br>Trade: #%{customdata[2]}<extra></extra>"
                ),
            ),
            row=1,
            col=1,
        )

    for result, marker_symbol, marker_color in (
        ("win", "circle", "#00e676"),
        ("loss", "x", "#ff5252"),
    ):
        exits = [trade for trade in trades if trade["result"] == result]
        if exits:
            fig.add_trace(
                go.Scatter(
                    x=[trade["exit_time"] for trade in exits],
                    y=[trade["exit_price"] for trade in exits],
                    mode="markers",
                    name=f"Cierre: {result}",
                    marker={
                        "symbol": marker_symbol,
                        "size": 9,
                        "color": marker_color,
                        "line": {"width": 1},
                    },
                    customdata=[
                        [trade["trade_id"], trade["side"], trade["exit_reason"]]
                        for trade in exits
                    ],
                    hovertemplate=(
                        "Trade #%{customdata[0]} (%{customdata[1]})"
                        "<br>%{customdata[2]}: %{y:.4f}<extra></extra>"
                    ),
                ),
                row=1,
                col=1,
            )

    last_time = times[-1]
    for trade in trades:
        end_time = trade["exit_time"] or last_time
        target_color = "#12af9f" if trade["side"] == "bull" else "#ec3333"
        stop_color = "#ec3333" if trade["side"] == "bull" else "#12af9f"
        for level, color, dash in (
            (trade["target"], target_color, "dash"),
            (trade["stop"], stop_color, "dot"),
        ):
            if level is None:
                continue
            fig.add_shape(
                type="line",
                x0=trade["entry_time"],
                x1=end_time,
                y0=level,
                y1=level,
                xref="x",
                yref="y",
                line={"color": color, "width": 1, "dash": dash},
                opacity=0.65,
                layer="above",
            )

    fig.add_trace(
        go.Scatter(
            x=times,
            y=[row["rsi"] for row in rows],
            name="RSI 20",
            line={"color": "#ab47bc", "width": 1.3},
            hovertemplate="RSI: %{y:.1f}<extra></extra>",
        ),
        row=2,
        col=1,
    )
    fig.add_hline(
        y=70,
        line={"color": "rgba(236,51,51,0.55)", "dash": "dash"},
        row=2,
        col=1,
    )
    fig.add_hline(
        y=30,
        line={"color": "rgba(18,175,159,0.55)", "dash": "dash"},
        row=2,
        col=1,
    )

    fig.update_layout(
        title=f"Reversal Trap Probability Bands · {symbol} · Binance USDⓈ-M · 5m",
        template="plotly_dark",
        height=950,
        hovermode="x unified",
        xaxis_rangeslider_visible=False,
        legend={"orientation": "h", "y": 1.02, "x": 0},
        margin={"l": 60, "r": 30, "t": 100, "b": 50},
    )
    fig.update_xaxes(rangeslider_visible=False)
    fig.update_yaxes(title_text="Precio", row=1, col=1)
    fig.update_yaxes(title_text="RSI", range=[0, 100], row=2, col=1)

    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    fig.write_html(path, include_plotlyjs=True, full_html=True, auto_open=False)
    return path


def run(args):
    symbol = args.symbol.upper()
    count = args.lookback + args.warmup
    print(f"Descargando {count} velas cerradas de {symbol} {INTERVAL}…")
    candles = fetch_klines(symbol, count)
    rows = find_traps(calculate_indicators(candles))
    trades = simulate_trades(rows, args.lookback, args.max_trades)

    candle_columns = [
        "timestamp",
        "timestamp_ms",
        "open",
        "high",
        "low",
        "close",
        "volume",
        "basis",
        "atr",
        "atr_stop",
        "upper_band",
        "lower_band",
        "rsi",
        "rsi_bucket",
        "ema55",
        "ema200",
        "raw_bull_trap",
        "raw_bear_trap",
        "bull_trap",
        "bear_trap",
        "bull_entry",
        "bear_entry",
        "bull_trade_id",
        "bear_trade_id",
        "bull_active",
        "bear_active",
        "bull_exit",
        "bear_exit",
    ]
    output = Path(args.output) if args.output else Path(
        f"reversal_{symbol}_{INTERVAL}.csv"
    )
    trade_output = output.with_name(f"{output.stem}_trades.csv")
    plot_output = (
        Path(args.plot_output)
        if args.plot_output
        else output.with_suffix(".html")
    )
    write_csv(output, rows, candle_columns)
    write_csv(
        trade_output,
        trades,
        [
            "trade_id",
            "side",
            "entry_time",
            "entry_time_ms",
            "entry_price",
            "target",
            "stop",
            "rsi",
            "rsi_bucket",
            "win_probability_pct",
            "result",
            "exit_time",
            "exit_time_ms",
            "exit_price",
            "exit_reason",
            "bars_held",
        ],
    )
    write_plotly_html(plot_output, rows, trades, symbol)

    completed = [trade for trade in trades if trade["result"] != "open"]
    wins = sum(trade["result"] == "win" for trade in completed)
    latest = rows[-1]
    print(f"Velas: {len(rows)} (última cerrada: {latest['timestamp']})")
    print(
        f"Trampas: {sum(row['bull_trap'] for row in rows)} alcistas, "
        f"{sum(row['bear_trap'] for row in rows)} bajistas"
    )
    print(
        f"Operaciones: {len(trades)}; cerradas: {len(completed)}; "
        f"aciertos: {wins}"
    )
    print(f"CSV indicador: {output}")
    print(f"CSV operaciones: {trade_output}")
    print(f"Gráfico Plotly: {plot_output}")


def parse_args(argv=None):
    parser = argparse.ArgumentParser(
        description="Indicador Reversal Trap para Binance USDⓈ-M Futures, velas de 5m."
    )
    parser.add_argument("--symbol", default="BTCUSDT", help="Símbolo, por ejemplo BTCUSDT")
    parser.add_argument(
        "--lookback",
        type=int,
        default=MAX_LOOKBACK,
        help=f"velas recientes con señales habilitadas (default: {MAX_LOOKBACK})",
    )
    parser.add_argument(
        "--warmup",
        type=int,
        default=WARMUP_BARS,
        help=f"velas adicionales para inicializar indicadores (default: {WARMUP_BARS})",
    )
    parser.add_argument(
        "--max-trades",
        type=int,
        default=MAX_TRADES,
        help=f"máximo de operaciones abiertas en el histórico (default: {MAX_TRADES})",
    )
    parser.add_argument(
        "--output",
        help="ruta del CSV de velas; el CSV de operaciones se crea a su lado",
    )
    parser.add_argument(
        "--plot-output",
        help="ruta del gráfico HTML (por defecto, el mismo nombre que --output)",
    )
    args = parser.parse_args(argv)
    if args.lookback < 1 or args.warmup < 0 or args.max_trades < 1:
        parser.error("--lookback y --max-trades deben ser positivos; --warmup no negativo")
    return args


def main(argv=None):
    try:
        run(parse_args(argv))
    except (RuntimeError, ValueError) as exc:
        print(f"Error: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
