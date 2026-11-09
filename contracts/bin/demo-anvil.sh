#!/usr/bin/env bash
# End-to-end demo on a local anvil: deploy, both payment modes, a failing payer, time travel.
# Start anvil first in another terminal:   anvil
# Uses anvil's unlocked dev accounts (public test addresses), so no key is handled anywhere.
set -euo pipefail

R="$(dirname "${BASH_SOURCE[0]}")/recurring"
export NETWORK=anvil YES=1

ADMIN=0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266  # owner and keeper
ORG=0x70997970C51812dc3A010C7d01b50e0d17dc79C8    # organisation being paid
PAYER_A=0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC # allowance mode, USDC
PAYER_B=0x90F79bf6EB2c4F870365E785982E1f101E93b906 # EIP-7702 mode, ETH
PAYER_C=0x15d34AAf54267DB7D7c367839AAf71A00a2C6A65 # allowance mode, not enough USDC

step() { printf '\n== %s\n' "$*" >&2; }
balances() {
  # shellcheck source=/dev/null
  source "$(dirname "${BASH_SOURCE[0]}")/../deployments/anvil.env"
  echo "   org: $(cast format-units "$(cast call "$TOKEN" "balanceOf(address)(uint256)" "$ORG" | sed 's/ .*//')" 6) mUSDC," \
    "$(cast balance "$ORG" --ether --rpc-url http://127.0.0.1:8545) ETH" >&2
}

step "Deploy the hub and a MockUSDC (admin)"
FROM=$ADMIN "$R" deploy "$ADMIN"
unset HUB TOKEN DELEGATE

step "Give payer A 1000 mUSDC and payer C 5 mUSDC"
FROM=$ADMIN "$R" mint "$PAYER_A" 1000
FROM=$ADMIN "$R" mint "$PAYER_C" 5
balances

step "The organisation proposes three plans"
A=$(FROM=$ORG "$R" propose "$PAYER_A" token 100 20)
B=$(FROM=$ORG "$R" propose "$PAYER_B" eth 0.1 15)
C=$(FROM=$ORG "$R" propose "$PAYER_C" token 100 20)

step "Payer A: approve 12 payments' worth once, accept in allowance mode"
FROM=$PAYER_A "$R" approve 1200
FROM=$PAYER_A "$R" accept "$A" allowance

step "Payer B: delegate the wallet with EIP-7702, accept an ETH plan"
FROM=$PAYER_B "$R" delegate
FROM=$PAYER_B "$R" accept "$B" 7702

step "Payer C: approve and accept, but the wallet only holds 5 mUSDC"
FROM=$PAYER_C "$R" approve 1200
FROM=$PAYER_C "$R" accept "$C" allowance

step "Day 0: the keeper processes everything due"
FROM=$ADMIN "$R" process
balances
FROM=$ADMIN "$R" show "$C"

step "Day 15: B is due again"
"$R" warp 15
FROM=$ADMIN "$R" process
balances

step "Day 20: A is due again; C tops up and resumes"
"$R" warp 5
FROM=$ADMIN "$R" mint "$PAYER_C" 500
FROM=$PAYER_C "$R" resume "$C"
FROM=$ADMIN "$R" process
balances

step "Payer A pauses; day 40 charges B and C but not A"
FROM=$PAYER_A "$R" pause "$A"
"$R" warp 20
FROM=$ADMIN "$R" process
balances
FROM=$ADMIN "$R" status
