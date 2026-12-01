#!/usr/bin/env bash
# Keep anvil's base fee at a fixed test value (default 0.1 gwei). TEST ONLY.
#
# Why: the zkAPI client re-proves a withdrawal at approval. The new proof's calldata
# changes the gas estimate by a few dozen gas, and the client then refuses to sign
# unless the fee it may pay per gas (approved total / new gas limit) is still at least
# the network minimum. Its margin is about base fee / 8; at anvil's natural 7 wei base
# fee that is 1 wei per gas, i.e. about 7 gas of room, so approvals fail ("the network
# fee quote changed or expired"). At 0.1 gwei the margin is about 10% of the gas limit.
#
# anvil has no flag to pin the base fee (--block-base-fee-per-gas only sets the first
# block, and empty blocks lower it), so this sets the next block's base fee every
# second. It stops by itself when 8545 is gone or is not chain 31337.
set -uo pipefail

RPC=${ANVIL_RPC_URL:-http://127.0.0.1:8545}
FEE=${ANVIL_BASE_FEE_WEI:-100000000}
[[ $FEE =~ ^[0-9]+$ ]] || { echo "basefee.sh: ANVIL_BASE_FEE_WEI must be wei" >&2; exit 1; }

failures=0
while :; do
    if [[ $(cast chain-id --rpc-url "$RPC" 2>/dev/null) == 31337 ]] &&
        cast rpc anvil_setNextBlockBaseFeePerGas "$FEE" --rpc-url "$RPC" >/dev/null 2>&1; then
        failures=0
    else
        failures=$((failures + 1))
        ((failures >= 5)) && { echo "basefee.sh: $RPC is gone or not chain 31337; stopping"; exit 0; }
    fi
    sleep 1
done
