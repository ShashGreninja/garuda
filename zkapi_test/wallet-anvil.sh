#!/usr/bin/env bash
# Start the wallet (through the product's demo.sh, on anvil) using the zkAPI TEST
# client instead of the installed one. Test-only; nothing here is installed.
#
# Order (three terminals):
#   1. ~/final_product/zkapi_test/wallet-anvil.sh        # demo.sh starts anvil, waits at "Press Enter"
#   2. ~/final_product/zkapi_test/stack/start.sh         # provider, vault, indexer, server on that anvil
#   3. press Enter in terminal 1, then F7 in the wallet
#
# The real client (~/.local/bin/zkapi-clientd) and its mainnet profile
# (~/.config/zkapi-clientd) are not used or touched.
set -euo pipefail

TEST=$(cd "$(dirname "$0")" && pwd)
REPO=${REPO:-$(cd "$TEST/.." && pwd)}

export ZKAPI_CLIENTD_BIN=$TEST/bin/zkapi-clientd-anvil
export ZKAPI_CLIENTD_CONFIG_DIR=${ZKAPI_CLIENTD_CONFIG_DIR:-$HOME/.config/zkapi-clientd-anvil}
export ZKAPI_ANVIL_MANIFEST=$TEST/run/anvil-deployment.json
WALLETD=$TEST/bin/zkapi-walletd-anvil
SETUP=$TEST/source/zkapi-walletd/protocol/setup/v2

for f in "$ZKAPI_CLIENTD_BIN" "$WALLETD"; do
    [[ -x $f ]] || { echo "missing test binary: $f (see $TEST/README.md, Build)" >&2; exit 1; }
done
[[ -d $SETUP ]] || { echo "missing proof setup: $SETUP" >&2; exit 1; }
case $ZKAPI_CLIENTD_CONFIG_DIR in
    "$HOME/.config/zkapi-clientd" | "$HOME/.config/zkapi-clientd/") echo "refusing to use the real zkAPI profile" >&2; exit 1 ;;
esac

# The test profile: network anvil, the test walletd and the source proof setup.
# `config` saves the profile first, then tries to start the client; the stack
# isn't up yet, so that start is expected to fail here. Funding happens later
# from the wallet (F7), once stack/start.sh has run.
if [[ ! -f $ZKAPI_CLIENTD_CONFIG_DIR/config.json ]]; then
    mkdir -p "$ZKAPI_CLIENTD_CONFIG_DIR" && chmod 700 "$ZKAPI_CLIENTD_CONFIG_DIR"
    timeout 60 "$ZKAPI_CLIENTD_BIN" --config-dir "$ZKAPI_CLIENTD_CONFIG_DIR" config --network anvil \
        --zkapi-binary "$WALLETD" --proof-setup-dir "$SETUP" </dev/null >/dev/null 2>&1 || true
    [[ -f $ZKAPI_CLIENTD_CONFIG_DIR/config.json ]] || { echo "could not create the anvil test profile" >&2; exit 1; }
    echo "Created the anvil test profile in $ZKAPI_CLIENTD_CONFIG_DIR"
fi

# demo.sh starts a new anvil, so a deployment file from an earlier run points at a vault
# that no longer exists. Remove it; stack/start.sh writes the new one.
rm -f "$ZKAPI_ANVIL_MANIFEST"

echo "zkAPI test client: $ZKAPI_CLIENTD_BIN"
echo "zkAPI test profile: $ZKAPI_CLIENTD_CONFIG_DIR"
echo "Anvil deployment file (written by stack/start.sh): $ZKAPI_ANVIL_MANIFEST"
exec "$REPO/policy-engine/scripts/demo.sh" anvil
