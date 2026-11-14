#!/usr/bin/env bash
# The whole system end to end on a local anvil chain, as your own user:
#   anvil  ->  policy-engine daemon  ->  this pipeline (P-LLM, interpreter, Q-LLM, gate)
#
#   pipeline/scripts/e2e.sh                 # build, set up, open the pipeline chat
#   KEEP=1 pipeline/scripts/e2e.sh          # keep the run folder (store, history, logs) afterwards
#   ANVIL=/path/to/anvil pipeline/scripts/e2e.sh
#
# You type four passwords during setup, never stored by this script:
#   1. the demo wallet's keystore password (cast; you'll type it again on every approval card)
#   2. the policy password (the engine; guards caps, payees, reads)
#   3. the policy password again, then the keystore password, to add the wallet to the engine
#   4. the policy password to allow pipeline reads and to save the demo payees
# Everything lives in one /tmp folder (short path: Unix socket paths must stay under ~108 bytes),
# removed on exit unless KEEP=1. Test ETH only: anvil, chain 31337.
set -euo pipefail

REPO=$(cd "$(dirname "$0")/../.." && pwd)
ANVIL=${ANVIL:-$HOME/.foundry/bin/anvil}
CAST=${CAST:-cast}
RPC=http://127.0.0.1:8545

if ! "$ANVIL" --version 2>/dev/null | grep -q '^anvil Version'; then
    echo "Foundry's anvil not found at $ANVIL (set ANVIL=...). Install Foundry: curl -L https://foundry.paradigm.xyz | bash; foundryup" >&2
    exit 1
fi

echo "Building the policy engine (release)..."
cargo build --release --quiet --manifest-path "$REPO/policy-engine/Cargo.toml" -p policy-engine
BIN=$REPO/policy-engine/target/release

RUN=$(mktemp -d /tmp/pe-e2e.XXXX)
chmod 700 "$RUN"
mkdir -p "$RUN/engine" "$RUN/mine"
cleanup() {
    kill "${DAEMON:-}" "${ANVIL_PID:-}" 2>/dev/null || true
    if [ "${KEEP:-0}" = 1 ]; then echo "Kept $RUN"; else rm -rf "$RUN"; fi
}
trap cleanup EXIT

CHAIN=$("$CAST" chain-id --rpc-url "$RPC" 2>/dev/null || true)
if [ "$CHAIN" = 31337 ]; then
    echo "Reusing the anvil already running on 127.0.0.1:8545 (chain 31337); it is left running afterwards."
elif [ -n "$CHAIN" ]; then
    echo "Something on 127.0.0.1:8545 answers with chain $CHAIN, not anvil's 31337; stop it first." >&2
    exit 1
else
    "$ANVIL" --port 8545 --silent >"$RUN/anvil.log" 2>&1 &
    ANVIL_PID=$!
    for _ in $(seq 100); do "$CAST" chain-id --rpc-url "$RPC" >/dev/null 2>&1 && break; sleep 0.1; done
fi

echo
echo "1/4 Create the demo wallet's keystore. Choose its password; you type it on every approval card."
"$CAST" wallet new "$RUN/mine" | tee "$RUN/new.txt"
KEYSTORE=$(ls "$RUN/mine"/*)
ADDRESS=$(grep -oE '0x[0-9a-fA-F]{40}' "$RUN/new.txt" | head -1)
"$CAST" rpc anvil_setBalance "$ADDRESS" 0x8ac7230489e80000 --rpc-url "$RPC" >/dev/null   # 10 ETH

echo
echo "2/4 Choose the policy password (at least 8 characters)."
HOME="$RUN/engine" "$BIN/policy-engine" --store "$RUN/engine/store.json" password set

HOME="$RUN/engine" "$BIN/policy-engine" --store "$RUN/engine/store.json" --db "$RUN/engine/history.db" \
    daemon --socket "$RUN/engine.sock" --network anvil 2>"$RUN/daemon.log" &
DAEMON=$!
for _ in $(seq 50); do [ -S "$RUN/engine.sock" ] && break; sleep 0.1; done

echo
echo "3/4 and 4/4: add the wallet, allow reads, save two payees (anvil's public test accounts)."
cd "$REPO"
uv run python -m pipeline.scripts.engine_setup --socket "$RUN/engine.sock" \
    --wallet savings --keystore "$KEYSTORE" --allow-reads \
    --payee vinay=0x70997970C51812dc3A010C7d01b50e0d17dc79C8 \
    --payee alice=0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC

cat <<EOF

Ready. Wallet "savings" ($ADDRESS) holds 10 test ETH on anvil.
Engine socket: $RUN/engine.sock   daemon log: $RUN/daemon.log
Try in the chat:
  hi, what can you do?
  pay vinay 0.01 eth
  pay vinay 0.01 and alice 0.02 for rent
  add payee bob 0x90F79bf6EB2c4f870365E785982E1f101E93b906 and pay bob 0.05
  how much can I still send this week?
  how much did I spend today?
  attach pipeline/tests/fixtures/documents/invoice_clean.txt   then: pay the invoice in \$doc1
Approve each card with the keystore password from step 1. Type exit to stop everything.

EOF
PIPELINE_DEFAULT_PAYER=savings uv run python -m pipeline --socket "$RUN/engine.sock"
