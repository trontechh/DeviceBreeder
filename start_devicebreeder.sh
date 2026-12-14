#!/usr/bin/env sh
set -eu

if [ -x ".venv/bin/python" ]; then
  PYTHON_BIN=".venv/bin/python"
elif command -v python3 >/dev/null 2>&1; then
  PYTHON_BIN=python3
elif command -v python >/dev/null 2>&1; then
  PYTHON_BIN=python
else
  echo "Error: neither 'python3' nor 'python' was found in PATH." >&2
  exit 1
fi

exec "$PYTHON_BIN" -m devicebreeder --host 127.0.0.1 --port 8787 "$@"
