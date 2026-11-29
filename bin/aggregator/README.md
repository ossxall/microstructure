# Aggregator

Each aggregator instance owns exactly one `(source, symbol, timeframe)` series.
It reads matching rows from the shared `ticks` table in QuestDB, stores finalized
bars in a series-specific append-only BarStore, and publishes events to that
series' Pulsar topic. Source and symbol are required; the code default timeframe
is `1m`, while the sample `config.dev.yaml` configures `5m`. Supported timeframes
are `1m`, `5m`, `15m`, `30m`, `1h`, `4h`, and `1d`.
While a timeframe window is open, it also publishes a complete live snapshot
once per `live_poll_interval_ms` when the bar has changed. The default interval
is one second.

## Run

Start QuestDB and Pulsar, then configure and run the service:

```sh
cargo run --manifest-path bin/aggregator/Cargo.toml
```

The process reads `bin/aggregator/config.dev.yaml` by default. Set
`AGGREGATOR_CONFIG_PATH` to use another YAML file; runtime settings are read
from that file, not from environment variables. The shared `ticks` table must
be populated by the merger. Set `source`, `symbol`, and `timeframe` in each
worker's YAML. Source/symbol values must be valid topic segments (ASCII letters,
digits, `-` or `_`). The `1m` timeframe uses `bar_events` and `aggregator_state`;
other timeframes use suffixed tables, such as `bar_events_5m` and
`aggregator_state_5m`. Cursor and pending-event operations are filtered to the
worker's series. Finalized Bars are stored outside QuestDB under a
source/symbol/timeframe-specific BarStore directory.

## Processing and delivery

- Windows use UTC epoch boundaries for the configured timeframe and the
  half-open range `[start, end)`. A bar timestamp is the beginning of its
  timeframe window.
- The bar and event envelope include `timeframe`. Pulsar topics are named
  `persistent://public/default/bars-{source}-{symbol}-{timeframe}`; for example,
  `bars-binance-BTCUSDT-1m`.
- A bar is created for the configured `(source, symbol)` when its window has at
  least one tick. Empty windows do not produce bars.
- The Bar JSON schema is documented in `logic.md`. Ordered `raw_ticks` retain
  every field available in the QuestDB tick row plus `time_us`, so consumers can
  independently verify the checksum.
- Pulsar events wrap the bar in `data`; `event_id` is an envelope field, not a
  bar field. Consumers should deduplicate by that stable ID.
- Live events use the same complete `Bar` schema and topic as finalized events.
  The event envelope adds `is_final: false` for live snapshots and
  `is_final: true` for finalized bars. A live event ID is derived from the
  `bar_key`, trade count, and checksum; finalized events retain the
  `{bar_key}:r{revision}` ID. Live snapshots are published directly to Pulsar,
  not written to the finalized BarStore or durable outbox. They are therefore
  best effort; the next poll recomputes the latest snapshot after a restart.
  Subscribers using `InitialPosition::Latest` receive snapshots published after
  subscription, not a previously emitted live snapshot.
- The live poll re-reads the active window and emits only when the serialized
  `Bar` changes. Since each event contains all `raw_ticks`, frequent snapshots
  can generate substantial query, network, and broker traffic.
- The append-only rkyv BarStore is the only source used to persist finalized
  Bar data going forward. Each record is CRC-checked, 16-byte aligned, and
  stored in segmented files; `index.json` is atomically checkpointed and any
  uncheckpointed tail is scanned on startup. Revisions are compared against
  this store, and replacements append a new record rather than changing mapped
  bytes.
- Before publishing a finalized event, the aggregator writes a compact durable
  outbox row to QuestDB. New rows contain delivery metadata only; their `payload`
  column is empty, and the event JSON is reconstructed from the matching local
  BarStore record when dispatched. The Bar record is durably written first, so a
  restart can recover a pending event. Older pending rows are also reconstructed
  from BarStore without reading their legacy payload; acknowledging the row
  clears that payload.
  During migration from the previous shared-timeframe layout, the old store is
  opened read-only to recover pending events and prior revisions; the server
  merges those historical bars with the new per-series store.
  Existing published legacy rows and old `bars_*` tables are not automatically
  deleted. Event delivery is **at least once**; consumers should deduplicate
  using `event_id`.
- Each timeframe has a separate outbox/state table and ID registry. Cursor keys,
  store-and-forward directories, and local BarStores are scoped to the full
  `(source, symbol, timeframe)` owner. The timeframe-wide ID registry uses an OS
  file lock when allocating IDs so distinct workers keep globally unique,
  stable source/symbol IDs.
- The BarStore uses an in-memory sorted index with `write`, `upsert`, `read`,
  `read_last_n`, and a validated zero-copy archived view.
  Records are CRC-checked, 16-byte aligned, and held in segmented files;
  `index.json` is atomically checkpointed and any uncheckpointed tail is scanned
  on startup. `/server` opens the same per-series directories read-only and
  refreshes the append tail for history requests; it does not fall back to
  QuestDB. Set `bar_store_dir` in this config and `AGGREGATOR_BAR_STORE_DIR` in
  the server to the same path, and keep it on persistent storage.
- Bar identity in the local store is `(source, symbol, timeframe, timestamp)`.
  If a late tick falls within the rescan window, the aggregator recomputes the
  affected bar, increments its revision, appends the updated record, and emits
  a new event.
- The timeframe-specific state table stores the next window per source/symbol,
  so empty windows and catch-up after downtime do not lose the processing cursor.
- Run one active aggregator per `(source, symbol, timeframe)` tuple. Distinct
  tuples—including tuples with the same timeframe—can run concurrently. Do not
  scale a single Deployment above one replica: Kubernetes uses `Recreate` so an
  old and new pod never write the same series store simultaneously.

QuestDB and Pulsar do not share a transaction. The outbox closes the crash gap
between local Bar persistence and publishing, but a crash after Pulsar accepts
an event and before QuestDB records it as published can cause a duplicate event.
The local BarStore must remain available while events are pending. Use the
deterministic `event_id` for consumer-side idempotency.

## Metric conventions and source limitations

`price` and `qty` remain integers scaled by `10^8`; notional is their integer
product. `is_buyer_maker=0` contributes to buy flow and `=1` to sell flow;
other values remain in `raw_ticks` and contribute to total flow, but are
excluded from side-specific totals. Price changes and their moments/histogram
are integer price changes, not percentage returns. Inter-arrival times are
represented in microseconds. Binance provides millisecond event timestamps,
which are stored as exact multiples of 1,000 microseconds. dYdX timestamps are
preserved to microsecond precision in QuestDB (sub-microsecond nanoseconds are
truncated); same-microsecond trades can therefore have zero inter-arrival.

Ingestion accepts only positive price/quantity values that can be represented
exactly at the fixed `10^8` scale. Decimal input with more than eight fractional
places is accepted only when the extra places are zero; values that would need
rounding are logged and ignored. The merger and aggregator validate positive
price and quantity again. Existing invalid rows in QuestDB make bar generation
fail explicitly instead of silently affecting OHLC or volume.

The footprint uses observed price levels, a 70% volume value area, and a 3:1
buy/sell imbalance threshold. The value-area target uses known-side quantity;
unknown-side ticks remain in total flow but do not affect the footprint volume
target. The histogram fields have 16 equal-width bins;
each histogram also includes its minimum and maximum so its bins can be
interpreted. See `logic.md` for formulas, flag assignments, and the exact
checksum byte encoding.

`realized_variance` and `bipower_variation` currently aggregate absolute price
changes, not returns, and the latter omits the conventional `π/2` factor. The
absorption, exhaustion, and unfinished-auction fields are implementation
heuristics, not independently validated market signals. See `logic.md` before
using these fields as standardized financial measures.

In schema version 4, every signed or unsigned 64-bit and 128-bit integer is
serialized as an exact base-10 JSON string (including histogram arrays). This
avoids precision loss in JavaScript and other binary64-based consumers.
Version 4 also adds the bar timeframe, includes it in bar identity, and defines
`active_seconds` as distinct UTC seconds with ticks. Consumers should inspect
`schema_version`.
Previously persisted version-3 bars remain unchanged until their windows are
reprocessed or explicitly rebuilt, so history can contain both versions during
migration.

Some integrity inputs are not present in the current `ticks` schema: receive
timestamps, original arrival order, pre-ingestion duplicate counts, expected
sequence counts, and rejected/dropped tick counts. Their corresponding
unavailable fields are zero, and the `coverage_flags`/`quality_flags` bits
identify the missing coverage. `duplicate_count` counts repeated IDs present
in the bar (numeric IDs by value, non-numeric IDs by exact text), while
`out_of_order_count` counts numeric ID regressions in event-time order; neither
recovers original arrival order. Numeric trade IDs are used for ordering and
gap checks; non-numeric IDs are preserved verbatim in both the identity section
and `raw_ticks`.

Serialized Pulsar payload sizes depend on the number of raw ticks retained in a
bar. The development broker in `infra/local/infra.yaml` allows messages up to
64 MiB via `maxMessageSize`, and BookKeeper accepts the corresponding frame
size. External deployments must raise both limits above the largest encoded bar
event. Set the aggregator log filter to `debug` to record each encoded event's
byte size.

Because the source table has no receive timestamp, `reprocess_minutes` is the
late-tick correction horizon, not a proof that arbitrarily late arrivals have
been observed. The horizon is rounded back to timeframe boundaries and scans
whole bars, so at least the latest closed bar is rescanned. For example, a
5-minute horizon on a `1d` worker still rescans the previous daily bar. Ticks
remain in QuestDB; increase this window or rebuild affected bars from the raw
table if data can arrive later than the configured horizon.

The source/symbol numeric IDs are allocated in a persistent registry shared by
workers of the same timeframe and derived from `id_registry_path`. Keep the
shared data volume persistent; do not run two active instances for the same tuple.

## Configuration

| YAML key | Default | Purpose |
| --- | --- | --- |
| `pulsar_url` | `pulsar://localhost:6650` | Pulsar broker |
| `pulsar_namespace` | `persistent://public/default` | Namespace prefix for per-source/symbol/timeframe bar topics |
| `source` | required | Source this worker owns, e.g. `binance` |
| `symbol` | required | Symbol this worker owns, e.g. `BTCUSDT` |
| `timeframe` | `1m` | Timeframe this worker owns |
| `questdb_connect` | `ws::addr=localhost:9000` | QuestDB QWP connection |
| `questdb_sf_dir` | `./data/questdb-sf` | Base for the persistent, per-series QuestDB client store-and-forward directory |
| `bar_store_dir` | `./data/bars` | Base for the append-only BarStore at `<timeframe-root>/<source>/<symbol>` |
| `bar_store_segment_bytes` | `268435456` | Target maximum segment size; an individual Bar can be up to 64 MiB |
| `questdb_max_buf_size_bytes` | `134217728` | Maximum encoded QuestDB client buffer size; must be at least 32 MiB and no smaller than the segment size |
| `questdb_sf_max_segment_bytes` | `134217728` | QuestDB store-and-forward segment size; must be at least 32 MiB |
| `poll_interval_seconds` | `60` | Aggregator polling cadence |
| `live_poll_interval_ms` | `1000` | Live bar snapshot cadence in milliseconds; must be greater than zero |
| `allowed_lateness_seconds` | `5` | Delay after timeframe close before first calculation |
| `reprocess_minutes` | `5` | Late-tick horizon in minutes, rounded back to complete timeframe bars (at least one closed bar) |
| `id_registry_path` | `./data/ids.json` | Base filename for the persistent source/symbol ID registry (shared per timeframe) |

Set the server's `PULSAR_NAMESPACE` to the same value as `pulsar_namespace` when
overriding the default namespace.

## Kubernetes

Build from the repository root with
`docker build -f bin/aggregator/Dockerfile -t microstructure/aggregator:latest .`.
The `infra/k8s/dev` overlay includes workers for Binance BTCUSDT and dYdX
BTC-USD. The production overlay includes the configured Binance symbols and dYdX
BTC-USD, all at `1m`; copy a worker manifest and its corresponding YAML config
for both overlays, register the ConfigMap generators in each overlay, and add
the manifest to `infra/k8s/base/aggregators/kustomization.yaml`.

Apply an overlay with `kubectl apply -k infra/k8s/dev` or
`kubectl apply -k infra/k8s/prod`. Each worker mounts the same `aggregator-data`
PVC but writes only beneath its unique series directory. The PVC requests
`ReadWriteMany`; the cluster must provide an RWX-capable filesystem with POSIX
advisory file-lock support. Mount that same volume at `/data` in the history
server so it can discover all series stores. Each overlay generates a
worker-specific ConfigMap from its `aggregator-*.yaml` file and mounts it at
`/etc/aggregator/config.yaml`; Kubernetes does not use the local
`config.dev.yaml`. Production endpoint values in the worker YAML files under
`infra/k8s/prod/` are examples and must be replaced for the target cluster.
