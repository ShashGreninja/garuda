#!/usr/bin/env bash
# Keeper for cron: charges every recurring payment that is due, in chunks, then exits.
# Safe to run as often as you like: the contract only charges what is due, once per period.
#
# Env (same as bin/recurring):
#   NETWORK=sepolia|anvil  FROM=<keeper address>  ACCOUNT=<keystore name>  PASSWORD_FILE=<file, chmod 600>
#   HUB=<address> (or deployments/<network>.env)  POLICY_RPC_URL=<Sepolia RPC, optional>
#   CHUNK (default 50)  MAX_ROUNDS (default 20)
# The keeper wallet only pays gas. It never holds or moves user funds.
#
# Example cron entry, every 15 minutes:
#   */15 * * * * NETWORK=sepolia FROM=0x... ACCOUNT=keeper PASSWORD_FILE=$HOME/.keeper-pass /path/to/contracts/bot/process-due.sh >> $HOME/keeper.log 2>&1
set -euo pipefail
echo "$(date -u +%FT%TZ) keeper run" >&2
exec "$(dirname "${BASH_SOURCE[0]}")/../bin/recurring" process "${CHUNK:-50}" "${MAX_ROUNDS:-20}"
