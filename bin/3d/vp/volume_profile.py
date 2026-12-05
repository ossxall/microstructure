#!/usr/bin/env python3
"""Perfil de volumen 3D de Bars v4 obtenidas del feed compartido."""

import argparse
import math
import os
import re
import time

import numpy as np
import plotly.graph_objects as go
import requests
from dash import Dash, Input, Output, dcc, html
from plotly.subplots import make_subplots


FEED_ENDPOINT = "/bars"
DEFAULT_FEED_URL = "http://127.0.0.1:8059"
TIMEFRAME = "5m"
BAR_MS = 5 * 60_000
MIN_MS = 60_000
HORA_MS = 60 * MIN_MS
VENTANA_MS = 24 * HORA_MS
PRICE_SCALE = 10**8
QTY_SCALE = 10**8
TIME_UNIT_MILLISECONDS = 1
SCHEMA_VERSION = 4
COVERAGE_UNKNOWN_SIDE = 1 << 4
MAX_ATRASO_MS = 2 * BAR_MS
UMBRAL = 0.4
PESOS = {
    "Pendiente del precio": 0.35,
    "Precio vs VWAP": 0.20,
    "Delta de agresión": 0.30,
    "Migración del VWAP": 0.15,
}
VERDE, ROJO, GRIS = "#26a69a", "#ef5350", "#9e9e9e"


def ahora_ms():
    return int(time.time() * 1000)


def _integer(value, field):
    """Lee enteros decimales serializados como número o cadena."""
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
    """Valida Bars v4 y convierte footprint/price a unidades de mercado."""
    parsed = {}
    for index, raw in enumerate(history):
        try:
            bar = _object(raw, "Bar")
            header = _object(bar["header"], "header")
            identity = _object(bar["identity"], "identity")
            price = _object(bar["price"], "price")
            footprint = _object(bar["footprint"], "footprint")

            version = _integer(bar["schema_version"], "schema_version")
            header_version = _integer(header["schema_version"], "header.schema_version")
            if version != SCHEMA_VERSION or header_version != version:
                raise ValueError("schema_version debe ser 4 y coincidir con header")

            timestamp = _integer(bar["timestamp"], "timestamp")
            if timestamp != _integer(header["timestamp"], "header.timestamp"):
                raise ValueError("timestamp no coincide con header.timestamp")
            if timestamp < 0:
                raise ValueError("timestamp no puede ser negativo")
            if bar["source"] != source or bar["symbol"] != symbol:
                raise ValueError("el feed compartido entrega otra serie")
            if bar["timeframe"] != TIMEFRAME:
                raise ValueError(f"el feed compartido no entrega Bars {TIMEFRAME}")

            revision = _integer(bar["revision"], "revision")
            expected_key = f"{source}/{symbol}/{TIMEFRAME}/{timestamp}"
            if not 0 <= revision < 2**64 or not 0 <= timestamp < 2**64:
                raise ValueError("timestamp o revision fuera de rango")
            if bar.get("bar_key") != expected_key:
                raise ValueError("revision o bar_key inválido")
            if (
                _integer(header["price_scale"], "header.price_scale") != 8
                or _integer(header["quantity_scale"], "header.quantity_scale") != 8
            ):
                raise ValueError("Bar v4 requiere escalas de precio y cantidad 10^8")
            if _integer(header["time_unit"], "header.time_unit") != TIME_UNIT_MILLISECONDS:
                raise ValueError("Bar v4 requiere timestamps en milisegundos")

            raw_prices = {
                name: _integer(price[name], f"price.{name}")
                for name in ("open", "high", "low", "close")
            }
            prices = {name: value / PRICE_SCALE for name, value in raw_prices.items()}
            if (
                any(not math.isfinite(value) or value <= 0 for value in prices.values())
                or prices["high"] < max(prices["open"], prices["close"], prices["low"])
                or prices["low"] > min(prices["open"], prices["close"], prices["high"])
            ):
                raise ValueError("precios OHLC incoherentes")

            coverage_flags = _integer(
                identity["coverage_flags"], "identity.coverage_flags"
            )
            if not 0 <= coverage_flags < 2**32:
                raise ValueError("identity.coverage_flags debe caber en u32")
            raw_levels = footprint["levels"]
            if not isinstance(raw_levels, list):
                raise ValueError("footprint.levels debe ser una lista")
            levels_by_price = {}
            for level_index, raw_level in enumerate(raw_levels):
                level = _object(raw_level, "footprint level")
                raw_level_price = _integer(level["price"], "level.price")
                raw_volume = _integer(level["total_qty"], "level.total_qty")
                raw_buy = _integer(level["buy_qty"], "level.buy_qty")
                raw_sell = _integer(level["sell_qty"], "level.sell_qty")
                if raw_volume != raw_buy + raw_sell:
                    raise ValueError("total_qty no coincide con buy_qty + sell_qty")
                level_price = raw_level_price / PRICE_SCALE
                volume = raw_volume / QTY_SCALE
                buy = raw_buy / QTY_SCALE
                sell = raw_sell / QTY_SCALE
                if (
                    not math.isfinite(level_price)
                    or level_price <= 0
                    or not math.isfinite(volume)
                    or volume < 0
                    or buy < 0
                    or sell < 0
                ):
                    raise ValueError(f"footprint level inválido en posición {level_index}")
                if volume > 0:
                    accumulated = levels_by_price.setdefault(
                        level_price, {"volume": 0.0, "buy": 0.0, "sell": 0.0}
                    )
                    accumulated["volume"] += volume
                    accumulated["buy"] += buy
                    accumulated["sell"] += sell

            levels = [
                {"price": level_price, **values}
                for level_price, values in sorted(levels_by_price.items())
            ]
            profile_volume = sum(level["volume"] for level in levels)
            profile_notional = sum(
                level["price"] * level["volume"] for level in levels
            )
            profile_delta = sum(level["buy"] - level["sell"] for level in levels)
            parsed_bar = {
                "time": timestamp,
                "revision": revision,
                **prices,
                "levels": levels,
                "volume": profile_volume,
                "notional": profile_notional,
                "delta": profile_delta,
                "side_valid": not bool(coverage_flags & COVERAGE_UNKNOWN_SIDE),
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


def describe_latest_bar(bars, current_ms=None):
    if not bars:
        return "sin Bars"
    current_ms = ahora_ms() if current_ms is None else current_ms
    age_minutes = max(0, (current_ms - bars[-1]["time"]) // MIN_MS)
    if age_minutes >= 24 * 60:
        age = f"{age_minutes // (24 * 60)}d {(age_minutes // 60) % 24}h"
    elif age_minutes >= 60:
        age = f"{age_minutes // 60}h {age_minutes % 60}m"
    else:
        age = f"{age_minutes}m"
    return f"última Bar hace {age}"


def calcular_superficie(bars, fin_ms, slice_min, bins, modo):
    """Matriz Z [franjas temporales x niveles de precio] desde footprint."""
    inicio = fin_ms - VENTANA_MS
    n_t = VENTANA_MS // (slice_min * MIN_MS)
    timestamps, prices, volumes = [], [], []
    for bar in bars:
        if not inicio <= bar["time"] <= fin_ms:
            continue
        for level in bar["levels"]:
            if level["volume"] > 0:
                timestamps.append(bar["time"])
                prices.append(level["price"])
                volumes.append(level["volume"])
    if not prices:
        return None

    prices = np.asarray(prices, dtype=float)
    timestamps = np.asarray(timestamps, dtype=float)
    volumes = np.asarray(volumes, dtype=float)
    lo, hi = float(prices.min()), float(prices.max())
    if lo == hi:
        padding = max(abs(lo) * 1e-8, 1e-8)
        lo, hi = lo - padding, hi + padding
    Z, t_edges, p_edges = np.histogram2d(
        timestamps,
        prices,
        bins=[n_t, bins],
        range=[[inicio, fin_ms], [lo, hi]],
        weights=volumes,
    )
    if modo == "acumulado":
        Z = np.cumsum(Z, axis=0)
    return Z, t_edges, (p_edges[:-1] + p_edges[1:]) / 2


def value_area(perfil, precios, fraccion=0.70):
    """Calcula POC, VAH y VAL expandiendo desde el POC."""
    poc = int(np.argmax(perfil))
    lo = hi = poc
    acum, objetivo = perfil[poc], perfil.sum() * fraccion
    while acum < objetivo and (lo > 0 or hi < len(perfil) - 1):
        abajo = perfil[lo - 1] if lo > 0 else -1
        arriba = perfil[hi + 1] if hi < len(perfil) - 1 else -1
        if arriba >= abajo:
            hi += 1
            acum += arriba
        else:
            lo -= 1
            acum += abajo
    return precios[poc], precios[hi], precios[lo]


def _series(bars):
    """Series por Bar con volumen y delta conocidos en footprint."""
    rows = []
    for bar in bars:
        if bar["volume"] <= 0:
            continue
        vwap = bar["notional"] / bar["volume"]
        variance = sum(
            (level["price"] - vwap) ** 2 * level["volume"]
            for level in bar["levels"]
        )
        rows.append(
            (
                bar["time"] // MIN_MS,
                bar["close"],
                bar["volume"],
                bar["notional"],
                bar["delta"],
                variance,
            )
        )
    return np.asarray(rows, dtype=float).T if rows else None


def tendencia(series, horizonte_h):
    """Puntaje retrospectivo entre -1 (bajista) y +1 (alcista)."""
    if series is None:
        return None
    minuto, cierre, vol, pv, delta, varianza_intra = series
    h = minuto > minuto[-1] - horizonte_h * 60
    minuto, cierre, vol, pv, delta, varianza_intra = (
        x[h] for x in (minuto, cierre, vol, pv, delta, varianza_intra)
    )
    if len(minuto) < 7 or minuto[-1] - minuto[0] < 30 or vol.sum() <= 0:
        return None

    log_cierre = np.log(cierre)
    tiempo = minuto - minuto[0]
    dt = np.diff(tiempo)
    if np.any(dt <= 0):
        return None
    tiempo_centrado = tiempo - tiempo.mean()
    log_cierre_centrado = log_cierre - log_cierre.mean()
    pendiente = np.dot(tiempo_centrado, log_cierre_centrado) / np.dot(
        tiempo_centrado, tiempo_centrado
    )
    residuos = np.diff(log_cierre) - pendiente * dt
    ruido_por_raiz_minuto = np.sqrt(np.mean((residuos / np.sqrt(dt)) ** 2))
    duracion = tiempo[-1]
    ruido = ruido_por_raiz_minuto * np.sqrt(duracion)
    cambio = pendiente * duracion

    vwap = pv.sum() / vol.sum()
    vwap_minuto = pv / vol
    varianza = (
        varianza_intra.sum()
        + np.sum(vol * (vwap_minuto - vwap) ** 2)
    ) / vol.sum()
    sigma = np.sqrt(max(float(varianza), 0.0))
    reciente = minuto > minuto[-1] - horizonte_h * 15
    if not np.any(reciente) or vol[reciente].sum() <= 0:
        return None
    vwap_reciente = pv[reciente].sum() / vol[reciente].sum()

    def escalar(valor, escala):
        return float(np.tanh(valor / escala)) if escala > 0 else float(np.sign(valor))

    factores = {
        "Pendiente del precio": escalar(cambio, 2 * ruido),
        "Precio vs VWAP": escalar(cierre[-1] - vwap, 2 * sigma),
        "Delta de agresión": escalar(delta.sum() / vol.sum(), 0.05),
        "Migración del VWAP": escalar(vwap_reciente - vwap, 2 * sigma),
    }
    return sum(PESOS[key] * value for key, value in factores.items()), factores


def clasificar(puntaje):
    if puntaje > UMBRAL:
        return "ALCISTA", VERDE
    if puntaje < -UMBRAL:
        return "BAJISTA", ROJO
    return "LATERAL", GRIS


def hoja_flotante(fig, precios, horas, zmax, puntaje):
    """Plano orientativo de tendencia; su altura no es volumen."""
    nombre, color = clasificar(puntaje)
    base, amplitud = 1.7 * zmax, 0.6 * zmax
    z = base + puntaje * amplitud * np.linspace(-1, 1, len(horas))
    fig.add_trace(
        go.Surface(
            x=[precios[0], precios[-1]],
            y=horas,
            z=np.column_stack([z, z]),
            colorscale=[[0, color], [1, color]],
            showscale=False,
            opacity=0.55,
            hovertemplate=f"Tendencia: {nombre} ({puntaje:+.2f})<extra></extra>",
        )
    )
    centro = (precios[0] + precios[-1]) / 2
    fig.add_trace(
        go.Scatter3d(
            x=[centro] * len(horas),
            y=horas,
            z=z,
            mode="lines+markers+text",
            line=dict(color="white", width=7),
            marker=dict(size=[0] * (len(horas) - 1) + [9], color=color),
            text=[""] * (len(horas) - 1) + [nombre],
            textposition="top left",
            textfont=dict(color=color, size=18),
            hoverinfo="skip",
            showlegend=False,
        )
    )
    fig.update_layout(scene_zaxis_range=[0, base + 1.3 * amplitud])


def panel(series, resultado, horizonte_h):
    """Precio/VWAP, delta acumulado y factores de tendencia."""
    fig = make_subplots(
        rows=3,
        cols=1,
        vertical_spacing=0.1,
        row_heights=[0.45, 0.3, 0.25],
        subplot_titles=(
            "Precio y VWAP (24 h)",
            "Delta acumulado (footprint)",
            "Factores: -1 bajista, +1 alcista",
        ),
    )
    fig.update_layout(
        template="plotly_dark",
        uirevision="fija",
        height=700,
        margin=dict(l=140, r=20, t=40, b=30),
        showlegend=False,
    )
    if series is None:
        return fig

    minuto, cierre, vol, pv, delta, _ = series
    horas = (minuto.astype("int64") * MIN_MS).astype("datetime64[ms]")
    horas = np.datetime_as_string(horas, unit="m")
    for fila, y, nombre, color in (
        (1, cierre, "Precio", "white"),
        (1, np.cumsum(pv) / np.cumsum(vol), "VWAP", "orange"),
        (2, np.cumsum(delta), "Delta", "#42a5f5"),
    ):
        fig.add_trace(
            go.Scatter(x=horas, y=y, name=nombre, line=dict(color=color)),
            row=fila,
            col=1,
        )
    desde = max(
        0,
        np.searchsorted(minuto, minuto[-1] - horizonte_h * 60, side="right"),
    )
    for fila in (1, 2):
        fig.add_vrect(
            x0=horas[desde],
            x1=horas[-1],
            fillcolor="white",
            opacity=0.08,
            line_width=0,
            row=fila,
            col=1,
        )
    if resultado:
        factores = resultado[1]
        fig.add_trace(
            go.Bar(
                y=list(factores),
                x=list(factores.values()),
                orientation="h",
                marker_color=[VERDE if value > 0 else ROJO for value in factores.values()],
                hovertemplate="%{y}: %{x:+.2f}<extra></extra>",
            ),
            row=3,
            col=1,
        )
    fig.update_xaxes(range=[-1, 1], row=3, col=1)
    fig.update_yaxes(autorange="reversed", row=3, col=1)
    return fig


def figura(bars, args, feed_status):
    fig = go.Figure()
    fig.update_layout(
        template="plotly_dark",
        uirevision="fija",
        height=850,
        margin=dict(l=0, r=0, t=60, b=0),
    )
    estado = f"feed · {feed_status} · {describe_latest_bar(bars)}"
    fin = ahora_ms()
    result = calcular_superficie(bars, fin, args.slice, args.bins, args.modo)
    if result is None:
        fig.update_layout(title=f"{args.symbol} · perfil 3D · {estado} · sin niveles")
        return fig

    Z, t_edges, prices = result
    horas = np.datetime_as_string(
        t_edges[:-1].astype("int64").astype("datetime64[ms]"), unit="m"
    )
    perfil = Z[-1] if args.modo == "acumulado" else Z.sum(axis=0)
    poc, vah, val = value_area(perfil, prices)
    fig.add_trace(
        go.Surface(
            x=prices,
            y=horas,
            z=Z,
            colorscale="Viridis",
            colorbar=dict(title="Volumen"),
            hovertemplate=(
                "Precio %{x:.8g}<br>%{y} UTC<br>Vol %{z:,.5g}<extra></extra>"
            ),
        )
    )
    for name, level, color in (
        ("POC", poc, "red"),
        ("VAH", vah, "orange"),
        ("VAL", val, "orange"),
    ):
        fig.add_trace(
            go.Scatter3d(
                x=[level, level],
                y=[horas[0], horas[-1]],
                z=[0, 0],
                mode="lines",
                line=dict(color=color, width=8),
                name=f"{name} {level:.8g}",
            )
        )

    series = _series([bar for bar in bars if bar["time"] >= fin - VENTANA_MS])
    latest_time = bars[-1]["time"] if bars else 0
    latest_is_fresh = fin - (latest_time + BAR_MS) <= MAX_ATRASO_MS
    resultado = tendencia(series, args.horizonte) if latest_is_fresh else None
    if resultado:
        hoja_flotante(fig, prices, horas, float(Z.max()), resultado[0])
        senal = f"{clasificar(resultado[0])[0]} {resultado[0]:+.2f}"
    elif not latest_is_fresh:
        senal = "tendencia: datos atrasados"
    else:
        senal = "tendencia: datos insuficientes"

    fig.update_layout(
        title=(
            f"{args.symbol} · {TIMEFRAME} · perfil 24 h · {estado} · "
            f"<b>{senal}</b><br>POC {poc:.8g} | VAH {vah:.8g} | VAL {val:.8g}"
        ),
        legend=dict(x=0, y=1),
        scene=dict(
            xaxis_title="Precio",
            yaxis_title="Hora (UTC)",
            zaxis_title="Volumen footprint (activo base)",
            aspectratio=dict(x=1.0, y=1.6, z=0.9),
            camera=dict(
                eye=dict(x=2.0, y=-0.7, z=0.7),
                center=dict(x=0, y=0, z=-0.1),
            ),
        ),
    )
    return fig


def main():
    parser = argparse.ArgumentParser(
        description="Volume profile 3D desde Bars v4 del feed compartido"
    )
    parser.add_argument("--symbol", default="BTCUSDT")
    parser.add_argument("--source", default="binance")
    parser.add_argument(
        "--feed-url",
        default=os.getenv("BAR_FEED_URL", DEFAULT_FEED_URL),
        help="URL base del feed compartido (o variable BAR_FEED_URL)",
    )
    parser.add_argument("--slice", type=int, default=15, help="minutos por franja")
    parser.add_argument("--bins", type=int, default=80, help="niveles de precio")
    parser.add_argument("--modo", choices=["franja", "acumulado"], default="franja")
    parser.add_argument(
        "--refresco", "--refresh", dest="refresh", type=int, default=15,
        help="segundos entre lecturas del feed",
    )
    parser.add_argument("--port", type=int, default=8050)
    parser.add_argument(
        "--horizonte", type=float, default=4,
        help="horas usadas para la tendencia (0.5 a 24)",
    )
    args = parser.parse_args()

    if not 1 <= args.slice <= 720 or 1440 % args.slice:
        parser.error("--slice debe dividir 1440 (ej. 5, 10, 15, 30, 60)")
    if not 2 <= args.bins <= 1000:
        parser.error("--bins debe estar entre 2 y 1000")
    if not 0.5 <= args.horizonte <= 24:
        parser.error("--horizonte debe estar entre 0.5 y 24")
    if not 1 <= args.refresh <= 3600:
        parser.error("--refresco debe estar entre 1 y 3600 segundos")
    if not 1 <= args.port <= 65535:
        parser.error("--port debe estar entre 1 y 65535")

    args.symbol = args.symbol.upper()
    if not re.fullmatch(r"[A-Z0-9]{1,30}", args.symbol):
        parser.error("--symbol solo puede contener letras ASCII y números")
    if not re.fullmatch(r"[A-Za-z0-9_-]+", args.source):
        parser.error("--source solo puede contener letras, números, guion y guion bajo")

    session = requests.Session()
    app = Dash(__name__)
    app.title = f"{args.symbol} · Volume Profile 3D"
    app.layout = html.Div(
        [
            dcc.Graph(id="superficie"),
            dcc.Graph(id="panel"),
            html.Div(
                "El perfil usa niveles del footprint con lado conocido; "
                "el volumen con lado desconocido se omite. "
                "La tendencia es retrospectiva y no predice el precio.",
                style={"color": "#9ca3af", "padding": "0 1rem 1rem"},
            ),
            dcc.Interval(id="reloj", interval=args.refresh * 1000),
        ],
        style={"backgroundColor": "#111", "minHeight": "100vh"},
    )

    @app.callback(
        Output("superficie", "figure"),
        Output("panel", "figure"),
        Input("reloj", "n_intervals"),
    )
    def actualizar(_):
        try:
            bars, feed_status = load_bars(
                session, args.feed_url, args.source, args.symbol
            )
            status = (
                f"{args.source} · feed {TIMEFRAME} · {len(bars)} Bars · "
                f"{feed_status} · {describe_latest_bar(bars)}"
            )
            series = _series(
                [bar for bar in bars if bar["time"] >= ahora_ms() - VENTANA_MS]
            )
            last_time = bars[-1]["time"] if bars else 0
            fresh = ahora_ms() - (last_time + BAR_MS) <= MAX_ATRASO_MS
            resultado = tendencia(series, args.horizonte) if fresh else None
            return figura(bars, args, status), panel(series, resultado, args.horizonte)
        except (requests.RequestException, RuntimeError, ValueError) as exc:
            status = f"error feed compartido: {str(exc)[:100]}"
            return figura([], args, status), panel(None, None, args.horizonte)

    app.run(port=args.port, debug=False)


if __name__ == "__main__":
    main()
