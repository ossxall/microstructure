FROM rust:1-bookworm AS builder

RUN apt-get update \
    && apt-get install --no-install-recommends -y protobuf-compiler \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY bin/ingestor/Cargo.toml bin/ingestor/Cargo.lock /app/bin/ingestor/
COPY bin/ingestor/src /app/bin/ingestor/src
COPY bin/ingestor/config.dev.yaml bin/ingestor/config.prod.yaml /app/bin/ingestor/

RUN cargo build --release --locked --manifest-path /app/bin/ingestor/Cargo.toml

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install --no-install-recommends -y ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 ingestor \
    && useradd --system --uid 10001 --gid ingestor --no-create-home ingestor

WORKDIR /app

# Config::from_file() uses the compile-time CARGO_MANIFEST_DIR. Include both
# environment configs there; Compose may bind-mount an updated config over them.
COPY --from=builder --chown=10001:10001 \
    /app/bin/ingestor/target/release/ingestor /app/bin/ingestor/ingestor
COPY --from=builder --chown=10001:10001 \
    /app/bin/ingestor/config.dev.yaml /app/bin/ingestor/config.prod.yaml /app/bin/ingestor/

USER 10001:10001

ENTRYPOINT ["/app/bin/ingestor/ingestor"]
