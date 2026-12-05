#!/usr/bin/env python3
"""Momentum Clock (MC) para Bars v4 del feed compartido."""

import argparse
import base64
import io
import math
import os
import re
from dataclasses import dataclass
from datetime import datetime, timezone

import matplotlib

matplotlib.use("Agg")

import matplotlib.dates as mdates
import matplotlib.pyplot as plt
from matplotlib.patches import Circle
import requests
from dash import Dash, Input, Output, dcc, html


FEED_ENDPOINT = "/bars"
DEFAULT_FEED_URL = "http://127.0.0.1:8059"
TIMEFRAME = "5m"
BAR_MS = 5 * 60_000
SCHEMA_VERSION = 4
PRICE_SCALE_EXPONENT = 8
QTY_SCALE_EXPONENT = 8
TIME_UNIT_MILLISECONDS = 1

W_FLOW = 0.60
W_PRICE = 0.40
N_SCALE = 100
N_HIST = 5
N_SIGNAL = 9
Z_CAP = 3.0
BETA_MIN_OBS = 30
BETA_MAX = 5.0
BETA_RIDGE = 0.01
MAX_GAP = 5
ABS_FLOW = 1.0
ABS_RES = 1.0
EPSILON = 1e-12

ALPHA_H = 2.0 / (N_HIST + 1)
ALPHA_S = 2.0 / (N_SIGNAL + 1)
ALPHA_SCALE_MIN = 2.0 / (N_SCALE + 1)
COVERAGE_SIDE_UNKNOWN = 1 << 4

POSITIVE = "#22c55e"
NEGATIVE = "#ef5350"


def _integer(value, field):
    """Parsea enteros JSON decimales sin pasar por aritmética de punto flotante."""
    if isinstance(value, bool):
        raise ValueError(f"{field} debe ser un entero")
    if isinstance(value, int):
        return value
    if isinstance(value, str):
        try:
            return int(value, 10)
        except ValueError as exc:
            raise ValueError(f"{field} debe ser un entero decimal") from exc
    raise ValueError(f"{field} debe ser un entero o cadena decimal")


def _object(value, field):
    if not isinstance(value, dict):
        raise ValueError(f"{field} debe ser un objeto")
    return value


def parse_server_bars(history, source, symbol):
    """Valida Bars v4 y convierte precios/cantidades usando sus escalas."""
    parsed = {}
    for index, raw in enumerate(history):
        try:
            bar = _object(raw, "Bar")
            header = _object(bar["header"], "header")
            identity = _object(bar["identity"], "identity")
            price = _object(bar["price"], "price")
            microstructure = _object(bar["microstructure"], "microstructure")

            version = _integer(bar["schema_version"], "schema_version")
            header_version = _integer(header["schema_version"], "header.schema_version")
            if version != SCHEMA_VERSION or header_version != version:
                raise ValueError("schema_version debe ser 4 y coincidir con header")

            timestamp = _integer(bar["timestamp"], "timestamp")
            header_timestamp = _integer(header["timestamp"], "header.timestamp")
            if timestamp != header_timestamp:
                raise ValueError("timestamp no coincide con header.timestamp")
            if timestamp < 0:
                raise ValueError("timestamp no puede ser negativo")

            bar_source = bar["source"]
            bar_symbol = bar["symbol"]
            timeframe = bar["timeframe"]
            if bar_source != source or bar_symbol != symbol:
                raise ValueError("el feed compartido entrega otra serie")
            if timeframe != TIMEFRAME:
                raise ValueError(f"el feed compartido no entrega Bars {TIMEFRAME}")

            revision = _integer(bar["revision"], "revision")
            if not 0 <= revision < 2**64:
                raise ValueError("revision debe ser u64")
            if not 0 <= timestamp < 2**64:
                raise ValueError("timestamp debe ser u64")
            expected_key = f"{source}/{symbol}/{timeframe}/{timestamp}"
            if bar.get("bar_key") != expected_key:
                raise ValueError("bar_key no coincide con la identidad de la Bar")

            price_scale = _integer(header["price_scale"], "header.price_scale")
            quantity_scale = _integer(header["quantity_scale"], "header.quantity_scale")
            if (
                price_scale != PRICE_SCALE_EXPONENT
                or quantity_scale != QTY_SCALE_EXPONENT
            ):
                raise ValueError("Bar v4 requiere escalas de precio y cantidad 10^8")
            time_unit = _integer(header["time_unit"], "header.time_unit")
            if time_unit != TIME_UNIT_MILLISECONDS:
                raise ValueError("Bar v4 requiere timestamps en milisegundos")

            ohlc_raw = {
                name: _integer(price[name], f"price.{name}")
                for name in ("open", "high", "low", "close")
            }
            delta_raw = _integer(
                microstructure["volume_imbalance"],
                "microstructure.volume_imbalance",
            )
            if any(not -(2**63) <= value < 2**63 for value in ohlc_raw.values()):
                raise ValueError("precios OHLC deben caber en i64")
            if not -(2**127) <= delta_raw < 2**127:
                raise ValueError("volume_imbalance debe caber en i128")
            coverage_flags = _integer(
                identity["coverage_flags"],
                "identity.coverage_flags",
            )
            if not 0 <= coverage_flags < 2**32:
                raise ValueError("coverage_flags debe caber en u32")
            ohlc = {
                name: value / (10**PRICE_SCALE_EXPONENT)
                for name, value in ohlc_raw.items()
            }
            delta = delta_raw / (10**QTY_SCALE_EXPONENT)
            if (
                any(not math.isfinite(value) or value <= 0 for value in ohlc.values())
                or ohlc["high"] < max(ohlc["open"], ohlc["close"], ohlc["low"])
                or ohlc["low"] > min(ohlc["open"], ohlc["close"], ohlc["high"])
            ):
                raise ValueError("precios OHLC incoherentes")

            parsed_bar = {
                "time": timestamp,
                "revision": revision,
                **ohlc,
                "delta": delta,
                "side_valid": not bool(coverage_flags & COVERAGE_SIDE_UNKNOWN),
                "coverage_flags": coverage_flags,
            }
            previous = parsed.get(timestamp)
            if previous is None or revision > previous["revision"]:
                parsed[timestamp] = parsed_bar
        except (KeyError, TypeError, OverflowError) as exc:
            raise ValueError(f"Bar v4 inválida en posición {index}") from exc
        except ValueError as exc:
            raise ValueError(f"Bar v4 inválida en posición {index}: {exc}") from exc

    return [parsed[timestamp] for timestamp in sorted(parsed)]


def load_bars(session, feed_url, source, symbol):
    """Lee y valida un snapshot del feed local compartido."""
    response = session.get(f"{feed_url.rstrip('/')}{FEED_ENDPOINT}", timeout=10)
    response.raise_for_status()
    payload = response.json()
    if not isinstance(payload, dict) or not payload.get("success"):
        raise ValueError("respuesta no exitosa del feed compartido")
    try:
        data = payload["data"]
        history = data["bars"]
    except (KeyError, TypeError) as exc:
        raise ValueError("respuesta del feed sin data.bars") from exc
    if not isinstance(data, dict):
        raise ValueError("data del feed debe ser un objeto JSON")
    if data.get("source") != source or data.get("symbol") != symbol:
        raise ValueError("el feed compartido entrega otra serie")
    if data.get("timeframe") != TIMEFRAME:
        raise ValueError(f"el feed compartido no entrega Bars {TIMEFRAME}")
    if not isinstance(history, list):
        raise ValueError("data.bars debe ser una lista")
    return (
        parse_server_bars(history, source, symbol),
        str(data.get("status", "estado desconocido")),
    )


def ema(previous, value, alpha):
    return previous + alpha * (value - previous)


def alpha_scale(observations):
    """Media acumulada durante N_SCALE observaciones y EMA a partir de ahí."""
    if observations <= 0:
        raise ValueError("observations debe ser positivo")
    if observations <= N_SCALE:
        return 1.0 / observations
    return ALPHA_SCALE_MIN


def normalize(value, mean_square):
    # mean_square tiene las unidades de value al cuadrado. Un umbral absoluto
    # aquí anularía señales válidas solo por ser pequeñas en esas unidades.
    if mean_square <= 0.0:
        return 0.0
    return max(-Z_CAP, min(Z_CAP, value / math.sqrt(mean_square)))


@dataclass
class MCState:
    prev_ts: int | None = None
    prev_close: float | None = None
    n_price: int = 0
    ms_r: float = 0.0
    n_flow: int = 0
    ms_d: float = 0.0
    n_pair: int = 0
    cross_zfzr: float = 0.0
    ms_zf: float = 0.0
    beta: float = 0.0
    hist: float = 0.0
    signal: float = 0.0
    last_gap: int = 0


def calculate_beta(state):
    if state.n_pair < BETA_MIN_OBS:
        return 0.0
    denominator = state.ms_zf + BETA_RIDGE
    if denominator <= EPSILON:
        return 0.0
    beta = state.cross_zfzr / denominator
    return max(-BETA_MAX, min(BETA_MAX, beta))


def _empty_point(timestamp, state):
    return {
        "time": timestamp,
        "kind": "EMPTY",
        "hist": state.hist,
        "signal": state.signal,
        "accel": state.hist - state.signal,
        "zf": None,
        "zr": None,
        "residual": None,
        "beta": state.beta,
        "absorbed": 0,
        "price_valid": False,
        "flow_valid": False,
        "price_ready": False,
        "flow_ready": False,
        "beta_ready": False,
        "ready": False,
        "gap_reset": False,
    }


def advance(state, bar):
    """Avanza el estado una Bar; retorna puntos vacíos y el punto de la Bar."""
    if not math.isfinite(bar["close"]) or bar["close"] <= 0:
        raise ValueError("close debe ser positivo y finito")
    timestamp = bar["time"]
    if timestamp < 0:
        raise ValueError("timestamp no puede ser negativo")

    empty_points = []
    gap_reset = False
    gap = 0
    has_price_return = state.prev_close is not None
    if state.prev_ts is not None:
        difference = timestamp - state.prev_ts
        if difference <= 0:
            raise ValueError("las Bars deben tener timestamps estrictamente crecientes")
        if difference % BAR_MS:
            raise ValueError("timestamp no está alineado con el timeframe 5m")
        gap = difference // BAR_MS - 1
        if gap > MAX_GAP:
            state.hist = 0.0
            state.signal = 0.0
            state.prev_close = None
            has_price_return = False
            state.last_gap = gap
            gap_reset = True
            # Un solo marcador rompe las líneas; no materializar miles de huecos.
            empty_points.append(
                {
                    "time": state.prev_ts + BAR_MS,
                    "kind": "GAP_RESET",
                    "hist": None,
                    "signal": None,
                    "accel": None,
                    "zf": None,
                    "zr": None,
                    "residual": None,
                    "beta": state.beta,
                    "absorbed": 0,
                    "price_valid": False,
                    "flow_valid": False,
                    "price_ready": False,
                    "flow_ready": False,
                    "beta_ready": False,
                    "ready": False,
                    "gap_reset": True,
                }
            )
        else:
            for index in range(1, gap + 1):
                state.hist = ema(state.hist, 0.0, ALPHA_H)
                state.signal = ema(state.signal, state.hist, ALPHA_S)
                empty_points.append(
                    _empty_point(state.prev_ts + index * BAR_MS, state)
                )
            if gap:
                # No se asigna el retorno de varios intervalos al flujo de uno.
                has_price_return = False
            state.last_gap = gap

    side_valid = bool(bar["side_valid"])
    price_valid = has_price_return and gap == 0 and not gap_reset
    zr = (
        normalize(math.log(bar["close"] / state.prev_close), state.ms_r)
        if price_valid
        else None
    )
    zf = normalize(bar["delta"], state.ms_d) if side_valid else None

    beta = calculate_beta(state)
    # beta usa solo parejas anteriores; readiness debe describir esa estimación,
    # no el contador después de incorporar la Bar actual.
    beta_ready = state.n_pair >= BETA_MIN_OBS
    residual = zr - beta * zf if price_valid and side_valid else None

    if price_valid:
        state.n_price += 1
        state.ms_r = ema(
            state.ms_r,
            math.log(bar["close"] / state.prev_close) ** 2,
            alpha_scale(state.n_price),
        )

    if side_valid:
        state.n_flow += 1
        state.ms_d = ema(
            state.ms_d,
            bar["delta"] ** 2,
            alpha_scale(state.n_flow),
        )

    if price_valid and side_valid:
        state.n_pair += 1
        pair_alpha = alpha_scale(state.n_pair)
        state.cross_zfzr = ema(
            state.cross_zfzr,
            zf * zr,
            pair_alpha,
        )
        state.ms_zf = ema(
            state.ms_zf,
            zf * zf,
            pair_alpha,
        )

    # Usa solo las dimensiones disponibles en esta observación.
    if price_valid and side_valid:
        momentum = W_FLOW * zf + W_PRICE * zr
    elif price_valid:
        momentum = zr
    elif side_valid:
        momentum = zf
    else:
        momentum = 0.0

    state.hist = ema(state.hist, momentum, ALPHA_H)
    state.signal = ema(state.signal, state.hist, ALPHA_S)
    state.prev_ts = timestamp
    state.prev_close = bar["close"]
    state.beta = beta

    price_ready = state.n_price >= N_SCALE
    flow_ready = (
        side_valid
        and state.n_flow >= N_SCALE
        and state.n_pair >= N_SCALE
        and state.n_pair >= BETA_MIN_OBS
    )
    absorbed = 0
    if (
        price_valid
        and flow_ready
        and beta_ready
        and zf is not None
        and residual is not None
        and abs(zf) > ABS_FLOW
        and residual * (1 if zf > 0 else -1) < -ABS_RES
    ):
        absorbed = 1 if zf > 0 else -1

    point = {
        "time": timestamp,
        "kind": "BAR",
        "hist": state.hist,
        "signal": state.signal,
        "accel": state.hist - state.signal,
        "zf": zf,
        "zr": zr,
        "residual": residual,
        "beta": beta,
        "absorbed": absorbed,
        "price_valid": price_valid,
        "flow_valid": side_valid,
        "price_ready": price_ready,
        "flow_ready": flow_ready,
        "beta_ready": beta_ready,
        "ready": price_valid and price_ready,
        "gap_reset": gap_reset,
        "last_gap": gap,
    }
    return empty_points + [point]


def calculate_mc(bars):
    """Reproduce la ventana completa del feed, incluidas revisiones y huecos."""
    state = MCState()
    points = []
    for bar in bars:
        points.extend(advance(state, bar))
    return points


def _utc(timestamp):
    return datetime.fromtimestamp(timestamp / 1000, timezone.utc)


def _gauge_endpoint(value, radius=0.82):
    """Mapea H a una aguja circular: cero a la derecha, positivos arriba."""
    normalized = max(-1.0, min(1.0, value / Z_CAP))
    angle = math.pi * normalized / 2
    return radius * math.cos(angle), radius * math.sin(angle)


def create_figure(points, args):
    """Renderiza el dial actual y el historial temporal de H."""
    figure = plt.figure(figsize=(9, 10), dpi=120)
    figure.patch.set_facecolor("#111111")
    grid = figure.add_gridspec(2, 1, height_ratios=(1.2, 0.8), hspace=0.3)
    axis = figure.add_subplot(grid[0])
    history_axis = figure.add_subplot(grid[1])
    axis.set_facecolor("#111111")
    history_axis.set_facecolor("#111111")
    axis.set_aspect("equal")
    axis.set_xlim(-1.38, 1.38)
    axis.set_ylim(-1.48, 1.42)
    axis.axis("off")

    axis.text(
        0,
        1.34,
        f"{args.symbol} · MC · {TIMEFRAME}",
        ha="center",
        va="center",
        color="#f3f4f6",
        fontsize=16,
        fontweight="bold",
    )

    # La escala recorre la mitad derecha del dial: H < 0 queda debajo del
    # nivel cero horizontal y H > 0 queda arriba.
    axis.add_patch(
        Circle(
            (0, 0),
            0.94,
            facecolor="#161b22",
            edgecolor="#6b7280",
            linewidth=2,
        )
    )
    axis.plot([-0.9, 0.9], [0, 0], color="#4b5563", linewidth=1, zorder=2)

    for value in range(-3, 4):
        x, y = _gauge_endpoint(value, radius=0.94)
        inner_x, inner_y = _gauge_endpoint(value, radius=0.85)
        axis.plot(
            [inner_x, x],
            [inner_y, y],
            color="#9ca3af" if value else "#f3f4f6",
            linewidth=1.5 if value else 2.2,
            zorder=3,
        )
        label_x, label_y = _gauge_endpoint(value, radius=1.12)
        label = "0" if value == 0 else f"{value:+d}"
        axis.text(
            label_x,
            label_y,
            label,
            ha="center",
            va="center",
            color="#d1d5db",
            fontsize=10,
        )

    latest_value = next(
        (
            point["hist"]
            for point in reversed(points)
            if point.get("kind") == "BAR" and point.get("hist") is not None
        ),
        None,
    )
    if latest_value is not None and math.isfinite(latest_value):
        needle_color = (
            POSITIVE if latest_value > 0 else NEGATIVE if latest_value < 0 else "#d1d5db"
        )
        needle_x, needle_y = _gauge_endpoint(latest_value)
        axis.annotate(
            "",
            xy=(needle_x, needle_y),
            xytext=(0, 0),
            arrowprops={
                "arrowstyle": "-|>",
                "color": needle_color,
                "linewidth": 3,
                "mutation_scale": 18,
            },
            zorder=4,
        )
        value_label = f"H = {latest_value:+.2f}"
        value_color = needle_color
    else:
        value_label = "Esperando datos"
        value_color = "#9ca3af"

    axis.add_patch(
        Circle((0, 0), 0.055, facecolor="#f3f4f6", edgecolor="none", zorder=5)
    )
    axis.text(
        0,
        -1.34,
        value_label,
        ha="center",
        va="center",
        color=value_color,
        fontsize=17,
        fontweight="bold",
    )

    history_axis.set_title(
        "Historial de la aguja",
        color="#f3f4f6",
        fontsize=13,
        pad=10,
    )
    history_axis.set_ylabel("H", color="#d1d5db")
    history_axis.set_xlabel("Hora UTC", color="#d1d5db")
    history_axis.set_ylim(-Z_CAP, Z_CAP)
    history_axis.set_yticks(range(-3, 4))
    history_axis.tick_params(colors="#d1d5db")
    history_axis.grid(True, color="#374151", linewidth=0.6, alpha=0.7)
    for spine in history_axis.spines.values():
        spine.set_color("#4b5563")
    history_axis.axhline(0, color="#9ca3af", linewidth=1, alpha=0.8)

    history_points = [point for point in points if point.get("time") is not None]
    if history_points:
        history_times = [_utc(point["time"]) for point in history_points]
        history_values = [
            point["hist"] if point.get("hist") is not None else float("nan")
            for point in history_points
        ]
        history_axis.plot(
            history_times,
            history_values,
            color="#60a5fa",
            linewidth=1.8,
        )
        history_axis.xaxis.set_major_formatter(
            mdates.DateFormatter("%m-%d %H:%M", tz=timezone.utc)
        )
        history_axis.tick_params(axis="x", labelrotation=25)
    else:
        history_axis.text(
            0.5,
            0.5,
            "Sin historial",
            transform=history_axis.transAxes,
            ha="center",
            va="center",
            color="#9ca3af",
        )

    figure.subplots_adjust(left=0.1, right=0.96, top=0.96, bottom=0.08)
    image = io.BytesIO()
    figure.savefig(
        image,
        format="png",
        facecolor=figure.get_facecolor(),
        bbox_inches="tight",
    )
    plt.close(figure)
    encoded = base64.b64encode(image.getvalue()).decode("ascii")
    return f"data:image/png;base64,{encoded}"


def main():
    parser = argparse.ArgumentParser(
        description="Dashboard MC desde Bars v4 del feed comunitario compartido"
    )
    parser.add_argument("--symbol", default="BTCUSDT")
    parser.add_argument("--source", default="binance")
    parser.add_argument(
        "--feed-url",
        default=os.getenv("BAR_FEED_URL", DEFAULT_FEED_URL),
        help="URL base del feed compartido (o variable BAR_FEED_URL)",
    )
    parser.add_argument("--port", type=int, default=8053)
    parser.add_argument("--refresh", type=int, default=15)
    args = parser.parse_args()
    args.symbol = args.symbol.upper()
    if not re.fullmatch(r"[A-Z0-9]{1,30}", args.symbol):
        parser.error("--symbol solo puede contener letras ASCII y números")
    if not re.fullmatch(r"[A-Za-z0-9_-]+", args.source):
        parser.error("--source solo puede contener letras, números, guion y guion bajo")
    if not 1 <= args.port <= 65535:
        parser.error("--port debe estar entre 1 y 65535")
    if not 1 <= args.refresh <= 3600:
        parser.error("--refresh debe estar entre 1 y 3600 segundos")

    session = requests.Session()
    app = Dash(__name__)
    app.title = f"{args.symbol} · MC"
    app.layout = html.Div(
        [
            html.Img(
                id="mc-chart",
                style={
                    "width": "100%",
                    "maxWidth": "720px",
                    "height": "auto",
                    "display": "block",
                    "margin": "0 auto",
                },
            ),
            dcc.Interval(id="clock", interval=args.refresh * 1000),
        ],
        style={"backgroundColor": "#111", "minHeight": "100vh"},
    )

    @app.callback(Output("mc-chart", "src"), Input("clock", "n_intervals"))
    def update(_):
        try:
            bars, _feed_status = load_bars(
                session,
                args.feed_url,
                args.source,
                args.symbol,
            )
            # Replay del snapshot: las revisiones del feed sustituyen la Bar
            # completa y nunca mutan estado de cálculo confirmado en memoria.
            points = calculate_mc(bars)
        except (requests.RequestException, RuntimeError, ValueError) as exc:
            print(f"Feed MC: {str(exc)[:120]}", flush=True)
            points = []
        return create_figure(points, args)

    app.run(port=args.port, debug=False)


if __name__ == "__main__":
    main()
