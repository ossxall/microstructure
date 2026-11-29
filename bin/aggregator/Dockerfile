FROM rust:1.100.0-bookworm@sha256:75d26c23c24cc6ea1cdabf0714a6bff8fd7bf3248716043fd7ae86dac7f41b94 AS builder

RUN apt-get update \
    && apt-get install --no-install-recommends -y protobuf-compiler \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY bin/aggregator/Cargo.toml bin/aggregator/Cargo.lock /app/bin/aggregator/
COPY bin/aggregator/src /app/bin/aggregator/src
COPY infra/sql/questdb_aggregator.sql /app/infra/sql/questdb_aggregator.sql

RUN cargo build --release --locked --manifest-path /app/bin/aggregator/Cargo.toml

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e AS runtime

RUN apt-get update \
    && apt-get install --no-install-recommends -y ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 aggregator \
    && useradd --system --uid 10001 --gid aggregator --no-create-home aggregator

WORKDIR /app/bin/aggregator

COPY --from=builder --chown=10001:10001 \
    /app/bin/aggregator/target/release/aggregator /app/bin/aggregator/aggregator

USER 10001:10001

ENTRYPOINT ["/app/bin/aggregator/aggregator"]
