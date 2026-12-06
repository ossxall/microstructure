#!/usr/bin/env python3
"""Visualizador 3D de absorción estimada a partir del feed compartido de Bars.

Temporalidad fija: 5 minutos. X = nivel de precio, Y = vela UTC, Z = relieve
firmado de absorción. Rojo: compras agresivas absorbidas por oferta; verde:
ventas agresivas absorbidas por demanda.

Es una heurística basada en operaciones ejecutadas, no en el libro de órdenes:
los ticks por sí solos no permiten confirmar la liquidez pasiva que absorbió.

Instalar: pip install -r bin/3d/requirements.txt
Ejecutar: python bin/3d/absorption/absorption_3d.py --symbol BTCUSDT
Abrir: http://127.0.0.1:8051
"""

import argparse
import heapq
import math
import os
import re
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

import plotly.graph_objects as go
import requests
from dash import Dash, Input, Output, dcc, html

THREED_DIRECTORY = Path(__file__).resolve().parents[1]
if str(THREED_DIRECTORY) not in sys.path:
    sys.path.insert(0, str(THREED_DIRECTORY))

from vp.volume_profile import load_bars as load_feed_bars  # noqa: E402

DEFAULT_FEED_URL = "http://127.0.0.1:8059"
TIMEFRAME = "5m"
BAR_MS = 5 * 60_000
HOUR_MS = 60 * 60_000
BUY_ABSORPTION = "#ef5350"
SELL_ABSORPTION = "#26a69a"
PRICE_COLOR = "#e0e0e0"


def now_ms():
    return int(time.time() * 1000)


def parse_absorption_bars(bars, start_ms=None):
    """Convierte Bars del feed a velas con footprint usado por la heurística."""
    candles = []
    for bar in bars:
        if start_ms is not None and bar["time"] < start_ms:
            continue
        # No se debe inferir absorción de volúmenes cuya dirección no es fiable.
        levels = bar["levels"] if bar["side_valid"] else []
        buy = sum(level["buy"] for level in levels)
        sell = sum(level["sell"] for level in levels)
        candles.append(
            {
                "time": bar["time"],
                "open": bar["open"],
                "high": bar["high"],
                "low": bar["low"],
                "close": bar["close"],
                "buy": buy,
                "sell": sell,
                "levels": levels,
            }
        )
    return candles


def load_bars(session, feed_url, source, symbol, start_ms=None):
    """Lee el snapshot compartido y filtra al intervalo visible."""
    bars, status = load_feed_bars(session, feed_url, source, symbol)
    return parse_absorption_bars(bars, start_ms), status


def absorption_points(candles, price_step, min_strength=0.08, max_points=None):
    """Devuelve niveles con flujo agresor dominante y respuesta de precio débil."""
    if max_points is not None and max_points < 1:
        raise ValueError("max_points debe ser positivo")
    events = []
    top_events = []
    sequence = 0
    for bar in candles:
        buy, sell = bar["buy"], bar["sell"]
        total = buy + sell
        delta = buy - sell
        if total <= 0 or delta == 0:
            continue

        imbalance = abs(delta) / total
        body = bar["close"] - bar["open"]
        price_range = max(bar["high"] - bar["low"], price_step)
        progress = min(abs(body) / price_range, 1.0)
        direction_conflict = float(delta * body < 0)
        stall = 1.0 - progress
        strength = imbalance * max(direction_conflict, 0.35 * stall)
        if strength < min_strength:
            continue

        # Delta positivo: oferta absorbiendo compras cerca de los máximos.
        # Delta negativo: demanda absorbiendo ventas cerca de los mínimos.
        is_buy_absorption = delta > 0
        midpoint = (bar["high"] + bar["low"]) / 2
        by_level = {}
        for level in bar["levels"]:
            index = math.floor(level["price"] / price_step)
            cell = by_level.setdefault(index, [0.0, 0.0])
            cell[0] += level["buy"]
            cell[1] += level["sell"]

        for index, (level_buy, level_sell) in by_level.items():
            aggressive, passive = (
                (level_buy, level_sell)
                if is_buy_absorption
                else (level_sell, level_buy)
            )
            level_volume = aggressive + passive
            if level_volume <= 0 or aggressive <= passive:
                continue
            price = (index + 0.5) * price_step
            if is_buy_absorption and price < midpoint:
                continue
            if not is_buy_absorption and price > midpoint:
                continue
            local_imbalance = (aggressive - passive) / level_volume
            score = aggressive * local_imbalance * strength
            if score <= 0:
                continue
            event = {
                "time": bar["time"],
                "price": price,
                "score": score,
                "aggressive_volume": aggressive,
                "strength": strength,
                "kind": "buy" if is_buy_absorption else "sell",
                "delta": delta,
            }
            if max_points is None:
                events.append(event)
            else:
                item = (score, sequence, event)
                if len(top_events) < max_points:
                    heapq.heappush(top_events, item)
                elif item[:2] > top_events[0][:2]:
                    heapq.heapreplace(top_events, item)
                sequence += 1
    if max_points is not None:
        events = [item[2] for item in top_events]
    return events


def absorption_surface(candles, events, price_bins):
    """Interpola los eventos como un relieve firmado sobre tiempo y precio."""
    low = min(bar["low"] for bar in candles)
    high = max(bar["high"] for bar in candles)
    if high <= low:
        padding = max(abs(high) * 1e-8, 1e-8)
        low, high = low - padding, high + padding

    prices = [
        low + (high - low) * index / (price_bins - 1)
        for index in range(price_bins)
    ]
    surface = [[0.0] * price_bins for _ in candles]
    time_indices = {bar["time"]: index for index, bar in enumerate(candles)}

    # Suavizado gaussiano local para que los niveles se lean como crestas y valles,
    # sin ocultar la intensidad original del flujo que generó cada evento.
    for event in events:
        row = time_indices.get(event["time"])
        if row is None:
            continue
        column = round((event["price"] - low) / (high - low) * (price_bins - 1))
        sign = 1.0 if event["kind"] == "sell" else -1.0
        for row_offset in range(-1, 2):
            target_row = row + row_offset
            if not 0 <= target_row < len(candles):
                continue
            for column_offset in range(-3, 4):
                target_column = column + column_offset
                if not 0 <= target_column < price_bins:
                    continue
                distance = (row_offset / 0.8) ** 2 + (column_offset / 1.5) ** 2
                weight = math.exp(-0.5 * distance)
                surface[target_row][target_column] += sign * event["score"] * weight

    return prices, surface


def create_figure(candles, args, status):
    fig = go.Figure()
    fig.update_layout(
        template="plotly_dark",
        uirevision="absorption-5m-current-price",
        height=850,
        margin=dict(l=0, r=0, t=65, b=0),
        legend=dict(x=0.01, y=0.99),
    )
    if not candles:
        fig.update_layout(title=f"{args.symbol} · absorción 3D · 5m · {status}")
        fig.update_layout(
            scene=dict(
                xaxis_title="Precio",
                yaxis_title="Hora (UTC)",
                zaxis_title="Intensidad firmada de absorción",
            )
        )
        return fig

    low = min(bar["low"] for bar in candles)
    high = max(bar["high"] for bar in candles)
    auto_step = max((high - low) / args.price_bins, abs(high) * 1e-8, 1e-8)
    price_step = args.price_step or auto_step
    events = absorption_points(
        candles, price_step, args.min_strength, args.max_points
    )

    close_times = [
        datetime.fromtimestamp(bar["time"] / 1000, timezone.utc).strftime(
            "%Y-%m-%d %H:%M"
        )
        for bar in candles
    ]
    prices, relief = absorption_surface(candles, events, args.price_bins)
    max_relief = max(
        (abs(value) for row in relief for value in row),
        default=0.0,
    )
    color_limit = max(max_relief, 1e-9)
    contour_step = color_limit / 5
    fig.add_trace(
        go.Surface(
            x=prices,
            y=close_times,
            z=relief,
            name="Superficie de absorción",
            colorscale=[
                [0.0, BUY_ABSORPTION],
                [0.46, "#71343a"],
                [0.5, "#111820"],
                [0.54, "#245345"],
                [1.0, SELL_ABSORPTION],
            ],
            cmin=-color_limit,
            cmax=color_limit,
            showscale=True,
            colorbar=dict(
                title="Relieve<br>firmado",
                tickmode="array",
                tickvals=[-color_limit, 0, color_limit],
                ticktext=["Oferta", "Neutral", "Demanda"],
            ),
            contours=dict(
                z=dict(
                    show=True,
                    usecolormap=False,
                    color="#dcdcdc",
                    width=1,
                    project=dict(z=True),
                    start=-color_limit,
                    end=color_limit,
                    size=contour_step,
                )
            ),
            hovertemplate=(
                "Precio %{x:.8g}<br>Vela UTC %{y}"
                "<br>Relieve firmado %{z:.5g}<extra></extra>"
            ),
        )
    )
    fig.add_trace(
        go.Scatter3d(
            x=[bar["close"] for bar in candles],
            y=close_times,
            z=[0.0] * len(candles),
            mode="lines",
            name="Cierre 5m",
            line=dict(color=PRICE_COLOR, width=3),
            hovertemplate="Cierre %{x:.8g}<br>%{y} UTC<extra></extra>",
        )
    )
    fig.update_layout(
        title=(
            f"{args.symbol} · superficie topográfica de absorción · "
            f"velas de 5m · últimas {args.hours:g} h · {status} · "
            f"{len(events)} niveles"
            f"<br><sup>Paso de precio {price_step:.8g} · "
            "intensidad heurística, no profundidad del libro</sup>"
        ),
        scene=dict(
            xaxis_title="Precio",
            yaxis_title="Hora (UTC)",
            zaxis_title="Intensidad firmada de absorción",
            aspectratio=dict(x=1.0, y=1.6, z=0.9),
            # La cámara mira desde la Bar más reciente para dejar el cierre
            # actual en primer plano, en vez de ocultarlo detrás del historial.
            camera=dict(eye=dict(x=1.6, y=2.2, z=0.9)),
        ),
    )
    return fig


def main():
    parser = argparse.ArgumentParser(
        description="Absorción estimada 3D desde el feed compartido de Bars 5m"
    )
    parser.add_argument("--symbol", default="BTCUSDT")
    parser.add_argument("--source", default="binance")
    parser.add_argument(
        "--feed-url",
        default=os.getenv("BAR_FEED_URL", DEFAULT_FEED_URL),
        help="URL base del feed compartido (o variable BAR_FEED_URL)",
    )
    parser.add_argument("--hours", type=float, default=24, help="historial visible")
    parser.add_argument(
        "--price-bins", type=int, default=80, help="franjas de precio automáticas"
    )
    parser.add_argument(
        "--price-step",
        type=float,
        default=0,
        help="paso de precio explícito; por defecto se calcula automáticamente",
    )
    parser.add_argument(
        "--min-strength",
        type=float,
        default=0.08,
        help="fuerza mínima de absorción, entre 0 y 1",
    )
    parser.add_argument("--max-points", type=int, default=12000)
    parser.add_argument("--refresh", type=int, default=15, help="refresco en segundos")
    parser.add_argument("--port", type=int, default=8051)
    args = parser.parse_args()
    if not 0 < args.hours <= 48:
        parser.error("--hours debe estar entre 0 y 48")
    if args.price_bins < 2 or args.price_bins > 500:
        parser.error("--price-bins debe estar entre 2 y 500")
    if not math.isfinite(args.price_step) or args.price_step < 0:
        parser.error("--price-step debe ser un número finito no negativo")
    if not 0 <= args.min_strength <= 1 or args.max_points < 1:
        parser.error("--min-strength debe estar entre 0 y 1 y --max-points debe ser positivo")
    if args.max_points > 100_000:
        parser.error("--max-points no puede superar 100000")
    if not 1 <= args.refresh <= 3600:
        parser.error("--refresh debe estar entre 1 y 3600 segundos")
    if not 1 <= args.port <= 65535:
        parser.error("--port debe estar entre 1 y 65535")

    args.symbol = args.symbol.upper()
    if not re.fullmatch(r"[A-Z0-9]{1,30}", args.symbol):
        parser.error("--symbol solo puede contener letras ASCII y números")
    if not re.fullmatch(r"[A-Za-z0-9_-]+", args.source):
        parser.error("--source solo puede contener letras, números, guion y guion bajo")

    session = requests.Session()
    app = Dash(
        __name__,
        assets_folder=str(Path(__file__).resolve().parent / "assets"),
    )
    app.title = f"{args.symbol} · Absorción 3D"
    app.layout = html.Div(
        [
            html.Div(
                [
                    html.Span(className="live-dot"),
                    html.Span("LIVE", id="live-label"),
                ],
                id="live-status",
                className="live-status live-pulse-a",
            ),
            dcc.Graph(id="absorption"),
            dcc.Interval(id="clock", interval=args.refresh * 1000),
        ],
        style={"backgroundColor": "#111", "minHeight": "100vh"},
    )

    @app.callback(
        Output("absorption", "figure"),
        Output("live-status", "className"),
        Output("live-label", "children"),
        Input("clock", "n_intervals"),
    )
    def update(n_intervals):
        try:
            candles, feed_status = load_bars(
                session,
                args.feed_url,
                args.source,
                args.symbol,
                now_ms() - args.hours * HOUR_MS,
            )
            status = (
                f"{args.source} · feed {TIMEFRAME} · {len(candles)} Bars · "
                f"{feed_status}"
            )
            pulse_class = "live-pulse-a" if n_intervals % 2 else "live-pulse-b"
            return (
                create_figure(candles, args, status),
                f"live-status {pulse_class}",
                "LIVE",
            )
        except (requests.RequestException, RuntimeError, ValueError) as exc:
            return (
                create_figure([], args, f"error feed compartido: {str(exc)[:100]}"),
                "live-status live-error",
                "ERROR",
            )

    app.run(port=args.port, debug=False)


if __name__ == "__main__":
    main()
