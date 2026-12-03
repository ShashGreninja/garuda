#!/usr/bin/env bash
# The whole wallet, seeded and ready to try, as your own user: no root, no sudo, no packages.
#
#   scripts/demo.sh                         # local anvil: a fresh keystore with 100 test ETH,
#                                           # and 500 test USDT, payees, tags and a payment history
#   KEYSTORE=~/.foundry/keystores/me scripts/demo.sh sepolia
#                                           # Sepolia: payees and tags, then one real
#                                           # 0.0001 ETH payment to rahul (the PR's testnet check)
#   KEYSTORE=... scripts/demo.sh ephemery   # the same on Ephemery (or hoodi); in the wallet,
#                                           # `network sepolia` switches over
#
# Seeds `savings`, payees rahul (tx cap 0.5, weekly 1), anshika (0.2, 0.4), parth (0.05, 0.1) and
# kabir (0.1, 0.5), tags rent/food/travel/gifts/utilities/subscriptions with rahul linked to rent
# and parth to food, kabir's USDT caps (25 per payment, 100 a week), through the socket
# (scripts/seed.py). On anvil also about 20 payments: single
# and batched, one over a cap with the policy password, one to an unsaved address, a weekly
# mandate for anshika and a daily deposit schedule for kabir whose first payment is made.
# RAHUL, ANSHIKA, PARTH, KABIR and STRANGER override the addresses (default: anvil's dev
# accounts 1-5). POLICY_RPC_URL overrides Sepolia's RPC. KEEP=1 keeps the temporary folder.
# OBS=1 starts the local observability stack (Docker) and turns telemetry on for the daemon and
# the wallet (docs/OBSERVABILITY.md).
set -euo pipefail

NET=${1:-anvil}
case $NET in anvil | sepolia | ephemery | hoodi) ;; *) echo "usage: $0 [anvil|sepolia|ephemery|hoodi]" >&2; exit 2 ;; esac
HERE=$(cd "$(dirname "$0")/.." && pwd)
REPO=$(cd "$HERE/.." && pwd)
cargo build --release --quiet --manifest-path "$HERE/Cargo.toml" -p policy-engine -p wallet
BIN=$HERE/target/release
# The pipeline the wallet starts as its child, in dev mode: the repo's .venv.
if [ "${SKIP_UV_SYNC:-0}" = 1 ]; then
    : # the environment is already synced (the agent-demo container)
elif command -v uv >/dev/null; then
    (cd "$REPO" && uv sync --extra cpu --quiet) || echo "uv sync failed: the wallet answers with its mock only." >&2
else
    echo "uv not found: the wallet answers with its mock only (install uv, then run uv sync --extra cpu in $REPO)." >&2
fi

# OBS=1: the collector, Jaeger, Prometheus and Grafana on 127.0.0.1 (observability/), and
# EF_OTEL for the daemon and the wallet below. The stack keeps running after the demo ends.
if [ "${OBS:-0}" = 1 ]; then
    if docker compose -f "$REPO/observability/docker-compose.yml" up -d >/dev/null; then
        export EF_OTEL=1
        export EF_OTEL_ENDPOINT=${EF_OTEL_ENDPOINT:-http://127.0.0.1:${EF_OBS_OTLP_PORT:-4318}}
        echo "Telemetry on: Grafana http://127.0.0.1:${EF_OBS_GRAFANA_PORT:-3000}, Jaeger http://127.0.0.1:${EF_OBS_JAEGER_PORT:-16686}" >&2
    else
        echo "OBS=1: the observability stack didn't start (is Docker running?); telemetry stays off." >&2
    fi
fi

DEMO=$(mktemp -d -t wallet-demo.XXXXXX)
chmod 700 "$DEMO"
mkdir -p "$DEMO/engine" "$DEMO/mine"
cleanup() {
    kill "${DAEMON:-}" "${ANVIL:-}" 2>/dev/null || true
    if [ "${KEEP:-0}" = 1 ]; then echo "Kept $DEMO"; else rm -rf "$DEMO"; fi
}
trap cleanup EXIT

if [ "$NET" = anvil ]; then
    if cast chain-id --rpc-url http://127.0.0.1:8545 >/dev/null 2>&1; then
        echo "Something already answers on 127.0.0.1:8545; stop it first (the anvil network is pinned there)." >&2
        exit 1
    fi
    anvil --port 8545 --silent >/dev/null 2>&1 &
    ANVIL=$!
    for _ in $(seq 100); do cast chain-id --rpc-url http://127.0.0.1:8545 >/dev/null 2>&1 && break; sleep 0.1; done
    echo "Creating the demo wallet's keystore. Choose its password; you'll type it to approve payments."
    cast wallet new "$DEMO/mine" | tee "$DEMO/new.txt"
    KEYSTORE=$(ls "$DEMO/mine"/*)
    ADDRESS=$(grep -oE '0x[0-9a-fA-F]{40}' "$DEMO/new.txt" | head -1)
    cast rpc anvil_setBalance "$ADDRESS" 0x56bc75e2d63100000 --rpc-url http://127.0.0.1:8545 >/dev/null # 100 ETH
    # A mock USDC at the address the engine pins for USDC, and 1000 of it for the demo wallet
    # (D187). Anvil's first account is unlocked, so no key is involved.
    USDC=0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238
    CODE=$(cd "$HERE/contracts" && forge inspect MockUSDC deployedBytecode)
    cast rpc anvil_setCode "$USDC" "$CODE" --rpc-url http://127.0.0.1:8545 >/dev/null
    cast send "$USDC" "mint(address,uint256)" "$ADDRESS" 1000000000         --from 0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266 --unlocked         --rpc-url http://127.0.0.1:8545 >/dev/null
    # Test USDT (D188): TestUSDT's runtime at the address the engine pins for anvil
    # (cast::USDT_ANVIL), then 500 USDT minted to the demo wallet by anvil's unlocked dev account 0.
    USDT=0x8e73cdddF734E804a63042b33004584dB1f7596F
    cast rpc anvil_setCode "$USDT" "$(cat "$HERE/contracts/bytecode/TestUSDT.runtime.hex")" --rpc-url http://127.0.0.1:8545 >/dev/null
    cast send "$USDT" "mint(address,uint256)" "$ADDRESS" 500000000 --from 0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266 \
        --unlocked --rpc-url http://127.0.0.1:8545 >/dev/null
else
    : "${KEYSTORE:?set KEYSTORE to a Foundry keystore funded on $NET, e.g. ~/.foundry/keystores/me}"
    [ -f "$KEYSTORE" ] || { echo "No keystore at $KEYSTORE" >&2; exit 1; }
fi

echo "Choose the policy password (it guards caps and settings; at least 4 characters)."
HOME="$DEMO/engine" "$BIN/policy-engine" --store "$DEMO/engine/store.json" password set

HOME="$DEMO/engine" "$BIN/policy-engine" \
    --store "$DEMO/engine/store.json" --db "$DEMO/engine/history.db" \
    daemon --socket "$DEMO/engine.sock" --network "$NET" 2>"$DEMO/daemon.log" &
DAEMON=$!
for _ in $(seq 50); do [ -S "$DEMO/engine.sock" ] && break; sleep 0.1; done

python3 -I "$HERE/scripts/seed.py" "$DEMO/engine.sock" "$KEYSTORE" "$NET"

tee "$DEMO/checklist.txt" <<'EOF'

Things to try (type these in the wallet; commands start with `/` and `/help` lists them).
The mock answers commands; other sentences go to the pipeline, which needs Ollama running with
qwen2.5:7b-instruct (or PLLM_MODEL / QLLM_MODEL), e.g. "send rahul a hundredth of an eth".

 1. /status                         every section: balances, caps and cap left, mandates, tags,
    /status caps payees             payees with their linked tag; or only the sections you name
 2. /pay parth 0.03 tag gifts       the card's tag is food (parth is linked), "suggested: gifts"
 3. /pay anshika 0.02 tag books     tag "books" marked new; approving creates it
 4. /pay anshika 0.01               on the card: F4, type travel, Enter (change the tag), F5 (link
                                    anshika); approve. Then /pay anshika 0.01 again: travel, linked
 5. /pay parth 0.06                 over both of parth's caps: the policy password is asked
 6. /link rahul to food             a confirm, no password;  /unlink rahul
 7. /pay rahul 5 usdc               USDC (D187): the card shows USDC and its own caps, gas in ETH
    /balance                        the wallet's ETH, USDC and USDT
    /pay kabir 20 usdt tag food     a USDT payment (D188): the card is in USDT, gas in ETH, and
                                    kabir's USDT caps (25, 100 a week) apply, never his ETH ones
    /pay kabir 30 usdt              over his 25 USDT cap: the policy password
    /pay rahul 1 usdt and parth 2 usdt   one transfer each, no batching prompt
    /request 5 usdt from parth      an EIP-681 link to the token's transfer
    pay kabir 20 dollars in usdt for dinner     the same through the pipeline
    /swap 0.1 eth to usdc           not supported yet (declared);  /rate eth usdc  likewise
 8. /status & pay rahul 0.01 & swap 0.1 eth to usdc
                                    three separate requests from one prompt (meta 200-202)
 9. /recent                         your last prompts with their metadata, never results
    /context                        the names the model gets: wallets, payees, tags, mandates
10. /{"intent":"status","requested_at":1}           refused: stale
    /{"intent":"status","meta":{"99":"x"}}           refused: meta ids are 100-999
    /{"intent":"status","meta":{"901":"anything"}}   accepted and stored, never acted on
11. /{"intent":"insight","sql":"SELECT r.intent, r.code, m.meta_id, m.value FROM requests r JOIN request_meta m USING (run_id) ORDER BY r.received_at DESC LIMIT 15"}
    /{"intent":"insight","sql":"SELECT r.requested_at, r.received_at, r.decided_at, t.occurred_at, t.block_time, t.settled_at FROM requests r JOIN transactions t USING (run_id)"}
                                    what was asked, and each payment's timeline
12. /history   /history tag food   /mandates   /tags
                                    each payment as a sentence (the engine's
                                    template, no model), e.g. "Sent 0.4 ETH to rahul ..."
    /export history                 the same payments saved as a CSV in ~/wallet-exports
                                    (/export history json for JSON)
    /pay rahul 0.01 and parth 0.02  the mode prompt shows each mode's gas and most fee
Through the pipeline (Ollama running; the mock doesn't understand these):
13. every week pay anshika 0.01 until the end of next month      starts today; counts worked out
14. if my balance is above 1 eth pay rahul 0.05, otherwise pay parth 0.01
                                    "checking: is savings's balance > 1?", the value, then one card
15. if I spent less than 0.1 eth on food this week pay parth 0.02
                                    the condition is an SQL read; the model never sees its value
16. /attach ~/invoice.pdf   then   pay this invoice
                                    the pipeline checks the file; the card lists it, and it is
                                    stored with the payment
    /safety hard                    stricter document checks for files attached after it
EOF
echo "The wallet fills the screen, so this list is also in $DEMO/checklist.txt:"
echo "open it in another terminal with: less $DEMO/checklist.txt"
echo "The daemon's log is $DEMO/daemon.log; the pipeline's is pipeline.log in the wallet's"
echo "session dir (the wallet names it if the pipeline stops). Press Enter to open the wallet."
read -r _
# PIPELINE_AGENT_SOCKET set: the wallet also takes scripts from an external agent (pipeline D75).
"$BIN/wallet" --socket "$DEMO/engine.sock" --payer savings --pipeline "$REPO" \
    ${PIPELINE_AGENT_SOCKET:+--agent-socket "$PIPELINE_AGENT_SOCKET"}
cat "$DEMO/checklist.txt"
