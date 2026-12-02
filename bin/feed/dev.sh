#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
VENV_DIR="${FEED_VENV:-${SCRIPT_DIR}/.venv}"
PYTHON="${VENV_DIR}/bin/python"

if [[ ! -x "${PYTHON}" ]]; then
    printf 'Error: no se encontró el Python del entorno virtual: %s\n' "${PYTHON}" >&2
    printf 'Crea el entorno ejecutando: %s/install.sh\n' "${SCRIPT_DIR}" >&2
    exit 1
fi

exec "${PYTHON}" "${SCRIPT_DIR}/run.py" "$@"
