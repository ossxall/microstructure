FROM rust:1.100.0-bookworm@sha256:75d26c23c24cc6ea1cdabf0714a6bff8fd7bf3248716043fd7ae86dac7f41b94 AS builder

RUN apt-get update \
    && apt-get install --no-install-recommends -y protobuf-compiler \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY bin/ingestor/Cargo.toml bin/ingestor/Cargo.lock /app/bin/ingestor/
COPY bin/ingestor/src /app/bin/ingestor/src
COPY bin/ingestor/config.dev.yaml /app/bin/ingestor/

RUN cargo build --release --locked --manifest-path /app/bin/ingestor/Cargo.toml

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e AS runtime

RUN apt-get update \
    && apt-get install --no-install-recommends -y ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 ingestor \
    && useradd --system --uid 10001 --gid ingestor --no-create-home ingestor

WORKDIR /app

# Config::from_file() uses the compile-time CARGO_MANIFEST_DIR. Include the
# default local config; Kubernetes supplies its config through INGESTOR_CONFIG_PATH.
COPY --from=builder --chown=10001:10001 \
    /app/bin/ingestor/target/release/ingestor /app/bin/ingestor/ingestor
COPY --from=builder --chown=10001:10001 \
    /app/bin/ingestor/config.dev.yaml /app/bin/ingestor/

USER 10001:10001

ENTRYPOINT ["/app/bin/ingestor/ingestor"]
