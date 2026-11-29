#!/usr/bin/env bash
set -Eeuo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
CONFIRMED=false

if [[ "${1:-}" == "--yes" ]]; then
  CONFIRMED=true
elif [[ $# -gt 0 ]]; then
  echo "Usage: $0 [--yes]" >&2
  exit 2
fi

if ! command -v kubectl >/dev/null 2>&1; then
  echo "Required command not found: kubectl" >&2
  exit 1
fi

if ! kubectl --context minikube get nodes >/dev/null 2>&1; then
  echo "Cannot reach the Minikube cluster (context: minikube)." >&2
  exit 1
fi

if [[ "$CONFIRMED" != true ]]; then
  echo "This removes the resources managed by infra/k8s from Minikube, including"
  echo "PVCs. It does not delete the Minikube cluster or the default namespace."
  read -r -p 'Continue? Type "yes" to confirm: ' answer
  if [[ "$answer" != "yes" ]]; then
    echo "Cancelled."
    exit 0
  fi
fi

for environment in dev prod; do
  echo "Removing $environment resources..."
  kubectl --context minikube delete \
    --ignore-not-found=true \
    -k "$ROOT_DIR/infra/k8s/$environment"
done

echo "Removing publisher..."
kubectl --context minikube --namespace default delete \
  --ignore-not-found=true \
  -f "$ROOT_DIR/infra/k8s/publisher.yaml"

echo "Removing namespaces left by earlier overlays..."
kubectl --context minikube delete namespace \
  --ignore-not-found=true \
  microstructure-dev microstructure-prod

echo "Resources managed by infra/k8s removed."
