#!/usr/bin/env bash
# zkAPI anvil test kit: one entry point for setting up and running the local zkAPI test
# stack (anvil vault, indexer, serverd, fake provider) with the wallet. TEST ONLY: fake ETH
# on chain 31337, everything on 127.0.0.1. Never touches the real ~/.config/zkapi-clientd.
#
#   ./zkapi-test.sh setup            # check tools, fetch the test client source, build it
#   ./zkapi-test.sh wallet           # terminal 1: starts anvil + the wallet (waits at "Press Enter")
#   ./zkapi-test.sh start            # terminal 2: provider, vault, indexer, serverd on that anvil
#   ./zkapi-test.sh fund <address> [eth]   # send test ETH to the client's payment address
#   ./zkapi-test.sh status | stop
#
# Env: ZKAPI_TEST_SOURCE_URL (default: this repo's origin), ZKAPI_TEST_SOURCE_REF (default:
# the zkapi-source branch), ZKAPI_TEST_TARGET (Rust build dir, default ./target).
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
REPO=$(cd "$ROOT/.." && pwd)
SRC=$ROOT/source
BIN=$ROOT/bin
TARGET=${ZKAPI_TEST_TARGET:-$ROOT/target}
SOURCE_URL=${ZKAPI_TEST_SOURCE_URL:-$(git -C "$REPO" remote get-url origin)}
SOURCE_REF=${ZKAPI_TEST_SOURCE_REF:-zkapi-source}
export PATH="$HOME/.local/go/bin:$HOME/.cargo/bin:$HOME/.foundry/bin:$PATH"

die() { echo "zkapi-test: $*" >&2; exit 1; }

check_tools() {
    local missing=()
    for c in git go cargo forge anvil cast python3 curl ss setsid; do
        command -v "$c" >/dev/null || missing+=("$c")
    done
    ((${#missing[@]} == 0)) || die "missing: ${missing[*]} (Go 1.25+, Rust, Foundry, Python 3, iproute2)"
    command -v ollama >/dev/null && curl -fsS http://127.0.0.1:11434/api/tags >/dev/null 2>&1 ||
        echo "warning: Ollama is not running on 127.0.0.1:11434; the provider needs it for chat (ollama pull qwen3:8b)" >&2
}

fetch_source() {
    if [[ -d $SRC/zkapi-clientd ]]; then
        echo "Using the existing source in $SRC"
    else
        echo "Fetching $SOURCE_REF from $SOURCE_URL"
        git init -q "$SRC"
        git -C "$SRC" fetch --quiet --depth 1 "$SOURCE_URL" "$SOURCE_REF"
        git -C "$SRC" checkout --quiet --detach FETCH_HEAD
    fi
    [[ -f $SRC/zkapi-clientd/internal/zkapi/anvil.go ]] ||
        die "$SRC has no anvil network; set ZKAPI_TEST_SOURCE_REF to a zkapi-source commit with the anvil test build"
}

build() {
    mkdir -p "$BIN"
    echo "Building the Go client"
    (cd "$SRC/zkapi-clientd" && CGO_ENABLED=0 go build -trimpath -ldflags="-s -w -X main.version=0.1.6" \
        -o "$BIN/zkapi-clientd-anvil" ./cmd/zkapi-clientd)
    echo "Building walletd and the indexer (first build takes a while)"
    (cd "$SRC/zkapi-walletd" && cargo build --release --locked -p zkapi-cli -p zkapi-indexerd --target-dir "$TARGET")
    install -m 755 "$TARGET/release/zkapi" "$BIN/zkapi-walletd-anvil"
    install -m 755 "$TARGET/release/zkapi-indexerd" "$BIN/zkapi-indexerd"
    echo "Built: $(ls "$BIN" | tr '\n' ' ')"
}

case ${1:-help} in
    setup) check_tools; fetch_source; build
           echo "Next: terminal 1 '$0 wallet', terminal 2 '$0 start', then press Enter in terminal 1." ;;
    build) build ;;
    start) exec "$ROOT/stack/start.sh" ;;
    stop) exec "$ROOT/stack/stop.sh" ;;
    wallet) exec "$ROOT/wallet-anvil.sh" ;;
    status) "$ROOT/provider/run.sh" status || true
            for p in 8545 43000 43001 43180 43181; do
                ss -ltnH "sport = :$p" 2>/dev/null | grep -q . && echo "127.0.0.1:$p up" || echo "127.0.0.1:$p down"
            done ;;
    fund) [[ ${2:-} =~ ^0x[0-9a-fA-F]{40}$ ]] || die "usage: $0 fund <0x address> [eth, default 0.05]"
          [[ $(cast chain-id --rpc-url http://127.0.0.1:8545) == 31337 ]] || die "8545 is not anvil (31337)"
          # anvil's unlocked dev account 1; no key is used
          cast send "$2" --value "${3:-0.05}ether" --unlocked \
              --from 0x70997970c51812dc3a010c7d01b50e0d17dc79c8 --rpc-url http://127.0.0.1:8545 >/dev/null
          echo "Sent ${3:-0.05} test ETH to $2" ;;
    *) sed -n '2,13p' "$0" | sed 's/^# \{0,1\}//' ;;
esac
