#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/../.." && pwd)"
PYTHON_BIN="${PYTHON:-python3}"
VENV_DIR="${FEED_VENV:-${SCRIPT_DIR}/.venv}"

if ! command -v "${PYTHON_BIN}" >/dev/null 2>&1; then
    printf 'Error: no se encontró %s. Instala Python 3 o define PYTHON.\n' \
        "${PYTHON_BIN}" >&2
    exit 1
fi

"${PYTHON_BIN}" -m venv "${VENV_DIR}"
"${VENV_DIR}/bin/python" -m pip install \
    --disable-pip-version-check \
    -r "${SCRIPT_DIR}/requirements.txt"

printf '\nFeed instalado en: %s\n' "${VENV_DIR}"
printf 'Para iniciarlo desde la raíz del repositorio:\n'
printf '  cd %q && PYTHONPATH=%q %q -m feed\n' \
    "${REPO_ROOT}" \
    "${REPO_ROOT}/bin" \
    "${VENV_DIR}/bin/python"
