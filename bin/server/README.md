# Server

`POST /api/market/get-history` serves finalized Bars from the aggregator's
append-only Bar store. It refreshes the read-only index before reading and
returns history in ascending timestamp order. The local Bar store is the only
history source; the endpoint does not query QuestDB for Bars absent from it.

By default, the server resolves the store under
`bin/aggregator/data/bars` and opens timeframe-specific directories such as
`bars-5m`, then discovers the requested source/symbol store beneath that root.
The aggregator layout is `<timeframe-root>/<source>/<symbol>`. If
`AGGREGATOR_BAR_STORE_DIR` is set, configure the same path for both the
aggregator and server. Relative paths are resolved from the aggregator's
directory. `AGGREGATOR_BAR_SEGMENT_BYTES` should also match the aggregator
setting. In Kubernetes, mount the shared RWX data volume at the same `/data`
path in both workloads.

Run with:

```sh
cargo run --manifest-path bin/server/Cargo.toml
```

## Kubernetes

Build the container from the repository root with
`docker build -f bin/server/Dockerfile -t microstructure/server:latest .`.
The Kustomize base deploys a ClusterIP Service on port `3001` and a server
Deployment. Both the dev and prod overlays mount the `aggregator-data` RWX
volume read-only at `/data`, shared with the aggregator workers.

Apply an overlay with `kubectl apply -k infra/k8s/dev` or
`kubectl apply -k infra/k8s/prod`. Dev connects to the in-cluster QuestDB and
Pulsar services. Production uses example external QuestDB and Pulsar addresses
in `infra/k8s/prod/kustomization.yaml`; replace those and the server image
registry/tag with values for the target cluster before deploying.
