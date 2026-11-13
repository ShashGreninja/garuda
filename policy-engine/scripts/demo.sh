#!/usr/bin/env bash
# The whole wallet on a local anvil chain, as your own user: no root, no sudo, no packages.
# Starts anvil on 8545, makes a fresh demo keystore (you choose its password), funds it with
# 10 test ETH, starts `policy-engine daemon` on a private socket and opens `wallet` on it.
# Everything lives in one temporary folder, removed on exit unless KEEP=1.
set -euo pipefail

HERE=$(cd "$(dirname "$0")/.." && pwd)
cargo build --release --quiet --manifest-path "$HERE/Cargo.toml" -p policy-engine -p wallet
BIN=$HERE/target/release

DEMO=$(mktemp -d -t wallet-demo.XXXXXX)
chmod 700 "$DEMO"
mkdir -p "$DEMO/engine" "$DEMO/mine"
cleanup() {
    kill "${DAEMON:-}" "${ANVIL:-}" 2>/dev/null || true
    if [ "${KEEP:-0}" = 1 ]; then echo "Kept $DEMO"; else rm -rf "$DEMO"; fi
}
trap cleanup EXIT

if cast chain-id --rpc-url http://127.0.0.1:8545 >/dev/null 2>&1; then
    echo "Something already answers on 127.0.0.1:8545; stop it first (the anvil network is pinned there)." >&2
    exit 1
fi
anvil --port 8545 --silent >/dev/null 2>&1 &
ANVIL=$!
for _ in $(seq 100); do cast chain-id --rpc-url http://127.0.0.1:8545 >/dev/null 2>&1 && break; sleep 0.1; done

echo "Creating the demo wallet's keystore. Choose its password; you'll type it to approve payments."
# cast reads the password from the terminal, so tee only sees the address it prints.
cast wallet new "$DEMO/mine" | tee "$DEMO/new.txt"
KEYSTORE=$(ls "$DEMO/mine"/*)
ADDRESS=$(grep -oE '0x[0-9a-fA-F]{40}' "$DEMO/new.txt" | head -1)
cast rpc anvil_setBalance "$ADDRESS" 0x8ac7230489e80000 --rpc-url http://127.0.0.1:8545 >/dev/null

echo "Choose the policy password (it guards caps and settings; at least 8 characters)."
# Set here, not over the socket, where any client could choose it first (BUG-12).
HOME="$DEMO/engine" "$BIN/policy-engine" --store "$DEMO/engine/store.json" password set

# The daemon as you, with its own HOME, so it reads only the demo store and keystores.
HOME="$DEMO/engine" "$BIN/policy-engine" \
    --store "$DEMO/engine/store.json" --db "$DEMO/engine/history.db" \
    daemon --socket "$DEMO/engine.sock" --network anvil 2>"$DEMO/daemon.log" &
DAEMON=$!
for _ in $(seq 50); do [ -S "$DEMO/engine.sock" ] && break; sleep 0.1; done

cat <<EOF

Demo wallet $ADDRESS has 10 test ETH. In the wallet, try:
  add wallet savings $KEYSTORE
  add payee vinay 0x70997970C51812dc3A010C7d01b50e0d17dc79C8 weekly cap 0.5
  pay vinay 0.01
  allow reads
  how much did I spend this week
The daemon's log is $DEMO/daemon.log. Press Enter to open the wallet.
EOF
read -r _
"$BIN/wallet" --socket "$DEMO/engine.sock"
