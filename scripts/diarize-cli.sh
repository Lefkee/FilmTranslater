#!/usr/bin/env bash
# Token'suz yerel konuşmacı ayrımı CLI'si.
# Kullanım: scripts/diarize-cli.sh DOSYA --speakers 0 --device cpu --pretty
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PY="$ROOT/.dubstudio/venvs/diarize/bin/python"
if [[ ! -x "$PY" ]]; then
  PY="python3"
fi
exec "$PY" "$ROOT/sidecars/diarize/cli.py" "$@"
