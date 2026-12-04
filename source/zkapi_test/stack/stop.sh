#!/usr/bin/env bash
# Stop the local zkAPI stack started by stack/start.sh (pid files in run/).
# Leaves logs and the server db in run/ for inspection. Removes the deployment file, so a
# client started before the next start.sh fails clearly instead of using a dead vault.
set -uo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
RUN=${ZKAPI_TEST_RUN_DIR:-$ROOT/run}
PROVIDER_RUN=${PROVIDER_RUN:-$ROOT/provider/run.sh}
export PROVIDER_STATE_DIR=${PROVIDER_STATE_DIR:-$RUN/provider}

stop_pid() {
    local name=$1 file=$RUN/$1.pid pid
    [[ -f $file ]] || return 0
    pid=$(<"$file")
    if [[ $pid =~ ^[0-9]+$ ]] && kill -0 "$pid" 2>/dev/null; then
        kill -INT "$pid" 2>/dev/null
        for _ in $(seq 1 20); do kill -0 "$pid" 2>/dev/null || break; sleep 0.25; done
        kill -0 "$pid" 2>/dev/null && kill -KILL "$pid" 2>/dev/null
        echo "stopped $name ($pid)"
    fi
    rm -f "$file"
}

stop_pid serverd
stop_pid indexerd
stop_pid basefee
[[ -x $PROVIDER_RUN ]] && "$PROVIDER_RUN" stop
# An anvil that start.sh reused (run/anvil.reused, e.g. demo.sh's) belongs to its owner: leave it.
if [[ -f $RUN/anvil.reused ]]; then
    echo "left the reused anvil at $(<"$RUN/anvil.reused") running"
    rm -f "$RUN/anvil.reused"
fi
stop_pid anvil
rm -f "$RUN/anvil-deployment.json"
