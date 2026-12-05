#!/usr/bin/env python3
"""Footprint 3D por niveles, resampleado desde Bars compartidas de 5m."""

import argparse
import math
import os
import re
import sys
from datetime import datetime, timezone
from pathlib import Path

import plotly.graph_objects as go
import requests
from dash import Dash, Input, Output, dcc, html


THREED_DIRECTORY = Path(__file__).resolve().parents[1]
if str(THREED_DIRECTORY) not in sys.path:
    sys.path.insert(0, str(THREED_DIRECTORY))

from vp.volume_profile import load_bars as load_shared_bars  # noqa: E402


BAR_MS = 5 * 60_000
DEFAULT_FEED_URL = "http://127.0.0.1:8059"
TIMEFRAMES = {
    "5m": 5,
    "15m": 15,
    "30m": 30,
    "1h": 60,
    "2h": 120,
    "4h": 240,
    "12h": 720,
    "1d": 1440,
}
BUY_COLOR = "#26a69a"
SELL_COLOR = "#ef5350"
NEUTRAL_COLOR = "#9ca3af"


def _validate_options(timeframe, price_step, bins, visible_bars):
    if timeframe not in TIMEFRAMES:
        raise ValueError(f"timeframe no soportado: {timeframe}")
    if not math.isfinite(price_step) or price_step < 0:
        raise ValueError("el paso de precio debe ser finito y no negativo")
    if not 2 <= bins <= 200:
        raise ValueError("los niveles automáticos deben estar entre 2 y 200")
    if not 1 <= visible_bars <= 200:
        raise ValueError("las velas visibles deben estar entre 1 y 200")


def _auto_price_step(prices, bins):
    if not prices:
        return 1.0
    low, high = min(prices), max(prices)
    if high > low:
        return (high - low) / bins
    unique_prices = sorted(set(prices))
    gaps = [
        right - left
        for left, right in zip(unique_prices, unique_prices[1:])
        if right > left
    ]
    if gaps:
        return min(gaps)
    return max(abs(low) * 1e-6, 1e-8)


def resample_footprint(bars, timeframe, price_step=0.0, bins=48, visible_bars=24):
    """Agrega Bars de 5m por timeframe y suma compras/ventas por nivel."""
    _validate_options(timeframe, float(price_step), int(bins), int(visible_bars))
    interval_ms = TIMEFRAMES[timeframe] * 60_000
    grouped = {}

    for bar in sorted(bars, key=lambda item: item["time"]):
        bucket = (int(bar["time"]) // interval_ms) * interval_ms
        target = grouped.get(bucket)
        if target is None:
            target = {
                "time": bucket,
                "open": bar["open"],
                "high": bar["high"],
                "low": bar["low"],
                "close": bar["close"],
                "raw_levels": [],
                "unknown_side_bars": 0,
            }
            grouped[bucket] = target
        else:
            target["high"] = max(target["high"], bar["high"])
            target["low"] = min(target["low"], bar["low"])
            target["close"] = bar["close"]

        if not bar.get("side_valid", True):
            target["unknown_side_bars"] += 1
            continue
        target["raw_levels"].extend(
            level
            for level in bar.get("levels", [])
            if level.get("buy", 0) + level.get("sell", 0) > 0
        )

    candles = list(grouped.values())[-int(visible_bars):]
    prices = [
        float(level["price"])
        for candle in candles
        for level in candle["raw_levels"]
    ]
    step = float(price_step) if price_step > 0 else _auto_price_step(prices, int(bins))
    origin = min(prices) if prices else 0.0

    for candle in candles:
        levels = {}
        for level in candle.pop("raw_levels"):
            index = math.floor((float(level["price"]) - origin) / step + 1e-10)
            cell = levels.setdefault(index, {"buy": 0.0, "sell": 0.0})
            cell["buy"] += float(level.get("buy", 0.0))
            cell["sell"] += float(level.get("sell", 0.0))
        candle["levels"] = [
            {
                "index": index,
                "position": index + 0.5,
                "price": origin + (index + 0.5) * step,
                "buy": totals["buy"],
                "sell": totals["sell"],
                "delta": totals["buy"] - totals["sell"],
            }
            for index, totals in sorted(levels.items())
        ]

    stats = {
        "unknown_side_bars": sum(candle["unknown_side_bars"] for candle in candles),
        "price_origin": origin,
        "price_step": step,
    }
    return candles, stats


def _trend_metrics(candles):
    """Normaliza el cambio neto al rango visible para inclinar la superficie."""
    if not candles:
        return {
            "direction": "Lateral",
            "change": 0.0,
            "change_percent": 0.0,
            "strength": 0.0,
            "price_range": 1.0,
        }

    start = float(candles[0]["open"])
    end = float(candles[-1]["close"])
    change = end - start
    price_range = max(
        max(float(candle["high"]) for candle in candles)
        - min(float(candle["low"]) for candle in candles),
        abs(change),
        1e-12,
    )
    strength = min(abs(change) / price_range, 1.0)
    return {
        "direction": (
            "Alcista" if change > 0 else "Bajista" if change < 0 else "Lateral"
        ),
        "change": change,
        "change_percent": (change / start * 100) if start else 0.0,
        "strength": strength,
        "price_range": price_range,
    }


def create_figure(
    bars,
    symbol,
    status,
    timeframe="1h",
    price_step=0.0,
    bins=48,
    visible_bars=24,
):
    candles, stats = resample_footprint(
        bars, timeframe, price_step, bins, visible_bars
    )
    trend = _trend_metrics(candles)
    figure = go.Figure()
    figure.update_layout(
        template="plotly_dark",
        uirevision="footprint-surface",
        height=850,
        margin=dict(l=0, r=0, t=80, b=20),
        legend=dict(x=0.01, y=0.98, orientation="h"),
    )

    cells = []
    for x, candle in enumerate(candles):
        time_label = datetime.fromtimestamp(
            candle["time"] / 1000, timezone.utc
        ).strftime("%Y-%m-%d %H:%M")
        for level in candle["levels"]:
            cells.append(
                {
                    **level,
                    "bar_index": x,
                    "time": candle["time"],
                    "time_label": time_label,
                }
            )

    max_abs_delta = max(
        (abs(cell["delta"]) for cell in cells),
        default=0.0,
    )
    x_ticks, x_ticktext, y_ticks, y_ticktext = [], [], [], []
    z_values = []
    if cells:
        candle_count = len(candles)
        if candle_count == 1:
            x_values = [0.0, 1.0]
            column_bars = [0, 0]
            path_prices = [
                float(candles[0]["open"]),
                float(candles[0]["close"]),
            ]
            x_ticks = [0.5]
            tick_candles = [candles[0]]
        else:
            centers = [
                (index + 0.5) / candle_count for index in range(candle_count)
            ]
            x_values = [0.0, *centers, 1.0]
            column_bars = [0, *range(candle_count), candle_count - 1]
            path_prices = [
                float(candles[0]["open"]),
                *(float(candle["close"]) for candle in candles),
                float(candles[-1]["close"]),
            ]
            x_ticks = centers
            tick_candles = candles
        x_ticktext = [
            datetime.fromtimestamp(
                candle["time"] / 1000, timezone.utc
            ).strftime("%m-%d %H:%M")
            for candle in tick_candles
        ]
        column_time_labels = [
            datetime.fromtimestamp(
                candles[bar_index]["time"] / 1000, timezone.utc
            ).strftime("%Y-%m-%d %H:%M")
            for bar_index in column_bars
        ]

        level_indices = [cell["index"] for cell in cells]
        first_index, last_index = min(level_indices), max(level_indices)
        price_positions = [
            float(first_index),
            *(index + 0.5 for index in range(first_index, last_index + 1)),
            float(last_index + 1),
        ]
        level_lookup = {
            (cell["bar_index"], cell["index"]): cell for cell in cells
        }
        trend_midpoint = (path_prices[0] + path_prices[-1]) / 2
        max_abs_delta = max(max_abs_delta, 1e-12)
        z_grid, color_grid, customdata_grid = [], [], []
        z_by_cell = {}

        for position in price_positions:
            row_z, row_color, row_customdata = [], [], []
            level_index = round(position - 0.5)
            is_level_center = math.isclose(
                position, level_index + 0.5, abs_tol=1e-9
            )
            for column, bar_index in enumerate(column_bars):
                cell = (
                    level_lookup.get((bar_index, level_index))
                    if is_level_center
                    else None
                )
                delta = cell["delta"] if cell else 0.0
                base_height = (
                    (path_prices[column] - trend_midpoint)
                    / trend["price_range"]
                    * 1.6
                )
                height = base_height + (
                    delta / max_abs_delta * 0.24 if cell else 0.0
                )
                row_z.append(height)
                row_color.append(delta / max_abs_delta)
                row_customdata.append(
                    [
                        column_time_labels[column],
                        (
                            stats["price_origin"]
                            + position * stats["price_step"]
                        ),
                        cell["buy"] if cell else 0.0,
                        cell["sell"] if cell else 0.0,
                        delta,
                        "Con operaciones" if cell else "Sin operaciones",
                    ]
                )
                if cell:
                    z_by_cell[(bar_index, level_index)] = height
            z_grid.append(row_z)
            color_grid.append(row_color)
            customdata_grid.append(row_customdata)
        z_values = [height for row in z_grid for height in row]

        figure.add_trace(
            go.Surface(
                x=x_values,
                y=price_positions,
                z=z_grid,
                surfacecolor=color_grid,
                customdata=customdata_grid,
                colorscale=[
                    [0.0, SELL_COLOR],
                    [0.5, NEUTRAL_COLOR],
                    [1.0, BUY_COLOR],
                ],
                cmin=-1,
                cmax=1,
                colorbar=dict(
                    title="Delta<br>normalizado",
                    tickmode="array",
                    tickvals=[-1, 0, 1],
                    ticktext=["Vendedor", "0", "Comprador"],
                ),
                lighting=dict(ambient=0.75, diffuse=0.8, roughness=0.9),
                name="Superficie footprint",
                hovertemplate=(
                    "%{customdata[0]} UTC"
                    "<br>Precio %{customdata[1]:.8g}"
                    "<br>%{customdata[5]}"
                    "<br>Compras %{customdata[2]:.6g}"
                    "<br>Ventas %{customdata[3]:.6g}"
                    "<br>Delta %{customdata[4]:+.6g}<extra></extra>"
                ),
                showscale=True,
                showlegend=False,
            )
        )
        figure.add_trace(
            go.Scatter3d(
                x=[
                    (cell["bar_index"] + 0.5) / candle_count
                    if candle_count > 1
                    else 0.5
                    for cell in cells
                ],
                y=[cell["position"] for cell in cells],
                z=[
                    z_by_cell[(cell["bar_index"], cell["index"])]
                    for cell in cells
                ],
                mode="text",
                text=[f"{cell['delta']:+.4g}" for cell in cells],
                textposition="middle center",
                textfont=dict(color="white", size=9),
                customdata=[
                    [
                        cell["time_label"],
                        cell["price"],
                        cell["buy"],
                        cell["sell"],
                        cell["delta"],
                    ]
                    for cell in cells
                ],
                hovertemplate=(
                    "%{customdata[0]} UTC"
                    "<br>Precio %{customdata[1]:.8g}"
                    "<br>Delta %{customdata[4]:+.6g}<extra></extra>"
                ),
                name="Delta numérico",
                showlegend=False,
            )
        )

        y_ticks = sorted({cell["position"] for cell in cells})
        if len(y_ticks) > 16:
            y_ticks = y_ticks[::math.ceil(len(y_ticks) / 16)]
        y_ticktext = [
            f"{stats['price_origin'] + position * stats['price_step']:.8g}"
            for position in y_ticks
        ]
        y_range = [price_positions[0], price_positions[-1]]
    else:
        y_range = [0, 1]

    missing_side_note = (
        f" · {stats['unknown_side_bars']} Bars sin lado conocido omitidas"
        if stats["unknown_side_bars"]
        else ""
    )
    figure.update_layout(
        title=(
            f"{symbol} · Footprint 3D · {timeframe} · "
            f"{len(candles)} velas · {len(cells)} niveles · {status}"
            f"<br><sup>Paso {stats['price_step']:.8g} · "
            f"Inclinación {trend['direction'].lower()} · "
            f"intensidad {trend['strength']:.0%} del rango · "
            f"cambio {trend['change_percent']:+.2f}% · "
            f"relieve local = delta comprador/vendedor"
            f"{missing_side_note}</sup>"
        ),
        scene=dict(
            xaxis=dict(
                title=f"Tiempo UTC · {timeframe}",
                tickmode="array",
                tickvals=x_ticks,
                ticktext=x_ticktext,
                range=[0, 1],
            ),
            yaxis=dict(
                title="Precio",
                tickmode="array",
                tickvals=y_ticks,
                ticktext=y_ticktext,
                range=y_range,
            ),
            zaxis=dict(
                title="Altura: tendencia + delta",
                range=(
                    [
                        min(z_values) - 0.12,
                        max(z_values) + 0.12,
                    ]
                    if z_values
                    else [-1, 1]
                ),
            ),
            aspectmode="manual",
            aspectratio=dict(x=1.4, y=1.15, z=0.9),
            camera=dict(eye=dict(x=1.7, y=-1.7, z=1.0)),
        ),
    )
    return figure


def main():
    parser = argparse.ArgumentParser(
        description="Footprint 3D por niveles desde Bars compartidas de 5m"
    )
    parser.add_argument("--symbol", default="BTCUSDT")
    parser.add_argument("--source", default="binance")
    parser.add_argument(
        "--feed-url",
        default=os.getenv("BAR_FEED_URL", DEFAULT_FEED_URL),
        help="URL base del feed compartido de feed.py",
    )
    parser.add_argument("--timeframe", choices=TIMEFRAMES, default="1h")
    parser.add_argument(
        "--price-step",
        type=float,
        default=0.0,
        help="paso de precio; 0 calcula automáticamente según --bins",
    )
    parser.add_argument("--bins", type=int, default=48)
    parser.add_argument("--visible-bars", type=int, default=24)
    parser.add_argument("--refresh", type=int, default=15)
    parser.add_argument("--port", type=int, default=8054)
    args = parser.parse_args()

    try:
        _validate_options(
            args.timeframe, args.price_step, args.bins, args.visible_bars
        )
    except ValueError as exc:
        parser.error(str(exc))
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
    app = Dash(__name__)
    app.title = f"{args.symbol} · Footprint 3D"
    app.layout = html.Div(
        [
            html.Div(
                [
                    html.Label("Timeframe"),
                    dcc.Dropdown(
                        id="timeframe",
                        options=[
                            {"label": value, "value": value}
                            for value in TIMEFRAMES
                        ],
                        value=args.timeframe,
                        clearable=False,
                        style={"color": "#111827", "minWidth": "100px"},
                    ),
                    html.Label("Paso de precio (0 = auto)"),
                    dcc.Input(
                        id="price-step",
                        type="number",
                        min=0,
                        step="any",
                        value=args.price_step,
                        debounce=True,
                    ),
                    html.Label("Niveles auto"),
                    dcc.Input(
                        id="price-bins",
                        type="number",
                        min=2,
                        max=200,
                        step=1,
                        value=args.bins,
                        debounce=True,
                    ),
                    html.Label("Velas visibles"),
                    dcc.Input(
                        id="visible-bars",
                        type="number",
                        min=1,
                        max=200,
                        step=1,
                        value=args.visible_bars,
                        debounce=True,
                    ),
                ],
                style={
                    "display": "flex",
                    "alignItems": "center",
                    "gap": "0.75rem",
                    "flexWrap": "wrap",
                    "padding": "1rem",
                    "color": "#e5e7eb",
                },
            ),
            dcc.Graph(
                id="footprint-chart",
                config={"displaylogo": False, "responsive": True},
            ),
            html.Div(
                "La inclinación de la hoja sigue el cambio neto: sube = alcista, "
                "baja = bajista. El relieve y el color muestran el delta por "
                "nivel (verde comprador, rojo vendedor, gris sin operaciones). "
                "El footprint omite Bars cuyo lado agresor no es conocido; "
                "el delta describe operaciones ejecutadas, no profundidad del libro.",
                style={"color": "#9ca3af", "padding": "0 1rem 1rem"},
            ),
            dcc.Interval(id="clock", interval=args.refresh * 1000),
        ],
        style={"backgroundColor": "#111", "minHeight": "100vh"},
    )

    @app.callback(
        Output("footprint-chart", "figure"),
        Input("clock", "n_intervals"),
        Input("timeframe", "value"),
        Input("price-step", "value"),
        Input("price-bins", "value"),
        Input("visible-bars", "value"),
    )
    def update(_, timeframe, price_step, bins, visible_bars):
        timeframe = timeframe if timeframe in TIMEFRAMES else args.timeframe
        price_step = (
            float(price_step)
            if isinstance(price_step, (int, float)) and math.isfinite(price_step)
            else 0.0
        )
        bins = int(bins) if isinstance(bins, (int, float)) else args.bins
        visible_bars = (
            int(visible_bars)
            if isinstance(visible_bars, (int, float))
            else args.visible_bars
        )
        bins = min(max(bins, 2), 200)
        visible_bars = min(max(visible_bars, 1), 200)
        price_step = max(price_step, 0.0)
        try:
            bars, feed_status = load_shared_bars(
                session, args.feed_url, args.source, args.symbol
            )
            status = f"{args.source} · feed 5m · {len(bars)} Bars · {feed_status}"
        except (requests.RequestException, RuntimeError, ValueError) as exc:
            bars = []
            status = f"error feed compartido: {str(exc)[:120]}"
        return create_figure(
            bars,
            args.symbol,
            status,
            timeframe,
            price_step,
            bins,
            visible_bars,
        )

    app.run(port=args.port, debug=False)


if __name__ == "__main__":
    main()
