#!/usr/bin/env bash
# Local zkAPI stack on anvil, for testing the anvil test build only.
#
#   anvil (8545) -> vault contracts -> provider + price feed (43180/43181, provider/run.sh)
#   -> zkapi-indexerd (43001) -> zkapi serverd (43000) -> run/anvil-deployment.json
#
# Everything binds to 127.0.0.1 and writes only under ~/final_product/zkapi_test/run/.
# Uses anvil's unlocked dev accounts; no private key is read or passed.
# Stop with stack/stop.sh. Follows upstream's scripts/run-v2-acceptance.sh setup.
set +x
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
STACK=$ROOT/stack
if [[ ${ZKAPI_TEST_EPHEMERAL_SEEDS:-} != 1 ]]; then
    exec python3 -I "$STACK/test_seeds.py" "$STACK/start.sh"
fi
# Only the two proof-signing processes receive these test-only values.
export -n ZKAPI_STATE_SEED ZKAPI_CLEAR_SEED
RUN=${ZKAPI_TEST_RUN_DIR:-$ROOT/run}
LOGS=$RUN/logs
BIN=$ROOT/bin
WALLETD=$ROOT/source/zkapi-walletd
CONTRACTS=$WALLETD/protocol/contracts
SETUP=$WALLETD/protocol/setup/v2
PROVIDER_RUN=${PROVIDER_RUN:-$ROOT/provider/run.sh}   # override only for local testing
export PROVIDER_STATE_DIR=${PROVIDER_STATE_DIR:-$RUN/provider}

export ANVIL_PORT=8545 SERVER_PORT=43000 INDEXER_PORT=43001 PROVIDER_PORT=43180 FEED_PORT=43181
export ANVIL_RPC_URL=http://127.0.0.1:$ANVIL_PORT
export FEED_ADDRESS=0x0000000000000000000000000000000000001234 FEED_DECIMALS=8
# The client requires quote expiry - update == the deployment's max age, and the
# server stamps quotes with its own max age: both must use this one value.
export FEED_MAX_AGE=3600
export LEASE_TTL=300
REQUEST_CHARGE_CAP=50000          # gwei per request, as on Sepolia
CHALLENGE_PERIOD=86400
export ZKAPI_OPENROUTER_MANAGEMENT_KEY=${ZKAPI_OPENROUTER_MANAGEMENT_KEY:-local-only-management-key}

die() { echo "start.sh: $*" >&2; exit 1; }
listening() { ss -ltnH "sport = :$1" 2>/dev/null | grep -q .; }
wait_for() { # label, seconds, command...
    local label=$1 secs=$2; shift 2
    for _ in $(seq 1 $((secs * 4))); do "$@" >/dev/null 2>&1 && return 0; sleep 0.25; done
    die "timed out waiting for $label (see $LOGS)"
}
launch() { # name, command... ; detached, logs to run/logs/<name>.log, pid in run/<name>.pid
    local name=$1; shift
    setsid "$@" >>"$LOGS/$name.log" 2>&1 < /dev/null &
    echo $! >"$RUN/$name.pid"
}

for cmd in anvil cast forge python3 curl ss setsid; do
    command -v "$cmd" >/dev/null || die "missing command: $cmd"
done
for b in "$BIN/zkapi-walletd-anvil" "$BIN/zkapi-indexerd"; do
    [[ -x $b ]] || die "missing $b; build it first: $ROOT/zkapi-test.sh setup"
done
[[ -x $PROVIDER_RUN ]] || die "the Ollama provider is not ready: $PROVIDER_RUN is missing (agent A's provider/run.sh)"
for port in $SERVER_PORT $INDEXER_PORT $PROVIDER_PORT $FEED_PORT; do
    listening "$port" && die "something already listens on 127.0.0.1:$port; run stack/stop.sh or free the port"
done
# An anvil already on 8545 (e.g. the wallet's policy-engine/scripts/demo.sh) is reused, so the
# engine and the zkAPI vault share one chain. It must be chain 31337; anything else is refused.
REUSE_ANVIL=0
if listening "$ANVIL_PORT"; then
    existing=$(cast chain-id --rpc-url "$ANVIL_RPC_URL" 2>/dev/null) \
        || die "something listens on 127.0.0.1:$ANVIL_PORT but doesn't answer as an Ethereum RPC"
    [[ $existing == 31337 ]] || die "127.0.0.1:$ANVIL_PORT is chain $existing, not anvil's 31337; refusing"
    REUSE_ANVIL=1
fi

if [[ -d $RUN ]] && [[ -n $(ls -A "$RUN") ]]; then
    die "the test run directory is not empty; choose a fresh ZKAPI_TEST_RUN_DIR to preserve its state"
fi
mkdir -p "$LOGS"
chmod 700 "$RUN" "$LOGS"

if (( REUSE_ANVIL )); then
    # Not ours: stop.sh leaves it running. Interval mining keeps blocks coming so
    # deposits and withdrawals get finality (finalized trails latest by ~64 blocks, ~64 s).
    echo "1/6 reusing the anvil already on 127.0.0.1:$ANVIL_PORT (chain 31337); turning on 1 s interval mining"
    cast rpc evm_setIntervalMining 1 --rpc-url "$ANVIL_RPC_URL" >/dev/null \
        || die "could not turn on interval mining on the existing anvil"
    echo "$ANVIL_RPC_URL" >"$RUN/anvil.reused"
else
    echo "1/6 anvil on 127.0.0.1:$ANVIL_PORT (chain 31337, 1 s blocks, fast finality)"
    : >"$LOGS/anvil.log"
    launch anvil anvil --host 127.0.0.1 --port "$ANVIL_PORT" --chain-id 31337 \
        --block-time 1 --slots-in-an-epoch 1 --silent
    wait_for anvil 30 cast chain-id --rpc-url "$ANVIL_RPC_URL"
    [[ $(cast chain-id --rpc-url "$ANVIL_RPC_URL") == 31337 ]] || die "anvil is not on chain 31337"
fi
# Hold the base fee at 0.1 gwei: at anvil's natural 7 wei the zkAPI client's fee margin
# is too small for its re-proved withdrawal and approvals fail (see basefee.sh).
launch basefee "$STACK/basefee.sh"

echo "2/6 server public signing points and contracts"
ZKAPI_STATE_SEED=$ZKAPI_STATE_SEED ZKAPI_CLEAR_SEED=$ZKAPI_CLEAR_SEED \
    ZKAPI_PROOF_SETUP_DIR=$SETUP "$BIN/zkapi-walletd-anvil" signing-keys >"$RUN/signing-keys.json"
(cd "$CONTRACTS" && forge build --skip test --skip script >"$LOGS/forge.log" 2>&1) \
    || die "forge build failed (see $LOGS/forge.log)"

echo "3/6 deploying Bn254Poseidon, Groth16ProofAdapter, ZkApiVault (native ETH)"
python3 -I "$STACK/deploy.py" "$CONTRACTS/out" "$RUN/signing-keys.json" \
    "$REQUEST_CHARGE_CAP" "$CHALLENGE_PERIOD" >"$RUN/deploy.json"
VAULT=$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["vault"])' "$RUN/deploy.json")
BLOCK=$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["deploy_block"])' "$RUN/deploy.json")
export ZKAPI_VAULT_ADDRESS=$VAULT

echo "4/6 provider and price feed (provider/run.sh start)"
"$PROVIDER_RUN" start || die "provider/run.sh start failed"
listening "$PROVIDER_PORT" || die "the provider is not listening on 127.0.0.1:$PROVIDER_PORT"
listening "$FEED_PORT" || die "the price feed is not listening on 127.0.0.1:$FEED_PORT"

echo "5/6 zkapi-indexerd on 127.0.0.1:$INDEXER_PORT from block $BLOCK"
launch indexerd "$BIN/zkapi-indexerd" --listen "127.0.0.1:$INDEXER_PORT" --rpc-url "$ANVIL_RPC_URL" \
    --contract-address "$VAULT" --from-block "$BLOCK" --poll-interval-ms 500 \
    --cursor-path "$RUN/indexer-cursor.json"
wait_for indexerd 60 curl -fsS "http://127.0.0.1:$INDEXER_PORT/v1/tree/snapshot"

echo "6/6 zkapi serverd on 127.0.0.1:$SERVER_PORT (native ETH billing, local leases)"
ZKAPI_STATE_SEED=$ZKAPI_STATE_SEED ZKAPI_CLEAR_SEED=$ZKAPI_CLEAR_SEED \
    launch serverd "$BIN/zkapi-walletd-anvil" --chain-id 31337 --contract-address "$VAULT" \
    --request-charge-cap "$REQUEST_CHARGE_CAP" --proof-setup-dir "$SETUP" \
    serverd --listen "127.0.0.1:$SERVER_PORT" \
    --openrouter-api-base "http://127.0.0.1:$PROVIDER_PORT" \
    --openrouter-lease-ttl-seconds "$LEASE_TTL" \
    --openrouter-settlement-grace-seconds 2 --openrouter-settlement-poll-seconds 1 \
    --native-billing-rpc-url "http://127.0.0.1:$FEED_PORT" \
    --native-price-feed-address "$FEED_ADDRESS" --native-price-feed-decimals "$FEED_DECIMALS" \
    --native-price-max-age-seconds "$FEED_MAX_AGE" \
    --db-path "$RUN/server.db" --indexer-url "http://127.0.0.1:$INDEXER_PORT" \
    --root-poll-interval-ms 500
server_ready() {
    python3 -I - "$SERVER_PORT" "$INDEXER_PORT" "$(cast call "$VAULT" 'currentRoot()(uint256)' --rpc-url "$ANVIL_RPC_URL")" <<'EOF'
import json, sys, urllib.request
op = urllib.request.build_opener(urllib.request.ProxyHandler({}))
get = lambda port, path: json.load(op.open(f"http://127.0.0.1:{port}{path}", timeout=5))
health = get(sys.argv[1], "/health")
snap = get(sys.argv[2], "/v1/tree/snapshot")
chain = int(sys.argv[3].split()[0], 0)
as_int = lambda v: int(v, 16) if isinstance(v, str) else int(v)
ok = (health.get("status") == "ok" and "direct_openrouter" in health.get("request_modes", [])
      and as_int(health["current_root"]) == chain and as_int(snap["root"]) == chain)
sys.exit(0 if ok else 1)
EOF
}
wait_for "serverd at the vault root" 90 server_ready

DEPLOYMENT_ID=$(python3 -I "$STACK/write_manifest.py" "$RUN/deploy.json" "$RUN/signing-keys.json" \
    "$SETUP" "$RUN/anvil-deployment.json")
# Each start deploys a new vault. A funding record from an older vault makes the client
# refuse to start (it checks the deployment id), so move it aside; nothing is deleted.
FUNDING=${ZKAPI_CLIENTD_CONFIG_DIR:-$HOME/.config/zkapi-clientd-anvil}/funding/anvil
if [[ -n $(ls -A "$FUNDING" 2>/dev/null) ]] && ! grep -rqsF -- "$DEPLOYMENT_ID" "$FUNDING"; then
    mv "$FUNDING" "$FUNDING.old-$(date +%Y%m%dT%H%M%S)"
    echo "moved the funding record of an older vault aside: $FUNDING.old-*"
fi
ACCOUNTS=$(cast rpc eth_accounts --rpc-url "$ANVIL_RPC_URL" | tr -d '[]"' | tr ',' '\n')

cat <<EOF

Local zkAPI stack is up ($DEPLOYMENT_ID).
  anvil     $ANVIL_RPC_URL (chain 31337$( (( REUSE_ANVIL )) && echo ', reused; stop.sh leaves it running'))
  vault     $VAULT (deploy block $BLOCK)
  indexer   http://127.0.0.1:$INDEXER_PORT
  server    http://127.0.0.1:$SERVER_PORT
  provider  http://127.0.0.1:$PROVIDER_PORT/v1   price feed RPC http://127.0.0.1:$FEED_PORT
  logs      $LOGS

Test client:
  export ZKAPI_ANVIL_MANIFEST=$RUN/anvil-deployment.json
  $BIN/zkapi-clientd-anvil --config-dir ~/.config/zkapi-clientd-anvil ...

Fund the client's payment address from an unlocked dev account (10000 test ETH each), e.g.:
  cast send <payment address> --value 0.05ether --unlocked --from $(sed -n 2p <<<"$ACCOUNTS") --rpc-url $ANVIL_RPC_URL
Dev accounts (0 deployer/owner, 3 treasury):
$(nl -v0 -w2 -s'  ' <<<"$ACCOUNTS" | head -10)

Stop: $ROOT/zkapi-test.sh stop
EOF
