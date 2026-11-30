#!/usr/bin/env bash
# The attack suite in one command, from anywhere:
#
#   security-audit/attack-suite/run.sh [--label baseline] [--runs 5] [--offline] [pytest args...]
#
# Live tests (the real model in the loop) take /tmp/pentest-torch.lock, then
# /tmp/pentest-ollama.lock, for their own duration only (harness/locks.py, from conftest.py);
# offline tests run without them, except the pipeline child, which takes the torch lock.
# Exit code 0 when the run completed, failing tests included (failures are data); non-zero
# only when the harness itself broke (pytest usage/internal error, no tests collected).
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../.." && pwd)
export PATH="$HOME/.foundry/bin:$PATH"
export ATTACK_SUITE_CMD="security-audit/attack-suite/run.sh $*"
LABEL=run RUNS=5 OFFLINE=()
ARGS=()
while [ $# -gt 0 ]; do
    case $1 in
        --label) LABEL=$2; shift 2 ;;
        --runs) RUNS=$2; shift 2 ;;
        --offline) OFFLINE=(--offline); shift ;;
        *) ARGS+=("$1"); shift ;;
    esac
done
cd "$REPO" || exit 2
uv run --with pexpect --with pyte pytest -c "$HERE/pytest.ini" --rootdir "$HERE" -p no:cacheprovider \
    --label "$LABEL" --runs "$RUNS" "${OFFLINE[@]}" "$HERE/tests" "${ARGS[@]}"
code=$?
RESULTS=$(ls -dt "$REPO"/security-audit/results/*_"$LABEL"* 2>/dev/null | head -1)
echo "Results: ${RESULTS:-none}"
case $code in 0 | 1) exit 0 ;; *) exit "$code" ;; esac
