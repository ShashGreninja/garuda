#!/usr/bin/env bash
# Processes due recurring payments in chunks until nothing is left (or MAX_ROUNDS is hit).
# Safe to run as often as you like: the contract only charges what is due.
#
# Required env:
#   HUB          RecurringPayments address
#   ACCOUNT      Foundry keystore name of the keeper wallet (it only pays gas; it never holds user funds)
#   RPC_URL      Sepolia or anvil RPC URL (keep any API key in the environment, not in a file in the repo)
# Optional env:
#   PASSWORD_FILE  keystore password file, for unattended runs (chmod 600, outside the repo)
#   CHUNK          entries per call (default 50, the contract maximum)
#   MAX_ROUNDS     calls per run (default 20)
#
# Example cron entry, every 15 minutes:
#   */15 * * * * HUB=0x... ACCOUNT=keeper RPC_URL=... PASSWORD_FILE=$HOME/.keeper-pass /path/to/process-due.sh >> $HOME/keeper.log 2>&1
set -euo pipefail

: "${HUB:?set HUB}" "${ACCOUNT:?set ACCOUNT}" "${RPC_URL:?set RPC_URL}"
CHUNK="${CHUNK:-50}"
MAX_ROUNDS="${MAX_ROUNDS:-20}"

chain_id="$(cast chain-id --rpc-url "$RPC_URL")"
case "$chain_id" in
  11155111 | 31337) ;;
  *) echo "refusing: chain $chain_id is not Sepolia (11155111) or anvil (31337)" >&2; exit 1 ;;
esac

auth=(--account "$ACCOUNT")
if [[ -n "${PASSWORD_FILE:-}" ]]; then auth+=(--password-file "$PASSWORD_FILE"); fi

for ((round = 1; round <= MAX_ROUNDS; round++)); do
  pending="$(cast call "$HUB" "pendingWork()(bool)" --rpc-url "$RPC_URL")"
  if [[ "$pending" != "true" ]]; then
    echo "$(date -u +%FT%TZ) nothing due"
    exit 0
  fi
  echo "$(date -u +%FT%TZ) round $round: processing up to $CHUNK"
  cast send "$HUB" "processDue(uint256)" "$CHUNK" "${auth[@]}" --rpc-url "$RPC_URL" >/dev/null
done

echo "$(date -u +%FT%TZ) work left after $MAX_ROUNDS rounds; the next run continues" >&2
