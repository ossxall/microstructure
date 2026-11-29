# Ingestor

Connects to a market-data WebSocket, normalizes trades to `Tick`, batches them,
and publishes each symbol's batch to Apache Pulsar.

Runtime configuration is selected by `APP_ENV`: `dev` loads
`bin/ingestor/config.dev.yaml`, and `prod` loads
`bin/ingestor/config.prod.yaml`. It defaults to `dev` when unset:

```sh
cargo run --manifest-path bin/ingestor/Cargo.toml
```

Set `INGESTOR_CONFIG_PATH` to load a YAML file from another location. This takes
precedence over `APP_ENV` and is intended for mounted Kubernetes ConfigMaps:

```sh
INGESTOR_CONFIG_PATH=/etc/ingestor/config.yaml \
  cargo run --manifest-path bin/ingestor/Cargo.toml
```

Set `APP_ENV=prod` to run the production config locally. `INGESTOR_HEALTH_PORT`
overrides the endpoint server port while preserving the bind IP from the YAML;
it defaults to the configured port:

```sh
INGESTOR_HEALTH_PORT=9090 cargo run --manifest-path bin/ingestor/Cargo.toml
```

Keep `infra.yaml` separate. Start its dependencies independently from the
repository root before running the ingestor:

```sh
docker compose -f infra.yaml up -d
cargo run --manifest-path bin/ingestor/Cargo.toml
```

The dev Compose service also expects this infrastructure to be running. It uses
host networking to reach the broker published by `infra.yaml`. Avoid running
the Compose `ingestor` service at the same time as `cargo run`; both use the
same `INGESTOR_HEALTH_PORT` by default.

Edit the selected YAML fields `environment`, `source`, `symbols`, `pulsar_url`,
and `health_addr` directly. `symbols` is a YAML list, not a comma-separated
string. The dev file uses the local Pulsar broker; the prod file has an example
broker hostname that must be replaced.

## Kubernetes: distinct configuration per replica

`infra/k8s/base` contains a separate `Deployment` for each ingestor:
`ingestor-0` and `ingestor-1`. The `infra/k8s/dev` and `infra/k8s/prod`
overlays provide a distinct config file and generated ConfigMap for each
Deployment. This lets you remove an ingestor independently:

```sh
kubectl delete deployment ingestor-1 -n default
```

The dev overlay also includes `infra.yaml`, which deploys Redis, QuestDB, Oxia,
BookKeeper, and Pulsar, then initializes Pulsar's `public/default` namespace.
Choose an environment and apply:

```sh
kubectl apply -k infra/k8s/dev
# or
kubectl apply -k infra/k8s/prod
```

For the local Minikube development loop, run `./dev.sh`. It starts Minikube if
needed, builds the ingestor image with the host Docker daemon, loads it into
Minikube's containerd runtime, and watches/deploys the dev Kustomize manifests
with Skaffold.

Both overlays deploy to Kubernetes' `default` namespace. Dev and prod resources
therefore share a namespace when applied to the same cluster.

Dev ingestors connect to the in-cluster Pulsar service at `pulsar:6650`.
Kustomize generates a versioned ConfigMap for each ingestor, so applying after
editing its config triggers a rollout of only that Deployment. Both overlays
include both ingestors; applying an overlay again will recreate a Deployment
that was manually deleted. When migrating an existing cluster from the former
StatefulSet, remove it once before applying the new manifests:

```sh
kubectl delete statefulset/ingestor service/ingestor-headless -n default \
  --ignore-not-found
```

The dev overlay stores Oxia under `/data` and uses the versioned claims
`oxia-data-v2` and `bookkeeper-data-v2`. When upgrading an earlier local
deployment, the old claims are left untouched so their data is not deleted.

The manifest sets a 40-second termination grace period so Kubernetes allows the
ingestor's 30-second SIGTERM drain to finish. `/livez` is used for liveness and
`/readyz` for readiness; readiness remains false until both the source
subscription and Pulsar producers are ready.

`source` supports `binance` and `dydx`. Production configuration must use a
`pulsar+ssl://` endpoint. The broker must allow this service to connect without
credentials. Each symbol is published to its own topic:

```text
persistent://public/default/ticks-{source}-{symbol}
```

The URI follows Pulsar's `persistent://<tenant>/<namespace>/<topic-name>`
format. In this project, the tenant is `public`, the namespace is `default`,
and the topic name is `ticks-{source}-{symbol}`.

For example, with `source: binance` and `symbols: [BTCUSDT, ADAUSDT]`, the
ingestor publishes to:

```text
persistent://public/default/ticks-binance-BTCUSDT
persistent://public/default/ticks-binance-ADAUSDT
```

With `source: dydx` and the symbol `BTC-USD`, the topic URI is:

```text
persistent://public/default/ticks-dydx-BTC-USD
```

The topic URI identifies where messages are published. It is not the broker
connection address, which is set in `pulsar_url` (for example,
`pulsar://localhost:6650`).

## Docker Compose deployment

The root `compose.yaml` selects `compose.dev.yaml` or `compose.prod.yaml` from
`APP_ENV` (defaults to `dev`). `infra.yaml` remains a separate Compose project.

For development, start `infra.yaml` separately, then run one ingestor replica
using `bin/ingestor/config.dev.yaml`:

```sh
docker compose -f infra.yaml up -d
APP_ENV=dev INGESTOR_HEALTH_PORT=8081 docker compose up -d --build
```

The development ingestor uses host networking because the local Pulsar broker
advertises `localhost`. This mode is intended for Linux development hosts.

Production runs two ingestor replicas using `bin/ingestor/config.prod.yaml`:

```sh
# Edit config.prod.yaml, including the real pulsar_url.
APP_ENV=prod INGESTOR_HEALTH_PORT=8081 docker compose up -d --build
```

The production config is mounted read-only at the compile-time manifest path
used by `Config::from_file()`. Keep `health_addr` bound to `0.0.0.0` for the
container health check; the YAML port is just the default. The health endpoint
is exposed only to the Compose network, not published on the host. Pulsar is
external to the production Compose file, so its address must be reachable from
the container; `localhost` refers to the ingestor container itself. Compose
allows 40 seconds for graceful shutdown/drain.

Set `INGESTOR_HEALTH_PORT` to change the listening port in either mode; Compose
uses the same value for its health check and, in production, the exposed
container port.

Messages use MessagePack and contain a batch with the `Tick` fields in this
order: `source`, `symbol`, `id`, `time`, `price`, `qty`, `is_buyer_maker`.
Price and quantity are integer values scaled by `10^8`.

## Production operation

- Set `environment: production` and `pulsar_url: pulsar+ssl://...` in
  `config.prod.yaml`. This service does not configure broker credentials.
- `symbols` must contain 1–1024 unique symbols. Binance symbols use uppercase
  ASCII letters and digits; dYdX symbols may also contain single hyphens.
  Binance subscriptions are sent in one request; dYdX subscriptions are paced
  to avoid flooding the endpoint.
- The ingestor verifies subscription acknowledgements, applies a 10-second
  connection timeout, sends WebSocket heartbeats, and reconnects with capped
  exponential backoff. Pulsar startup and transient publish failures are also
  retried.
- In-memory buffering is bounded to 50,000 ticks and 8 batches (up to 10,000
  ticks each), plus one active batch and the batch currently being published.
  On SIGTERM or Ctrl-C, source reading stops, queued ticks are batched, and the
  writer drains for up to 30 seconds.
- `/livez` and `/readyz` are served on `health_addr` from the selected config
  (`0.0.0.0:8081` in production, loopback in development). Readiness requires an
  acknowledged source subscription and configured Pulsar producers with no
  outstanding publish error. Keep this unauthenticated endpoint on the private
  workload network.
- Two identical replicas intentionally publish duplicate ticks. The merger's
  Redis fast-path and QuestDB UPSERT key deduplicate the same
  `(time, source, symbol, id)` identity. This roughly doubles Pulsar ingress and
  merger work, so size those services for both replicas.

The feed is live-only: if **both** replicas miss the same interval, or a shared
dependency (exchange, network path, or Pulsar) is unavailable long enough to
exhaust the in-memory buffers, the ingestor cannot backfill the missing trades.
Use rolling deployments that keep at least one replica connected, and alert on
replica count, subscription failures, reconnects, and sustained Pulsar retries.
