# Merger

Consumes the MessagePack tick batches produced by `bin/ingestor`, deduplicates
them with Redis, and persists them in QuestDB.

## Run locally

Start Redis, Pulsar, and QuestDB:

```sh
docker compose -f infra/local/infra.yaml up -d
```

Then run the consumer from the repository root:

```sh
cp bin/merger/.env.example bin/merger/.env.dev
cargo run --manifest-path bin/merger/Cargo.toml
```

The service reads `.env.dev` from this directory when it exists. Process
environment variables take precedence.

## Topics and message format

The consumer uses a durable `Shared` subscription on the `public/default`
namespace and discovers every topic matching `ticks-*`. It starts at the
earliest position only when that durable subscription is first created;
subsequent starts continue from its saved cursor. `PULSAR_SUBSCRIPTION` must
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
3. Marks persisted identities in Redis with `REDIS_TTL_SECONDS`.
4. Acknowledges the Pulsar message.

On an error, the Pulsar message is negatively acknowledged and retried; after
`PULSAR_MAX_REDELIVER_COUNT` attempts it is routed to
`PULSAR_DEAD_LETTER_TOPIC`. The Redis keys are a bounded fast-path cache, not
the correctness boundary: the QuestDB table also has `DEDUP UPSERT KEYS
(time, source, symbol, id)`, covering crashes between database writes, Redis
updates, and Pulsar acknowledgements.

Monitor the dead-letter topic and alert on a non-zero backlog. Messages routed
there are not automatically replayed; inspect and correct the cause before
replaying them, and retain the DLQ long enough for investigation. A QuestDB
restore to an older snapshot while Redis retains newer deduplication keys can
cause replayed ticks to be skipped; after such a restore, clear the merger's
Redis deduplication keys (or use a fresh `REDIS_KEY_PREFIX`) before replaying.

Inspect the DLQ backlog with:

```sh
pulsar-admin topics stats persistent://public/default/merger-dead-letter
```

QuestDB's client-side store-and-forward queue is enabled with periodic disk
sync. Keep `QUESTDB_SF_DIR` on persistent storage. The QuestDB service in
`infra/local/infra.yaml` enables `cairo.commit.mode=adaptive`, which is required
for `request_durable_ack=local`. QuestDB data itself is persisted in the
`questdb-data` Docker volume.

## Configuration

| Variable | Default | Purpose |
| --- | --- | --- |
| `PULSAR_URL` | `pulsar://localhost:6650` | Pulsar broker address |
| `PULSAR_SUBSCRIPTION` | `tick-persistence` | Durable consumer subscription |
| `PULSAR_MAX_REDELIVER_COUNT` | `10` | Attempts before routing to the DLQ |
| `PULSAR_DEAD_LETTER_TOPIC` | `persistent://public/default/merger-dead-letter` | Poison-message topic |
| `REDIS_URL` | `redis://localhost:6379/0` | Redis connection |
| `REDIS_KEY_PREFIX` | `merger:tick:v2` | Prefix for hashed trade identities |
| `REDIS_TTL_SECONDS` | `2592000` | Redis dedup-cache lifetime |
| `QUESTDB_CONNECT` | `ws::addr=localhost:9000` | QuestDB QWP connection string; may include authentication/TLS options |
| `QUESTDB_SF_DIR` | `./data/questdb-sf` | Persistent client store-and-forward directory, relative to `bin/merger` |

The merger creates the `ticks` table at startup using
[`infra/sql/questdb_ticks.sql`](../../infra/sql/questdb_ticks.sql). QuestDB's
`TIMESTAMP` stores epoch microseconds; the table also keeps scaled integer
price/quantity and the original `is_buyer_maker` byte value.

The service manages QuestDB's `sf_dir`, `sf_durability`,
`request_durable_ack`, and sender-pool options itself; do not set those in
`QUESTDB_CONNECT`.
