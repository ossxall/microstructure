FROM rust:1-bookworm AS builder

RUN apt-get update \
    && apt-get install --no-install-recommends -y protobuf-compiler \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY bin/aggregator/Cargo.toml bin/aggregator/Cargo.lock /app/bin/aggregator/
COPY bin/aggregator/src /app/bin/aggregator/src
COPY infra/sql/questdb_aggregator.sql /app/infra/sql/questdb_aggregator.sql

RUN cargo build --release --locked --manifest-path /app/bin/aggregator/Cargo.toml

FROM debian:bookworm-slim AS runtime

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
