#!/usr/bin/env bash
# Stop the local zkAPI stack started by stack/start.sh (pid files in run/).
# Leaves logs, the server db and the deployment file in run/ for inspection;
# start.sh replaces them on the next run (anvil's chain is gone anyway).
set -uo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
RUN=$ROOT/run
PROVIDER_RUN=${PROVIDER_RUN:-$ROOT/provider/run.sh}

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
[[ -x $PROVIDER_RUN ]] && "$PROVIDER_RUN" stop
# An anvil that start.sh reused (run/anvil.reused, e.g. demo.sh's) belongs to its owner: leave it.
if [[ -f $RUN/anvil.reused ]]; then
    echo "left the reused anvil at $(<"$RUN/anvil.reused") running"
    rm -f "$RUN/anvil.reused"
fi
stop_pid anvil
