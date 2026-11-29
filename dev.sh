#!/usr/bin/env bash
set -Eeuo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT_DIR"

for command in kubectl minikube skaffold; do
  if ! command -v "$command" >/dev/null 2>&1; then
    echo "Required command not found: $command" >&2
    exit 1
  fi
done

minikube start
KUBECONFIG_FILE="$(mktemp "${TMPDIR:-/tmp}/microstructure-kubeconfig.XXXXXX")"
trap 'rm -f "$KUBECONFIG_FILE"' EXIT

kubectl config view --raw --minify --flatten --context minikube >"$KUBECONFIG_FILE"
KUBECONFIG="$KUBECONFIG_FILE" \
  kubectl config rename-context minikube skaffold-minikube >/dev/null

skaffold dev \
  --filename "$ROOT_DIR/skaffold.yaml" \
  --kubeconfig "$KUBECONFIG_FILE" \
  --kube-context skaffold-minikube \
  --detect-minikube=false \
  --digest-source=tag \
  --cache-artifacts=false \
  --no-prune \
  --cleanup=false
