#!/usr/bin/env bash
# One-time setup on Linux/macOS/WSL2. Creates .venv and installs dependencies.
set -euo pipefail
PY=${PYTHON:-python3}
[ -d .venv ] || "$PY" -m venv .venv
.venv/bin/python -m pip install --upgrade pip
.venv/bin/python -m pip install -r requirements.txt
.venv/bin/python examples/make_fixtures.py
echo "Done. Optional live model: install Ollama, then 'ollama pull qwen2.5:3b'."
