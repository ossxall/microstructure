#!/usr/bin/env bash
set -Eeuo pipefail

NAMESPACE="${NAMESPACE:-default}"
KUBE_CONTEXT="${KUBE_CONTEXT:-}"
WAIT_TIMEOUT_SECONDS="${WAIT_TIMEOUT_SECONDS:-180}"

usage() {
  cat <<'EOF'
Apaga ordenadamente los workloads de microstructure en Kubernetes prod.
No borra el clúster, PVC, datos ni servicios externos.

Uso:
  infra/k8s/prod/shutdown.sh --context CONTEXTO [--namespace NAMESPACE]

También se puede pasar el contexto con KUBE_CONTEXT.
EOF
}

while (($#)); do
  case "$1" in
    --context|-c)
      [[ $# -ge 2 ]] || { echo "Falta el valor para $1" >&2; exit 2; }
      KUBE_CONTEXT="$2"
      shift 2
      ;;
    --namespace|-n)
      [[ $# -ge 2 ]] || { echo "Falta el valor para $1" >&2; exit 2; }
      NAMESPACE="$2"
      shift 2
      ;;
    --help|-h)
      usage
      exit 0
      ;;
    *)
      usage >&2
      exit 2
      ;;
  esac
done

if [[ -z "$KUBE_CONTEXT" ]]; then
  echo "Indica explícitamente el contexto de producción con --context o KUBE_CONTEXT." >&2
  exit 2
fi

if ! command -v kubectl >/dev/null 2>&1; then
  echo "No se encontró kubectl." >&2
  exit 1
fi

K=(kubectl --context "$KUBE_CONTEXT" --namespace "$NAMESPACE")

if ! "${K[@]}" get nodes >/dev/null 2>&1; then
  echo "No se puede acceder al clúster (contexto: $KUBE_CONTEXT)." >&2
  exit 1
fi

required_resources=(
  "deployment/ingestor-binance"
  "deployment/ingestor-dydx"
  "deployment/server"
  "statefulset/merger"
)

for resource in "${required_resources[@]}"; do
  if ! "${K[@]}" get "$resource" >/dev/null 2>&1; then
    echo "No se encontró $resource en el namespace $NAMESPACE; no se hizo ningún cambio." >&2
    exit 1
  fi
done

mapfile -t aggregators < <(
  "${K[@]}" get deployments -o name |
    while IFS= read -r resource; do
      name="${resource#deployment.apps/}"
      [[ "$name" == aggregator-* ]] && printf '%s\n' "$name"
    done
)

if ((${#aggregators[@]} == 0)); then
  echo "No se encontraron Deployments aggregator-*; no se hizo ningún cambio." >&2
  exit 1
fi

echo "Contexto:  $KUBE_CONTEXT"
echo "Namespace: $NAMESPACE"
echo "Se escalarán a cero los ingestors, merger, agregadores (${aggregators[*]}) y servidor."
echo "No se borrarán PVC ni datos. Este script no apaga la VM ni el control plane."
read -r -p 'Para continuar, escribe APAGAR: ' confirmation
if [[ "$confirmation" != "APAGAR" ]]; then
  echo "Cancelado; no se hizo ningún cambio."
  exit 0
fi

wait_for_pods_to_stop() {
  local selector="$1"
  local description="$2"
  local started=$SECONDS

  echo "Esperando que terminen los pods de $description..."
  while [[ -n $("${K[@]}" get pods -l "$selector" -o name) ]]; do
    if ((SECONDS - started >= WAIT_TIMEOUT_SECONDS)); then
      echo "Timeout esperando que se detengan los pods de $description." >&2
      echo "El apagado quedó parcial; puedes restaurar los recursos con kubectl apply -k infra/k8s/prod." >&2
      exit 1
    fi
    sleep 2
  done
}

scale_down() {
  local resource="$1"
  local selector="$2"
  local description="$3"

  echo "Deteniendo $description..."
  "${K[@]}" scale "$resource" --replicas=0
  wait_for_pods_to_stop "$selector" "$description"
}

# Los ingestors reciben SIGTERM y drenan sus buffers antes de salir.
scale_down "deployment/ingestor-binance" "app=ingestor-binance" "ingestor Binance"
scale_down "deployment/ingestor-dydx" "app=ingestor-dydx" "ingestor dYdX"

echo
echo "Los ingestors ya están detenidos; el merger sigue procesando mensajes."
echo "Comprueba el backlog de la suscripción durable tick-persistence en Pulsar."
echo "Puedes continuar con backlog cero, o aceptar que quede pendiente y que la"
echo "retención de Pulsar sea suficiente hasta el próximo encendido."
read -r -p 'Escribe CONTINUAR cuando hayas verificado/aceptado esto: ' confirmation
if [[ "$confirmation" != "CONTINUAR" ]]; then
  echo "Cancelado antes de detener el merger. Los ingestors permanecen detenidos." >&2
  exit 1
fi

scale_down "statefulset/merger" "app=merger" "merger"

echo
echo "Verifica que la última barra que necesitas esté finalizada y guardada."
echo "La primera barra tras encender puede ser parcial si el encendido ocurre a mitad"
echo "de su intervalo."
read -r -p 'Escribe CONTINUAR para detener agregadores y servidor: ' confirmation
if [[ "$confirmation" != "CONTINUAR" ]]; then
  echo "Cancelado antes de detener agregadores y servidor." >&2
  exit 1
fi

for aggregator in "${aggregators[@]}"; do
  scale_down "deployment/$aggregator" "app=$aggregator" "$aggregator"
done

scale_down "deployment/server" "app=server" "servidor HTTP"

cat <<EOF

Workloads detenidos; PVC y datos se conservaron.
Para restaurar las réplicas definidas por los manifests:
  kubectl --context "$KUBE_CONTEXT" apply -k infra/k8s/prod

Para ahorrar el costo de cómputo del host, apaga la VM/nodo desde el proveedor.
No elimines el clúster ni los PVC; este paso depende del proveedor y no se ejecutó.
EOF
