#!/usr/bin/env bash
# One-time setup: the policy engine as a systemd service under its own OS user (D72).
# Run from your login account:  sudo policy-engine/scripts/setup-engine-user.sh [path/to/cast]
# Build first:                  (cd policy-engine && cargo build --release)
# Safe to run again: it only creates what is missing and replaces the binaries and the unit.
# No sudo rule is installed: you reach the engine only through its socket, with `wallet`.
set -euo pipefail

HUMAN=${SUDO_USER:?run this with sudo from your login account}
ENGINE_USER=policy-engine
GROUP=pe-clients
HOME_DIR=/var/lib/policy-engine
HERE=$(cd "$(dirname "$0")" && pwd)
BIN=$HERE/../target/release
HUMAN_HOME=$(getent passwd "$HUMAN" | cut -d: -f6)
CAST_BIN=${1:-$HUMAN_HOME/.foundry/bin/cast}

[[ $EUID -eq 0 ]] || { echo "run with sudo" >&2; exit 1; }
for b in policy-engine wallet; do
  [[ -x $BIN/$b ]] || { echo "missing $BIN/$b: run cargo build --release in policy-engine/" >&2; exit 1; }
done
[[ -x $CAST_BIN ]] || { echo "cast not found at $CAST_BIN: pass its path as the first argument" >&2; exit 1; }

# 1. The engine user, and the group whose members may talk to it.
getent group "$GROUP" >/dev/null || groupadd --system "$GROUP"
id "$ENGINE_USER" >/dev/null 2>&1 ||
  useradd --system --user-group --home-dir "$HOME_DIR" --no-create-home \
    --shell "$(command -v nologin || echo /usr/sbin/nologin)" "$ENGINE_USER"
usermod -aG "$GROUP" "$HUMAN"

# 2. The engine's home: store, history and keystores, readable by nobody else.
E=$ENGINE_USER
install -d -o "$E" -g "$E" -m 0700 "$HOME_DIR" "$HOME_DIR/.config" "$HOME_DIR/.config/policy-engine" \
  "$HOME_DIR/.foundry" "$HOME_DIR/.foundry/keystores"

# 3. Binaries and the service.
install -o root -g root -m 0755 "$CAST_BIN" /usr/local/bin/cast
install -o root -g root -m 0755 "$BIN/policy-engine" /usr/local/bin/policy-engine
install -o root -g root -m 0755 "$BIN/wallet" /usr/local/bin/wallet
install -o root -g root -m 0644 "$HERE/policy-engine.service" /etc/systemd/system/policy-engine.service
install -d -o root -g root -m 0755 /etc/policy-engine
[[ -e /etc/policy-engine/env ]] || install -o root -g root -m 0600 /dev/null /etc/policy-engine/env

# 4. What the sudo-and-spool setup (D59, D69) left behind. The old store and keystores stay.
rm -f /etc/sudoers.d/policy-engine /usr/local/bin/pe

# 5. The policy password, typed here: the daemon never creates one over its socket, where
#    the pipeline could choose it first (BUG-12). Changing it later works in the wallet.
STORE=$HOME_DIR/.config/policy-engine/store.json
if ! grep -q '"passwordHash"' "$STORE" 2>/dev/null; then
  echo "Choose the policy password (it guards caps and settings; at least 4 characters)."
  sudo -u "$E" env HOME="$HOME_DIR" /usr/local/bin/policy-engine password set
fi

systemctl daemon-reload
systemctl enable --now policy-engine.service

cat <<DONE
Done. The engine runs as $ENGINE_USER; its socket is /run/policy-engine/engine.sock.
  1. Log out and back in, so $HUMAN is in the $GROUP group.
  2. Network and RPC (default: sepolia on a public RPC): edit /etc/policy-engine/env, e.g.
       POLICY_NETWORK=sepolia
       POLICY_RPC_URL=https://...
     then: sudo systemctl restart policy-engine
  3. Open the wallet and add a wallet (it asks for the policy password set above):
       wallet
       > add wallet savings ~/.foundry/keystores/<account>
     The keystore is copied to the engine still encrypted; you can delete your copy after.
  An existing store moves in with its pepper (the policy password can't be checked without it):
       sudo install -o $ENGINE_USER -g $ENGINE_USER -m 0600 <store.json> $HOME_DIR/.config/policy-engine/store.json
       sudo install -o $ENGINE_USER -g $ENGINE_USER -m 0600 <pepper> $HOME_DIR/.config/policy-engine/pepper
DONE
