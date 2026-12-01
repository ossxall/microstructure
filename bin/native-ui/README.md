# Native UI

La aplicación se conecta directamente al servidor de mercado:

```bash
cargo run --manifest-path bin/native-ui/Cargo.toml
```

Por defecto utiliza `http://127.0.0.1:3001/api/market`, con:

- `POST /get-history` para cargar las últimas Bars.
- `/ws` para recibir las Bars live.

Se puede cambiar la dirección base con `NATIVE_UI_SERVER_URL`. Para indicar una
dirección WebSocket distinta, se puede definir `NATIVE_UI_WEBSOCKET_URL`.

Cada tab abre un feed aislado y mantiene su propio layout de Charts; añadir o
cerrar un Chart actualiza las necesidades de cálculo de ese feed. El código de
cada Chart vive en su propio módulo bajo `src/charts/`, mientras que cada pestaña
conserva su feed, layout y snapshot. Cada Chart declara los campos que calcula.
Cada pestaña admite hasta dos páginas de Charts, con un máximo de cuatro por
página y ocho en total. Los controles de página están junto a «Stop Loss»; al
añadir un quinto Chart se abre automáticamente la segunda página.
History se pide con
`include_raw_ticks: true`; el cliente conserva el JSON completo de History y de
cada evento live para que los Charts puedan calcular desde cualquier atributo
de Bar. La capa de cálculo reconcilia history y live por timestamp y publica un
snapshot inmutable compartido por todos los Charts del feed. `ChartSnapshot` expone
las Bars completas en `full_bars`. Para acceder a los campos de una Bar, usa
`BarSnapshot::attributes()`: devuelve el objeto de Bar tanto para history como
para eventos live (en estos últimos, extrae el objeto `data`). `revision`,
`is_final` y los conflictos de revisión también se exponen como metadatos del
snapshot. Usa `BarSnapshot::source_payload()` si necesitas el envoltorio del
evento live, por ejemplo para leer `event_id`. En history, el payload suele ser
directamente el objeto Bar. Ambos métodos exponen la estructura JSON
parseada, no el texto original byte por byte. Los datos se comparten mediante
`Arc`, sin clonar el contenido al publicar el snapshot. El OHLCV actual solo
proyecta precio y `volume_flow.total_qty` para el dibujo. Cada tab tiene además
un worker de indicadores: recibe snapshots y el plan de Charts, calcula sus
series fuera del render y publica resultados inmutables. El render consume las
series vigentes; los objetos `egui_plot` y los cálculos dependientes del viewport
se mantienen en la UI. Además de OHLCV y Momentum alcista/bajista, el catálogo
incluye Footprint: muestra una sola vela resampleada desde las Bars finales de
la misma tab, con 1h por defecto y opciones compatibles con el timeframe fuente.
Fusiona los niveles y recalcula sus métricas con enteros exactos; la vista agrupa
por defecto cuatro niveles de precio para hacer las filas más gruesas, ajustable
desde el chart. Al elegir ventanas más largas solicita más history del mismo feed.
Momentum replica el suavizado 14, la referencia de intensidad 100, el peso de
flujo 0,5, el tope 3 y el calentamiento de 30 Bars de la UI web, y marca Bars
con integridad dudosa.
El Chart «Flujo Bid/Ask» permite alternar sus velas acumuladas con un oscilador
0–100: calcula `100 × Ask / (Ask + Bid)` sobre las últimas 14 Bars. El 50 marca
equilibrio; 20 y 80 destacan predominio Bid y Ask. Mide participación del flujo
agresor, no sobrecompra/sobreventa ni probabilidad de reversión.
Sus marcas TA-Lib se limitan a envolvente, estrellas de mañana/tarde, tres
soldados/cuervos, piercing y dark cloud cover; se omiten señales menos
direccionales para reducir el ruido visual.
El Chart «Trades institucionales» grafica los trades grandes recibidos en Bars
live (no toma trades del history), con un notional mínimo configurable de
50 000 por defecto y opciones desde 1 000 hasta 100 000 000. Sus alertas
BUY/SELL usan `src/assets/up.wav` y `src/assets/down.aiff`; se pueden silenciar
desde el propio Chart. Las alertas del feed activo se procesan aunque el Chart
esté en otra página.

Arrastra el asa `⠿` de un Chart y suéltalo sobre un borde de otro: arriba/abajo
para reordenarlos en filas, o a la izquierda/derecha para ponerlos en la misma
fila. Una línea verde indica dónde quedará el Chart.

El límite inicial es 50 Bars completas. «Cargar 50 Bars más» aumenta el límite
de la consulta; como el endpoint de history devuelve las últimas `limit` Bars,
se reconcilian con las ya cargadas por timestamp y revisión.

El botón «Logs» abre el registro de estado de la aplicación: configuración de
endpoints, ciclo de vida de tabs/Charts, conexiones y resultados/errores de
history. Mantiene un máximo de 500 entradas, agrupa mensajes repetidos y no
registra cada evento live.


                 ┌─────────────────────────────┐
                 │      History HTTP / WS      │
                 └──────────────┬──────────────┘
                                │ CalculationInput
                                ▼
                 ┌─────────────────────────────┐
                 │ Worker de mercado          │
                 │ por tab/feed               │
                 │ parsea, reconcilia y       │
                 │ proyecta las Bars          │
                 └────────┬─────────────┬────┘
                          │             │
       watch: Arc<ChartSnapshot>        │ señal sync (capacidad 1)
       con generation                   │ se coalescen avisos
                          │             ▼
                          │    ┌────────────────────────────┐
                          │    │ Worker de indicadores       │◄──── Chart plan
                          │    │ por tab                     │      (ChartKind
                          │    │ lee el Arc más reciente     │       activos)
                          │    │ calcula EMA 55/200 y        │
                          │    │ Momentum alcista/bajista    │
                          │    └──────────────┬─────────────┘
                          │                   │
                          │       watch: Arc<IndicatorSnapshot>
                          │       con source_generation
                          │                   │
                          ▼                   ▼
                 ┌─────────────────────────────┐
                 │ ChartApp / capa de render   │
                 │ lee ambos snapshots         │
                 │ comprueba las generaciones │
                 └──────────────┬──────────────┘
                                │
                                ▼
                 ┌─────────────────────────────┐
                 │ egui_plot                   │
                 │ dibuja OHLCV, EMA y Momentum │
