# Binance USDⓈ-M OHLCV feed

`bin/feed` recoge velas de Binance USDⓈ-M Futures, las guarda en SQLite y
ofrece historial HTTP y actualizaciones WebSocket.

## Fuente y resampling

El feed consume **siempre velas de 1 minuto** desde Binance REST y el stream
`@kline_1m`. Los timeframes superiores se resamplean localmente desde esas
velas; no se solicitan intervalos mayores a Binance. `FEED_INTERVAL` se ignora
intencionalmente para preservar esta regla.

Cada proceso recoge un solo símbolo, definido por `FEED_SYMBOL` (por defecto
`BTCUSDT`). Las peticiones deben usar ese símbolo. Para servir otro, configura
otro proceso/base de datos con su propio `FEED_SYMBOL`.

## Endpoints

Por defecto, el servicio escucha en `127.0.0.1:8788`.

### Historial HTTP

```text
GET /live/feed/klines?symbol=BTCUSDT&timeframe=5m&limit=500&source=binance
```

`symbol` y `timeframe` son obligatorios; `limit` es opcional y por defecto es
500 (rango permitido: 1–1500). `source` es opcional y por defecto `binance`;
actualmente es el único proveedor soportado. Timeframes soportados: `1m`, `3m`,
`5m`, `15m`, `30m`, `1h`, `2h`, `4h`, `6h`, `8h`, `12h`, `1d`, `3d`, `1w` y `1M`.

La respuesta contiene `symbol`, `source`, `timeframe`, `count` y `candles`, en
orden cronológico ascendente. Cada vela incluye tiempos Unix en milisegundos,
OHLCV, volúmenes de cotización, operaciones, taker-buy y `is_closed`. Las
velas resampleadas solo se marcan cerradas cuando están presentes y cerradas
todas sus velas fuente de 1 minuto.

### Vela viva WebSocket

```text
ws://127.0.0.1:8788/live/feed/ws?symbol=BTCUSDT&timeframe=5m&source=binance
```

Al conectar se envía un mensaje `snapshot` y, ante cada actualización de la
fuente de 1 minuto, mensajes `candle` con `source` y la vela del timeframe
solicitado:

```json
{"type":"candle","symbol":"BTCUSDT","source":"binance","timeframe":"5m","data":{"open_time":0,"close_time":299999,"open":1,"high":2,"low":1,"close":2,"volume":3,"quote_volume":3,"trades":1,"taker_buy_base":1,"taker_buy_quote":1,"source_candles":5,"is_closed":true}}
```

### Diagnóstico

- `GET /live/feed/health`
- `GET /live/feed/status`
- `GET /live/feed/chart` (requiere Plotly)

## Ejecución

Instala el entorno virtual y sus dependencias:

```bash
bin/feed/install.sh
```

Después inicia el servicio desde la raíz del repositorio:

```bash
bin/feed/.venv/bin/python bin/feed/run.py
```

El instalador permite elegir intérprete con `PYTHON` y la ubicación del entorno
con `FEED_VENV`.

Configuración principal: `FEED_SYMBOL`, `FEED_DB_PATH`, `FEED_START_DATE`,
`FEED_STATUS_HOST` y `FEED_STATUS_PORT`. `FEED_WS_CONNECT_TIMEOUT` controla el
timeout de conexión WebSocket (por defecto, 10 segundos). El host por defecto
solo acepta conexiones locales; antes de exponerlo en red, limita el acceso
mediante la configuración de red correspondiente.
