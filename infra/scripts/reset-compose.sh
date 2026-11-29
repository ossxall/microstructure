#!/usr/bin/env bash
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
docker compose -f "$ROOT_DIR/infra/local/infra.yaml" down --volumes --rmi all --remove-orphans \
  && docker compose -f "$ROOT_DIR/infra/local/infra.yaml" up -d --build --pull always
