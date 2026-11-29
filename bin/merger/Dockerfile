FROM rust:1-bookworm AS builder

RUN apt-get update \
    && apt-get install --no-install-recommends -y protobuf-compiler \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY bin/merger/Cargo.toml bin/merger/Cargo.lock /app/bin/merger/
COPY bin/merger/src /app/bin/merger/src
COPY bin/merger/config.dev.yaml /app/bin/merger/
COPY infra/sql/questdb_ticks.sql /app/infra/sql/questdb_ticks.sql

RUN cargo build --release --locked --manifest-path /app/bin/merger/Cargo.toml

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install --no-install-recommends -y ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 merger \
    && useradd --system --uid 10001 --gid merger --no-create-home merger

WORKDIR /app/bin/merger

COPY --from=builder --chown=10001:10001 \
    /app/bin/merger/target/release/merger /app/bin/merger/merger
COPY --from=builder --chown=10001:10001 \
    /app/bin/merger/config.dev.yaml /app/bin/merger/config.dev.yaml

USER 10001:10001

ENTRYPOINT ["/app/bin/merger/merger"]
