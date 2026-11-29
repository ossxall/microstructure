FROM rust:1.100.0-bookworm@sha256:75d26c23c24cc6ea1cdabf0714a6bff8fd7bf3248716043fd7ae86dac7f41b94 AS builder

RUN apt-get update \
    && apt-get install --no-install-recommends -y protobuf-compiler \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY bin/merger/Cargo.toml bin/merger/Cargo.lock /app/bin/merger/
COPY bin/merger/src /app/bin/merger/src
COPY bin/merger/config.dev.yaml /app/bin/merger/
COPY infra/sql/questdb_ticks.sql /app/infra/sql/questdb_ticks.sql

RUN cargo build --release --locked --manifest-path /app/bin/merger/Cargo.toml

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e AS runtime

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
