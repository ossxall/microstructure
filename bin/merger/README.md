# Merger

Consumes the MessagePack tick batches produced by `bin/ingestor`, deduplicates
them with Redis, and persists them in QuestDB.

## Run locally

Start Redis, Pulsar, and QuestDB:

```sh
docker compose -f infra/local/infra.yaml up -d
```

Run the consumer from the repository root:

```sh
cargo run --manifest-path bin/merger/Cargo.toml
```

Development uses `bin/merger/config.dev.yaml`. To load another file, set
`MERGER_CONFIG_PATH` to its path. Kubernetes sets this to the mounted
production `config.yaml`.

## Topics and message format

The consumer uses a durable `Shared` subscription on the `public/default`
namespace and discovers every topic matching `ticks-*`. It starts at the
earliest position only when that durable subscription is first created;
subsequent starts continue from its saved cursor. `pulsar_subscription` must
remain stable between restarts to keep the broker cursor.

Pulsar does not retain messages on topics with no subscriptions by default.
Therefore, a new subscription cannot recover messages that Pulsar has already
deleted. Configure namespace retention before starting ingestors so messages
published before the merger subscribes—including messages on newly discovered
topics—remain available during the discovery interval. The dev infrastructure
sets retention to 24 hours or 10 GiB per topic, whichever limit is reached
first; adjust both limits to match the expected outage window and traffic. For
an external/prod Pulsar namespace, configure and verify retention separately:

```sh
pulsar-admin namespaces set-retention public/default --time 24h --size 10G
pulsar-admin namespaces get-retention public/default
```

The namespace is rescanned every 30 seconds so topics created while the merger
is running are added too. Retention is a bounded buffer, not a substitute for
source backfill or indefinite message storage.

Messages use the same MessagePack envelope as the ingestor:

```text
{ ticks: [{ source, symbol, id, time, price, qty, is_buyer_maker, time_us }] }
```

`time` is the legacy epoch-millisecond field. `time_us` is the canonical epoch
timestamp in microseconds; older batches without `time_us` are read as
`time * 1,000`. Binance timestamps are exact multiples of 1,000 microseconds;
dYdX timestamps retain submillisecond precision to QuestDB's microsecond
resolution. The merger writes that timestamp directly to QuestDB. `price` and
`qty` remain integer values scaled by `10^8` and are stored unchanged as LONG
columns.

For a rolling upgrade, deploy the updated merger everywhere before updating
ingestors: the new merger accepts old batches without `time_us`, but old merger
versions cannot decode the extended MessagePack tuple.

During the dYdX producer rollout, old and new replicas can briefly publish the
same trade ID with different timestamp precision. Since QuestDB's UPSERT key
includes the timestamp, both versions can be stored as separate rows. To avoid
that one-time transition duplicate, stop the old dYdX producers before starting
the new ones; this creates a short live-feed gap because the source cannot
backfill missed trades.

## Delivery and deduplication

For each batch the merger:

1. Checks tick identities in Redis.
2. Writes new ticks to QuestDB and waits for a local-durable acknowledgement.
3. Marks persisted identities in Redis with `redis_ttl_seconds`.
4. Acknowledges the Pulsar message.

On an error, the Pulsar message is negatively acknowledged and retried; after
`pulsar_max_redeliver_count` attempts it is routed to
`pulsar_dead_letter_topic`. The Redis keys are a bounded fast-path cache, not
the correctness boundary: the QuestDB table also has `DEDUP UPSERT KEYS
(time, source, symbol, id)`, covering crashes between database writes, Redis
updates, and Pulsar acknowledgements.

Monitor the dead-letter topic and alert on a non-zero backlog. Messages routed
there are not automatically replayed; inspect and correct the cause before
replaying them, and retain the DLQ long enough for investigation. A QuestDB
restore to an older snapshot while Redis retains newer deduplication keys can
cause replayed ticks to be skipped; after such a restore, clear the merger's
Redis deduplication keys (or use a fresh `redis_key_prefix`) before replaying.

Inspect the DLQ backlog with:

```sh
pulsar-admin topics stats persistent://public/default/merger-dead-letter
```

QuestDB's client-side store-and-forward queue is enabled with periodic disk
sync. Keep `questdb_sf_dir` on persistent storage. The QuestDB service in
`infra/local/infra.yaml` enables `cairo.commit.mode=adaptive`, which is required
for `request_durable_ack=local`. QuestDB data itself is persisted in the
`questdb-data` Docker volume.

## Configuration

The service reads one YAML file. The development defaults are in
`bin/merger/config.dev.yaml`; the production example is
`infra/k8s/prod/merger-config.example.yaml`.

| YAML key | Development value | Purpose |
| --- | --- | --- |
| `pulsar_url` | `pulsar://localhost:6650` | Pulsar broker address |
| `pulsar_subscription` | `tick-persistence` | Durable consumer subscription |
| `pulsar_max_redeliver_count` | `10` | Attempts before routing to the DLQ |
| `pulsar_dead_letter_topic` | `persistent://public/default/merger-dead-letter` | Poison-message topic |
| `redis_url` | `redis://localhost:6379/0` | Redis connection |
| `redis_key_prefix` | `merger:tick:v1` | Prefix for hashed trade identities |
| `redis_ttl_seconds` | `2592000` | Redis dedup-cache lifetime |
| `questdb_connect` | `ws::addr=localhost:9000` | QuestDB QWP connection string; may include authentication/TLS options |
| `questdb_sf_dir` | `./data/questdb-sf` | Persistent client store-and-forward directory, relative to `bin/merger` |
| `health_addr` | `127.0.0.1:8082` | HTTP health endpoint bind address |
| `log_level` | `info` | Tracing filter |

The merger creates the `ticks` table at startup using
[`infra/sql/questdb_ticks.sql`](../../infra/sql/questdb_ticks.sql). QuestDB's
`TIMESTAMP` stores epoch microseconds; the table also keeps scaled integer
price/quantity and the original `is_buyer_maker` byte value.

The service manages QuestDB's `sf_dir`, `sf_durability`,
`request_durable_ack`, and sender-pool options itself; do not set those in
`questdb_connect`.

## Production on Kubernetes

The production Kustomize overlay deploys the merger as a two-replica
`StatefulSet`. Each replica has its own persistent volume for QuestDB's
store-and-forward queue; the replicas share the durable Pulsar subscription.
The overlay assumes a default `StorageClass` that supports `ReadWriteOnce`
volumes and uses 20 GiB per replica. Adjust the claim size and resource requests
to your measured traffic and outage window.

Build and publish the versioned image to the registry configured in
`infra/k8s/prod/kustomization.yaml`:

```sh
docker build -f bin/merger/Dockerfile \
  -t registry.example.com/microstructure/merger:0.1.0 .
docker push registry.example.com/microstructure/merger:0.1.0
```

Kubernetes mounts the complete production YAML from a Secret at
`/etc/merger/config.yaml`; the manifest points `MERGER_CONFIG_PATH` there.
Create the Secret from a protected copy of the example, filling in the real
service addresses and credentials. Do not commit the populated file:

```sh
cp infra/k8s/prod/merger-config.example.yaml /secure/path/config.yaml
chmod 600 /secure/path/config.yaml
kubectl -n default create secret generic merger-config \
  --from-file=config.yaml=/secure/path/config.yaml
```

URL-encode special characters in Redis credentials.

The Redis client is built with Rustls support for `rediss://`. Use TLS for
QuestDB with `wss::`; both clients validate certificates against the container
CA bundle. The merger currently has no Pulsar token-auth configuration; the
example Pulsar endpoint uses TLS without client credentials. Do not expose
Pulsar, Redis, or QuestDB publicly.

For the Kubernetes development stack, `infra/k8s/dev/kustomization.yaml`
generates a ConfigMap from `infra/k8s/dev/merger-config.yaml` and mounts it as
`/etc/merger/config.yaml`. Run `skaffold dev` to build/load the merger image and
deploy it with the development Redis, Pulsar, and QuestDB services. The dev
overlay uses its own Pulsar subscription, dead-letter topic, and Redis key
prefix so it does not consume or deduplicate the production stream.

Configure and verify Pulsar retention for `public/default` before starting the
ingestors, and create/monitor the dead-letter topic according to your broker's
policy. Apply and check the rollout:

```sh
kubectl apply -k infra/k8s/prod
kubectl -n default rollout status statefulset/merger
kubectl -n default get pods,pvc -l app=merger
```

Keep `pulsar_subscription` stable across releases. `/livez` and `/readyz` health
probes listen on `health_addr` (production default `0.0.0.0:8081`); readiness turns
on after the initial QuestDB, Redis, and Pulsar setup succeeds. Monitor merger
logs, Pulsar consumer/DLQ backlog, Redis, QuestDB, and each replica's PVC
capacity. The `registry.example.com` and `*.example.net` values are deployment
placeholders and must be replaced with your actual registry and service
addresses before production use.
