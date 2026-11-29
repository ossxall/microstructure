#!/usr/bin/env bash
set -Eeuo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT_DIR"

APPLY_INFRA=false
case "${1:-}" in
  "")
    ;;
  --apply-infra)
    APPLY_INFRA=true
    ;;
  -h|--help)
    echo "Usage: $0 [--apply-infra]"
    echo "  --apply-infra  Apply infra/k8s/dev/infra.yaml before starting Skaffold."
    exit 0
    ;;
  *)
    echo "Unknown option: $1" >&2
    echo "Usage: $0 [--apply-infra]" >&2
    exit 2
    ;;
esac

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

KUBECTL=(kubectl --kubeconfig "$KUBECONFIG_FILE" --context skaffold-minikube --namespace default)

# Keep long-lived infrastructure out of Skaffold's per-run resource tracking.
if [[ "$APPLY_INFRA" == true ]]; then
  # kubectl apply does not roll existing pods when the manifest is unchanged.
  "${KUBECTL[@]}" apply -f "$ROOT_DIR/infra/k8s/dev/infra.yaml"
fi

for resource in deployment/questdb deployment/pulsar job/initialize-pulsar-namespace-v2; do
  if ! "${KUBECTL[@]}" get "$resource" >/dev/null 2>&1; then
    echo "Required infrastructure resource is missing: $resource" >&2
    echo "Run '$0 --apply-infra' to install or update infra/k8s/dev/infra.yaml." >&2
    exit 1
  fi
done

"${KUBECTL[@]}" wait --for=condition=Available --timeout=10m deployment/questdb
"${KUBECTL[@]}" wait --for=condition=Available --timeout=10m deployment/pulsar
"${KUBECTL[@]}" wait --for=condition=Complete --timeout=10m job/initialize-pulsar-namespace-v2

skaffold dev \
  --filename "$ROOT_DIR/skaffold.yaml" \
  --kubeconfig "$KUBECONFIG_FILE" \
  --kube-context skaffold-minikube \
  --detect-minikube=false \
  --digest-source=tag \
  --cache-artifacts=false \
  --no-prune \
  --cleanup=false
