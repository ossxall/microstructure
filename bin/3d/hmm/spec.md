# Histograma de momentum de microestructura (HMM)
## Especificación técnica de implementación — Bar v4

**Versión:** 2.0  
**Entrada:** Eventos Pulsar `bar.{timeframe}`  
**Contrato:** `Bar` schema_version = 4  
**Arquitectura:** Consumidor independiente, incremental y reconstruible  
**Estado:** Especificación para implementación

---

# 1. Objetivo

Construir un histograma de momentum que mida la presión agresora confirmada por el desplazamiento del precio.

El indicador combina:

- Flujo: desequilibrio de volumen comprador menos vendedor.
- Precio: retorno logarítmico entre cierres.
- Beta: respuesta habitual del precio al flujo.
- Residuo: movimiento del precio no explicado por el flujo.
- Histograma: combinación suavizada de flujo y precio.

El indicador no pretende medir OFI de libro de órdenes ni microprecio. Trabaja exclusivamente con trades agregados en `Bar` v4.

Se generan tres elementos:

1. Histograma principal `H`.
2. Línea de señal `S`.
3. Residuo de precio `U`, utilizado para identificar divergencias flujo-precio.

La salida es provisional para eventos live y definitiva para eventos finales.

# 2. Contrato de entrada: Bar v4

## 2.1 Sobre Pulsar

```text
Envelope:
    event_id       : String
    event_type     : String
    timestamp      : String decimal
    source         : String
    symbol         : String
    timeframe      : String
    revision       : String decimal
    is_final       : Boolean
    data           : Bar
```

Validaciones obligatorias:

```text
EXIGIR event_type = "bar." + timeframe
EXIGIR data.schema_version = 4
EXIGIR data.header.schema_version = data.schema_version
EXIGIR timestamp = data.timestamp
EXIGIR revision = data.revision
EXIGIR source = data.source
EXIGIR symbol = data.symbol
EXIGIR timeframe = data.timeframe
EXIGIR data.bar_key = clave(source, symbol, timeframe, timestamp)
```

Todos los enteros grandes serializados como cadenas deben parsearse con aritmética entera exacta antes de convertirlos a `real`.

No utilizar JavaScript Number para validar enteros de 64, 128 bits.

## 2.2 Campos utilizados

| Campo Bar v4 | Uso |
|---|---|
| `timestamp` | Identidad temporal |
| `revision` | Control de revisiones finales |
| `identity.n_trades` | Orden de snapshots live |
| `coverage_flags` | Calidad de cobertura |
| `price.close` | Retorno |
| `price.open` | Diagnóstico |
| `microstructure.volume_imbalance` | Flujo agresor |
| `volume_flow.vwap` | Anotación |
| `footprint.poc_price` | Anotación |
| `microstructure.price_efficiency` | Anotación |
| `integrity.sequence_gaps` | Calidad |
| `integrity.checksum` | Identidad del contenido |
| `integrity.quality_flags` | Calidad adicional |
| `identity.first_trade_id_raw` | Diagnóstico de secuencia |
| `identity.last_trade_id_raw` | Diagnóstico de secuencia |
| `identity.sequence_contiguous` | Calidad de secuencia |

No se necesita consumir `raw_ticks` para el cálculo normal.

## 2.3 Escalas

```text
PRICE_SCALE = 10^8
QTY_SCALE   = 10^8

close = price.close / PRICE_SCALE

delta = microstructure.volume_imbalance / QTY_SCALE

vwap = volume_flow.vwap / PRICE_SCALE

poc = footprint.poc_price / PRICE_SCALE

efficiency = microstructure.price_efficiency / PRICE_SCALE
```

El flujo se calcula con cantidades conocidas:

```text
volume_imbalance = buy_qty - sell_qty
```

Cuando existe lado desconocido, el flujo puede estar incompleto.

## 2.4 Flags de cobertura

```text
COVERAGE_RECEIVE_TIME_UNKNOWN = 1 << 0
COVERAGE_NON_NUMERIC_IDS      = 1 << 1
COVERAGE_DUPLICATES_UNKNOWN   = 1 << 2
COVERAGE_ORDER_UNKNOWN        = 1 << 3
COVERAGE_SIDE_UNKNOWN         = 1 << 4
COVERAGE_EXPECTED_UNKNOWN     = 1 << 5
COVERAGE_INVALIDS_UNKNOWN     = 1 << 6
```

Regla:

```text
side_valid =
    (coverage_flags & COVERAGE_SIDE_UNKNOWN) == 0
```

No utilizar el bit 16 como máscara: su valor numérico es 16, pero la posición del bit es 4.

Además:

```text
sequence_valid =
    identity.sequence_contiguous == 1
    AND integrity.sequence_gaps == 0
```

La continuidad de IDs es un diagnóstico, no un requisito absoluto para calcular momentum.

Un flujo con cobertura desconocida nunca debe presentarse como flujo completo.

# 3. Parámetros

Todos los periodos están expresados en barras.

```text
CONSTANTES:

    W_FLOW       = 0.60
    W_PRICE      = 0.40

    N_SCALE      = 100
    N_HIST       = 5
    N_SIGNAL     = 9

    Z_CAP        = 3.0

    BETA_MIN_OBS = 30
    BETA_MAX     = 5.0
    BETA_RIDGE   = 0.01
    EPSILON      = 1e-12

    MAX_GAP      = 5

    ABS_FLOW     = 1.0
    ABS_RES      = 1.0

    RETAIN       = max(1000, 2 * barras_en(reprocess_minutes))

    TF_MS        = duración del timeframe

    ALPHA_H      = 2 / (N_HIST + 1)
    ALPHA_S      = 2 / (N_SIGNAL + 1)

    ALPHA_SCALE_MIN = 2 / (N_SCALE + 1)
```

Los parámetros son iniciales y no están calibrados.

`BETA_RIDGE` es una regularización numérica, no un parámetro predictivo.

# 4. Modelo de estado

Se separan las estadísticas de precio, flujo y regresión.

Esto permite que una barra con flujo incompleto siga aportando información de precio sin contaminar la estadística del flujo.

```text
TYPE State:

    # Continuidad temporal
    prev_ts       : optional integer
    prev_close    : optional real

    # Estadísticas de precio
    n_price       : integer = 0
    ms_r          : real = 0

    # Estadísticas de flujo
    n_flow        : integer = 0
    ms_d          : real = 0

    # Regresión flujo-precio
    n_pair        : integer = 0
    cross_zfzr    : real = 0
    ms_zf         : real = 0

    beta          : real = 0

    # Indicador
    hist          : real = 0
    signal        : real = 0

    # Diagnóstico
    last_gap      : integer = 0
    regime_reset  : boolean = false
```

`cross_zfzr` es un segundo momento cruzado, no una covarianza centrada.

La regresión se define explícitamente sin intercepto.

# 5. Funciones matemáticas

## 5.1 EMA

```text
FUNCTION EMA(previous, value, alpha):

    RETURN previous + alpha * (value - previous)
```

## 5.2 Actualización de escala

Se utiliza media acumulada durante el calentamiento y EMA después.

```text
FUNCTION alpha_scale(n):

    IF n <= N_SCALE:
        RETURN 1 / n

    RETURN ALPHA_SCALE_MIN
```

`N_SCALE` observaciones forman una media acumulada exacta. Después se utiliza
la EMA cuya constante es `2 / (N_SCALE + 1)`. La transición ocurre después de
la observación `N_SCALE`; no se usa `max(1/n, ALPHA_SCALE_MIN)`, porque esa
fórmula cambiaría a EMA aproximadamente a mitad del calentamiento.

## 5.3 Normalización

```text
FUNCTION normalize(x, mean_square):

    IF mean_square <= EPSILON:
        RETURN 0

    z = x / sqrt(mean_square)

    RETURN clamp(z, -Z_CAP, +Z_CAP)
```

No se resta una media porque el objetivo es medir desviaciones respecto a cero.

La normalización representa una magnitud relativa, no un z-score estadístico convencional.

## 5.4 Beta regularizada

```text
FUNCTION calculate_beta(state):

    IF state.n_pair < BETA_MIN_OBS:
        RETURN 0

    denominator = state.ms_zf + BETA_RIDGE

    IF denominator <= EPSILON:
        RETURN 0

    beta = state.cross_zfzr / denominator

    RETURN clamp(beta, -BETA_MAX, +BETA_MAX)
```

`BETA_MAX` es un límite inicial configurable y debe validarse mediante pruebas.

La regresión es:

\[
\beta =
\frac{E[z_f z_r]}
{E[z_f^2]+\lambda}
\]

No se interpreta como una covarianza convencional.

# 6. Función principal: avanzar

Es la única función autorizada para modificar el estado matemático.

Recibe un estado y una barra final o provisional.

Devuelve un estado nuevo y un punto.

```text
FUNCTION avanzar(state0, bar):

    s = copy(state0)

    # -----------------------------------
    # 1. Validación de la barra
    # -----------------------------------

    REQUIRE bar.close > 0
    REQUIRE bar.ts >= 0

    IF s.prev_ts != NONE:

        REQUIRE bar.ts > s.prev_ts

        difference = bar.ts - s.prev_ts

        REQUIRE difference % TF_MS == 0

        k = difference / TF_MS - 1

    ELSE:

        k = 0

    price_valid = (s.prev_close != NONE AND k == 0)

    # -----------------------------------
    # 2. Gestión de huecos
    # -----------------------------------

    IF k > MAX_GAP:

        s.hist = 0
        s.signal = 0

        s.prev_close = NONE

        s.last_gap = k
        s.regime_reset = true
        price_valid = false

        # Conservar escalas históricas.
        # No calcular un retorno a través del hueco.

    ELSE:

        FOR i FROM 1 TO k:

            s.hist = EMA(s.hist, 0, ALPHA_H)

            s.signal = EMA(
                s.signal,
                s.hist,
                ALPHA_S
            )

            emit_empty(
                ts = s.prev_ts + i * TF_MS,
                state = s
            )

        s.last_gap = k

    s.prev_ts = bar.ts

    # -----------------------------------
    # 3. Primera barra o primera barra después de un hueco
    # -----------------------------------

    IF s.prev_close == NONE:

        price_valid = false

    # -----------------------------------
    # 4. Retorno
    # -----------------------------------

    IF price_valid:
        r = ln(bar.close / s.prev_close)
    ELSE:
        r = NONE

    # -----------------------------------
    # 5. Normalización anterior
    # -----------------------------------

    IF price_valid:
        zr = normalize(r, s.ms_r)
    ELSE:
        zr = NONE

    side_valid = bar.side_valid

    IF side_valid:

        zf = normalize(
            bar.delta,
            s.ms_d
        )

    ELSE:

        zf = NONE

    # -----------------------------------
    # 6. Beta y residuo
    # -----------------------------------

    s.beta = calculate_beta(s)
    beta_ready = s.n_pair >= BETA_MIN_OBS

    IF price_valid AND side_valid:
        residual = zr - s.beta * zf
    ELSE:
        residual = NONE

    # -----------------------------------
    # 7. Actualizar estadísticas
    # -----------------------------------

    IF price_valid:
        s.n_price += 1
        alpha_p = alpha_scale(s.n_price)
        s.ms_r = EMA(s.ms_r, r * r, alpha_p)

    IF side_valid:

        s.n_flow += 1

        alpha_f = alpha_scale(s.n_flow)

        s.ms_d = EMA(
            s.ms_d,
            bar.delta * bar.delta,
            alpha_f
        )

        # La regresión solo recibe pares del mismo intervalo observado.
        IF price_valid:
            s.n_pair += 1
            alpha_pair = alpha_scale(s.n_pair)
            s.cross_zfzr = EMA(s.cross_zfzr, zf * zr, alpha_pair)
            s.ms_zf = EMA(s.ms_zf, zf * zf, alpha_pair)

    # -----------------------------------
    # 8. Combinación de señales
    # -----------------------------------

    IF side_valid:

        IF price_valid:
            M = W_FLOW * zf + W_PRICE * zr
        ELSE:
            # El flujo de la barra actual sí es observable tras un hueco.
            M = zf

    ELSE:

        IF price_valid:
            M = zr
        ELSE:
            M = 0

    # -----------------------------------
    # 9. Histograma y señal
    # -----------------------------------

    s.hist = EMA(
        s.hist,
        M,
        ALPHA_H
    )

    s.signal = EMA(
        s.signal,
        s.hist,
        ALPHA_S
    )

    s.prev_close = bar.close

    # -----------------------------------
    # 10. Calentamiento
    # -----------------------------------

    price_ready = s.n_price >= N_SCALE
    ready = price_valid AND price_ready

    # Preparación de la observación actual, no solo del historial.

    flow_ready =
        side_valid
        AND
        s.n_flow >= N_SCALE
        AND s.n_pair >= N_SCALE
        AND s.n_pair >= BETA_MIN_OBS

    # -----------------------------------
    # 11. Absorción inferida
    # -----------------------------------

    absorbed = 0

    IF ready AND flow_ready AND beta_ready AND side_valid:

        IF abs(zf) > ABS_FLOW:

            IF residual * sign(zf) < -ABS_RES:

                absorbed = sign(zf)

    # -----------------------------------
    # 12. Punto de salida
    # -----------------------------------

    point = Point(

        ts = bar.ts,

        hist = s.hist,

        signal = s.signal,

        accel = s.hist - s.signal,

        zf = zf,

        zr = zr,

        residual = residual,

        beta = s.beta,

        beta_ready = beta_ready,

        absorbed = absorbed,

        price_valid = price_valid,

        flow_valid = side_valid,

        price_ready = price_ready,

        ready = ready,

        flow_ready = flow_ready,

        provisional = false,

        quality = bar.quality,

        notes = bar.notes
    )

    RETURN (s, point)
```

`ready` significa que esta barra contiene un retorno válido y la escala de
precio terminó su calentamiento. `price_ready` describe solo el estado de la
escala. `flow_ready` requiere lado válido en la barra actual y suficiente
historial de flujo y pares. No se deben mezclar estas disponibilidades.

# 7. Política de calidad

La calidad no debe ser solamente un aviso visual.

Las dimensiones de disponibilidad se informan por separado. Estas etiquetas
describen la observación actual:

```text
PRICE_ONLY:
    Precio válido y preparado en la observación actual.
    Flujo no confiable.

FLOW_VALID:
    Precio preparado y válido.
    Flujo válido y preparado.
    Datos utilizables.

FLOW_DEGRADED:
    Precio válido y preparado.
    Flujo parcialmente verificable.
    No utilizar para entrenar la regresión.

FLOW_ONLY:
    Precio no disponible en esta barra (inicio o hueco).
    Lado válido; el flujo puede actualizar su escala y H.
```

Reglas:

```text
IF side_unknown:
    no actualizar ms_d
    no actualizar cross_zfzr
    no actualizar ms_zf
    si price_valid, calcular H usando únicamente zr
    si no, usar M = 0
    marcar FLOW_DEGRADED

ELSE:
    calcular zf
    actualizar estadísticas de flujo
    calcular beta
    calcular residual
```

Los siguientes indicadores se conservan como diagnósticos:

- `sequence_gaps`.
- `duplicate_count`.
- `out_of_order_count`.
- `sequence_contiguous`.
- `quality_flags`.

No se debe interpretar automáticamente un hueco de IDs como una señal de mercado.

Una barra con datos de flujo incompletos no debe generar una marca de absorción.

# 8. Gestión de huecos temporales

Se diferencian dos situaciones.

## 8.1 Hueco corto

Si:

```text
0 < k <= MAX_GAP
```

Se materializan ventanas vacías:

```text
FOR each missing window:

    hist = EMA(hist, 0, ALPHA_H)

    signal = EMA(signal, hist, ALPHA_S)
```

Las escalas no cambian.

La barra que llega después del hueco establece un nuevo cierre de referencia:
no genera retorno ni par de regresión a través del hueco. Si su lado es válido,
sí actualiza la escala de flujo y alimenta H solo con `zf`; si el lado es
desconocido, `M = 0`. De esta forma no se empareja un retorno de varios
intervalos con el flujo de una sola barra.

## 8.2 Hueco largo

Si:

```text
k > MAX_GAP
```

Se ejecuta:

```text
hist = 0
signal = 0
prev_close = NONE
```

Se conservan:

```text
ms_r
ms_d
cross_zfzr
ms_zf
n_price
n_flow
n_pair
```

Justificación: el reinicio elimina continuidad de momentum, pero conserva las estadísticas de normalización de largo plazo.

El primer cierre posterior al hueco establece una nueva referencia y no produce
retorno ni par de regresión. El flujo válido de esa barra puede alimentar H de
forma independiente.

No se deben generar miles de puntos vacíos en un hueco largo. Se genera un evento de reset y un marcador de discontinuidad.

# 9. Estructura de almacenamiento

Cada serie tiene estado independiente:

```text
SeriesKey = (
    source,
    symbol,
    timeframe
)
```

```text
TYPE Series:

    base       : State

    finals     : ordered_map<ts, BarIn>

    after      : ordered_map<ts, State>

    points     : ordered_map<ts, Point>

    live       : ordered_map<ts, BarIn>

    live_ids   : bounded_set<EventId>

    version    : integer
```

`base` representa el estado inmediatamente anterior a la primera barra final retenida.

`after[ts]` representa el estado después de procesar la barra final de ese timestamp.

Las live nunca modifican `base`, `finals` ni `after`.

# 10. Ingestión de eventos finales

Los finales son la fuente autoritativa del indicador.

```text
FUNCTION al_final(S, bar):

    t = bar.ts

    # Duplicado o revisión antigua.
    IF t IN S.finals:

        old = S.finals[t]

        IF bar.revision <= old.revision:

            RETURN NO_CHANGE

    # Barra anterior al estado base.
    IF S.base.prev_ts != NONE
       AND t <= S.base.prev_ts:

        replay_from_barstore(S, t)

        RETURN

    # Insertar revisión nueva.
    S.finals[t] = bar

    REMOVE S.live[t]

    # Recalcular desde la posición afectada.
    recalcular(S, t)

    podar(S)

    # Commit durable.
    persistir_atomico(
        S,
        output_outbox
    )

    recalcular_cola(S)
```

Las revisiones se comparan por timestamp y revisión.

La última revisión final válida es la autoritativa.

# 11. Recalcular finales

```text
FUNCTION recalcular(S, desde):

    previous_ts = mayor_clave(S.finals < desde)

    IF previous_ts EXISTS:

        state = S.after[previous_ts]

    ELSE:

        state = S.base

    FOR ts IN ordered_keys(S.finals >= desde):

        bar = S.finals[ts]

        (state, point) = avanzar(
            state,
            bar
        )

        point.provisional = false

        S.after[ts] = state

        S.points[ts] = point

        enqueue_output(point)
```

Los puntos anteriores al timestamp afectado permanecen intactos.

Los puntos posteriores se reemplazan mediante upsert.

# 12. Ingestión de eventos live

Los eventos live son best effort y no forman parte del historial confirmado.

Su identidad:

```text
event_id =
    bar_key + ":live:" + n_trades + ":" + checksum
```

Reglas de orden:

```text
IF event_id IN S.live_ids:
    IGNORE

IF ts <= ultimo_final(S):
    IGNORE

IF n_trades < current_live.n_trades:
    IGNORE

IF n_trades == current_live.n_trades:

    IF checksum == current_live.checksum:
        IGNORE

    ELSE:
        # Solo aceptar último recibido si el orden
        # por serie está garantizado por Pulsar.
        # En ausencia de esa garantía:
        # marcar empate ambiguo y no afirmar frescura.
```

**Requisito de transporte:** los eventos de una misma serie deben conservar el orden de publicación mediante una clave de partición estable.

Si el transporte no garantiza ese orden, los snapshots con igual `n_trades` y distinto checksum no tienen una relación temporal demostrable. Deben tratarse como ambiguos, no ordenarse artificialmente.

```text
FUNCTION al_live(S, bar):

    IF bar.ts <= ultimo_final(S):
        RETURN

    current = S.live[bar.ts]

    IF current EXISTS:

        IF bar.n_trades < current.n_trades:
            RETURN

        IF bar.n_trades == current.n_trades:

            IF bar.checksum == current.checksum:
                RETURN

            IF NOT ordered_delivery_guaranteed:
                mark_ambiguous(bar)
                RETURN

    S.live[bar.ts] = bar

    recalcular_cola(S)
```

# 13. Reconstrucción de live

El cálculo live siempre parte del último estado final.

```text
FUNCTION recalcular_cola(S):

    IF S.finals NOT EMPTY:

        state = S.after[max_key(S.finals)]

        final_ts = max_key(S.finals)

    ELSE:

        state = S.base

        final_ts = NONE

    FOR ts IN ordered_keys(S.live):

        IF final_ts != NONE AND ts <= final_ts:
            CONTINUE

        (state, point) = avanzar(
            state,
            S.live[ts]
        )

        point.provisional = true

        enqueue_output(point)
```

El estado es local.

Nunca se persiste como estado confirmado.

Cuando llega una final, la live correspondiente se elimina y se recalcula la cola.

# 14. Poda y reconstrucción histórica

La reconstrucción exacta necesita conservar el estado anterior a las barras retenidas.

```text
FUNCTION podar(S):

    WHILE size(S.finals) > RETAIN:

        t = min_key(S.finals)

        S.base = S.after[t]

        REMOVE S.finals[t]

        REMOVE S.after[t]

        REMOVE S.points[t]

    REMOVE live timestamps <= ultimo_final(S)
```

## Revisiones antiguas

No es matemáticamente correcto afirmar que reconstruir las últimas RETAIN barras desde un estado cero produce exactamente el mismo resultado que reproducir toda la historia.

Las EMA y los momentos acumulados conservan memoria anterior.

Por tanto:

```text
FUNCTION replay_from_barstore(S, desde):

    checkpoint = checkpoint_previo(desde)

    IF checkpoint EXISTS:

        S = restore(checkpoint)

    ELSE:

        S = empty_series()

        bars = leer_historial_completo_desde_origen()

        IF bars no cubren el origen conocido:

            FAIL REBUILD_NOT_EXACT

    reproducir_barras_finales_en_orden(S)

    validar_estado_y_puntos(S)
```

Los checkpoints deben guardar:

- Estado matemático completo.
- Último timestamp confirmado.
- Última revisión por timestamp.
- Versión del algoritmo.
- Versión de parámetros.
- Identidad de la serie.

Si cambia la fórmula del indicador, los checkpoints de una versión anterior no se reutilizan sin migración o reconstrucción.

# 15. Persistencia y entrega

El productor del agregador garantiza entrega al menos una vez mediante su outbox y `event_id`.

El consumidor debe implementar idempotencia propia.

No se debe asumir exactamente una vez entre Pulsar y la base de datos.

Se recomienda una transacción local:

```text
BEGIN TRANSACTION

    persistir_estado_confirmado(S)

    persistir_revision_final(bar)

    guardar_punto_actualizado(point)

    guardar_eventos_pendientes(output_outbox)

COMMIT

ACK pulsar_message
```

El despacho de `output_outbox` se ejecuta después del commit.

Cada salida debe tener identidad idempotente:

```text
output_id =
    algorithm_version
    + series_key
    + timestamp
    + input_revision
    + provisional_status
```

La salida provisional puede reemplazarse por la definitiva.

Una nueva revisión final debe invalidar la salida anterior de ese timestamp y las salidas posteriores recalculadas.

El consumidor gráfico debe utilizar upsert por identidad lógica, no insertar barras duplicadas.

La hora de recepción se registra localmente. El timestamp del sobre representa la ventana de la barra, no la hora de emisión.

# 16. Modelo de salida

```text
TYPE Point:

    timestamp       : integer

    kind            : BAR | EMPTY | GAP_RESET

    hist            : optional real
    signal          : optional real
    accel           : optional real

    zf              : optional real
    zr              : optional real

    beta            : real
    beta_ready      : boolean
    residual        : optional real

    absorbed        : -1 | 0 | +1

    ready           : boolean
    price_valid     : boolean
    flow_valid      : boolean
    price_ready     : boolean
    flow_ready      : boolean

    provisional     : boolean

    quality         : set
    notes           : object
```

Anotaciones:

```text
notes = {

    vs_vwap: sign(close - vwap),

    vs_poc: sign(close - poc),

    efficiency: price_efficiency
}
```

La absorción se denomina explícitamente `absorbed_inferred`.

No es una prueba de presencia de liquidez pasiva.

# 17. Interpretación visual

## Histograma H

```text
H > 0: presión positiva
H < 0: presión negativa
H = 0: equilibrio
```

## Línea S

EMA de H.

## Aceleración

```text
accel = H - S
```

Es la distancia entre histograma y señal.

## Color

La intensidad debe medir el cambio de magnitud, no confundirlo con un cambio de signo.

```text
FUNCTION color(point, previous):

    IF NOT point.ready:
        RETURN GRAY

    IF point.hist == 0:
        RETURN GRAY

    IF previous DOES NOT EXIST:
        RETURN LIGHT_COLOR_BY_SIGN(point.hist)

    growing =
        abs(point.hist) > abs(previous.hist)

    IF point.hist > 0:

        IF growing:
            RETURN BRIGHT_GREEN

        RETURN LIGHT_GREEN

    ELSE:

        IF growing:
            RETURN BRIGHT_RED

        RETURN LIGHT_RED
```

Para evitar interpretar una inversión de signo como intensificación de presión, se añade:

```text
reversal =
    sign(point.hist) != sign(previous.hist)
```

El cambio de dirección se representa como una condición independiente.

# 18. Interpretación de divergencias

La absorción inferida se calcula cuando existe flujo válido:

```text
IF flow_ready:

    IF zf > ABS_FLOW AND residual < -ABS_RES:

        absorbed_inferred = +1

    ELSE IF zf < -ABS_FLOW AND residual > ABS_RES:

        absorbed_inferred = -1

    ELSE:

        absorbed_inferred = 0
```

Interpretación:

- `+1`: flujo comprador fuerte con respuesta del precio inferior a la esperada.
- `-1`: flujo vendedor fuerte con respuesta del precio superior a la esperada.
- `0`: no se cumple la condición.

No significa que el mercado haya confirmado absorción mediante el libro de órdenes.

# 19. Invariantes obligatorios

La implementación debe cumplir:

```text
I1:
Una barra final duplicada no modifica el estado.

I2:
Una revisión final inferior nunca reemplaza una superior.

I3:
Una barra live nunca modifica el estado confirmado.

I4:
El orden de llegada de finales no cambia el resultado
si se utilizan las mismas revisiones autoritativas.

I5:
Recalcular una serie desde su checkpoint válido
produce el mismo resultado que el cálculo incremental.

I6:
Una barra con lado desconocido no actualiza
estadísticas ni regresión del flujo.

I7:
El precio puede continuar generando señal
aunque el flujo sea incompleto.

I8:
Un hueco largo nunca genera un retorno
entre cierres separados por ese hueco.

I9:
H y S permanecen dentro de [-Z_CAP, +Z_CAP]
si parten de un estado válido.

I10:
Una live nunca aparece como definitiva.

I11:
Una revisión final recalcula todos los puntos posteriores
que dependan de ella.

I12:
Un replay sin checkpoint histórico suficiente
nunca se declara exacto.

I13:
Las emisiones pendientes sobreviven a reinicios.

I14:
Los mensajes repetidos por event_id son idempotentes.
```

# 20. Pruebas de referencia

| Prueba | Resultado esperado |
|---|---|
| Primera barra | Sin retorno, no ready |
| Calentamiento | No ready antes del mínimo |
| Flujo completo | Actualiza escala y regresión |
| Lado desconocido | Solo actualiza precio |
| Beta sin observaciones suficientes | Beta cero |
| Beta con denominador pequeño | Sin explosión numérica |
| Compra sostenida | H positivo |
| Venta sostenida | H negativo |
| Flujo comprador y precio débil | Residuo negativo |
| Cambio +1 a -1 de H | No confundir con crecimiento de magnitud |
| Hueco corto | Decaimiento de H y S |
| Hueco largo | Reset de continuidad |
| Revisión final | Recalcula sucesores |
| Live repetida | Ignorada |
| Live con menos trades | Ignorada |
| Live con empate ambiguo | No se inventa orden |
| Caída después del commit | Recuperación de outbox |
| Revisión anterior al checkpoint | Replay histórico |
| Estado corrupto | Rechazo y reconstrucción |

# 21. Validación predictiva

El indicador no se considera validado hasta realizar pruebas fuera de muestra.

Comparar:

```text
MODELO A:
    Precio solamente
    H = EMA(zr)

MODELO B:
    Flujo solamente
    H = EMA(zf)

MODELO C:
    Mezcla
    H = EMA(0.6*zf + 0.4*zr)

MODELO D:
    Mezcla con beta y residuo
```

Horizontes:

```text
h = {1, 3, 5, 15}
```

Métricas:

- Correlación Spearman.
- IC por horizonte.
- Estabilidad del IC por régimen.
- Tasa de acierto.
- Retorno neto.
- Drawdown.
- Rotación.
- Coste de transacción.
- Sensibilidad a parámetros.

La entrada debe realizarse después de la recepción efectiva de la barra, nunca antes de su disponibilidad real.

Separar temporalmente entrenamiento, validación y prueba.

Los intervalos de confianza deben considerar dependencia temporal mediante bootstrap por bloques.

No ajustar parámetros utilizando el periodo de prueba.

# 22. Decisiones de implementación

## Dashboard del feed compartido

El dashboard `bin/3d/hmm/hmm.py` consume `GET /bars` del feed compartido. Ese
endpoint entrega un snapshot acotado (576 Bars por defecto) y no expone si la
última Bar es provisional o final. El dashboard:

- valida Bar v4 y sus escalas enteras antes de convertirlas a `real`;
- recalcula el snapshot completo en cada actualización, por lo que una revisión
  sustituye naturalmente sus puntos posteriores;
- no conserva un estado durable ni afirma que el resultado sea idéntico a
  reproducir toda la historia: las estadísticas parten de la primera Bar
  disponible en el snapshot;
- no etiqueta la última Bar como final o provisional.

Para un consumidor confirmado y reconstruible a lo largo de toda la historia
siguen siendo necesarios el almacenamiento, los checkpoints y el outbox de las
secciones anteriores.

Orden de desarrollo:

1. Parser y validación estricta de Bar v4.
2. Modelo de estado y cálculo matemático.
3. Pruebas unitarias de `avanzar`.
4. Procesamiento incremental de finales.
5. Gestión de revisiones.
6. Reconstrucción y checkpoints.
7. Procesamiento live.
8. Persistencia transaccional y outbox.
9. Renderizado.
10. Backtest y calibración.

## Criterio de aceptación

La implementación se considera técnicamente terminada cuando:

- Consume Bar v4 sin modificar el agregador.
- No pierde revisiones finales.
- No contamina el estado final con snapshots live.
- Reconstruye exactamente desde checkpoints válidos.
- Mantiene idempotencia frente a duplicados.
- Gestiona datos incompletos sin presentar flujo falso.
- Supera las pruebas de invariantes.
- Puede recuperarse de una caída del consumidor.

La validación predictiva constituye una fase independiente: superar las pruebas técnicas no demuestra rentabilidad ni capacidad predictiva.

---

**Fin de especificación — HMM v2.0**
