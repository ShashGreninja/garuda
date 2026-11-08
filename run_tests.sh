#!/usr/bin/env bash
# Unit + adversarial tests and the scenario matrix (mock). Pass --live to also run against Ollama.
set -uo pipefail
export PYTHONIOENCODING=utf-8
PY=$(pwd)/.venv/bin/python
(cd tests && "$PY" -m unittest test_units test_attacks -v); u=$?
"$PY" tests/run_scenarios.py --backend mock; s=$?
if [ "${1:-}" = "--live" ]; then "$PY" tests/run_scenarios.py --backend ollama || s=1; fi
[ $u -eq 0 ] && [ $s -eq 0 ]
