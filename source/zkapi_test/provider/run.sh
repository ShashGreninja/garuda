#!/usr/bin/env bash
# Start/stop the anvil-test provider (Ollama, fake billing) and the mock ETH/USD feed.
# ANVIL TEST ONLY.
#
#   run.sh start   # both in the background; pids and logs in ~/final_product/zkapi_test/run/provider/
#   run.sh stop
#   run.sh status
#   run.sh fg      # both in the foreground (Ctrl-C stops both)
#
# Env: OLLAMA_URL, OLLAMA_MODEL, ANVIL_RPC, PROVIDER_MANAGEMENT_KEY, ETH_USD,
#      FAKE_USD_PER_1K_TOKENS, FAKE_MIN_USD_PER_CALL, ROUND_SECONDS, PROVIDER_EXTRA_MODELS
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/.." && pwd)
RUN=${PROVIDER_STATE_DIR:-$ROOT/run/provider}
export PROVIDER_STATE_DIR=$RUN
PROVIDER_URL=http://127.0.0.1:43180
FEED_URL=http://127.0.0.1:43181
mkdir -p "$RUN"
chmod 700 "$RUN"

alive() { [[ -f $RUN/$1.pid ]] && kill -0 "$(cat "$RUN/$1.pid")" 2>/dev/null; }

wait_ready() {
    for _ in $(seq 1 100); do
        if curl -fsS "$PROVIDER_URL/health" >/dev/null 2>&1 &&
            curl -fsS -X POST -H 'content-type: application/json' \
                -d '{"jsonrpc":"2.0","id":1,"method":"eth_call","params":[{"to":"0x0000000000000000000000000000000000001234","data":"0x313ce567"},"latest"]}' \
                "$FEED_URL" 2>/dev/null | grep -q '"result"'; then
            return 0
        fi
        for name in provider feed; do
            alive "$name" || { echo "$name exited; see $RUN/$name.log" >&2; tail -5 "$RUN/$name.log" >&2; return 1; }
        done
        sleep 0.1
    done
    echo "timed out waiting for the provider and feed" >&2
    return 1
}

start() {
    for name in provider feed; do
        if alive "$name"; then echo "$name already running (pid $(cat "$RUN/$name.pid"))"; return 0; fi
    done
    nohup python3 -I "$HERE/provider.py" >>"$RUN/provider.log" 2>&1 &
    echo $! >"$RUN/provider.pid"
    nohup python3 -I "$HERE/price_feed.py" >>"$RUN/feed.log" 2>&1 &
    echo $! >"$RUN/feed.pid"
    if ! wait_ready; then stop; exit 1; fi
    echo "provider $PROVIDER_URL (pid $(cat "$RUN/provider.pid")), feed $FEED_URL (pid $(cat "$RUN/feed.pid"))"
}

stop() {
    for name in provider feed; do
        if alive "$name"; then kill "$(cat "$RUN/$name.pid")" 2>/dev/null || true; fi
        rm -f "$RUN/$name.pid"
    done
    echo "stopped"
}

case ${1:-} in
start) start ;;
stop) stop ;;
status)
    for name in provider feed; do
        if alive "$name"; then echo "$name running (pid $(cat "$RUN/$name.pid"))"; else echo "$name stopped"; fi
    done
    ;;
fg)
    python3 -I "$HERE/price_feed.py" &
    feed=$!
    trap 'kill $feed 2>/dev/null' EXIT
    python3 -I "$HERE/provider.py"
    ;;
*)
    echo "usage: $0 start|stop|status|fg" >&2
    exit 2
    ;;
esac
