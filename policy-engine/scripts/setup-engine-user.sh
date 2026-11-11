#!/usr/bin/env bash
# One-time setup for running the policy engine as its own OS user (HANDOFF-PLAN.md, D29, D59).
# Run from your login account:  sudo policy-engine/scripts/setup-engine-user.sh [path/to/cast]
# Build the engine first:       (cd policy-engine/engine && cargo build --release)
# Safe to run again: it only creates what is missing and resets owners and modes.
set -euo pipefail

HUMAN=${SUDO_USER:?run this with sudo from your login account}
ENGINE_USER=policy-engine
GROUP=pe-submit
HOME_DIR=/var/lib/policy-engine
HERE=$(cd "$(dirname "$0")" && pwd)
ENGINE_BIN=$HERE/../engine/target/release/policy-engine
HUMAN_HOME=$(getent passwd "$HUMAN" | cut -d: -f6)
CAST_BIN=${1:-$HUMAN_HOME/.foundry/bin/cast}

[[ $EUID -eq 0 ]] || { echo "run with sudo" >&2; exit 1; }
[[ -x $ENGINE_BIN ]] || { echo "missing $ENGINE_BIN: run cargo build --release first" >&2; exit 1; }
[[ -x $CAST_BIN ]] || { echo "cast not found at $CAST_BIN: pass its path as the first argument" >&2; exit 1; }

# 1. User and group. The human is the group's only member.
getent group "$GROUP" >/dev/null || groupadd --system "$GROUP"
id "$ENGINE_USER" >/dev/null 2>&1 ||
  useradd --system --user-group --home-dir "$HOME_DIR" --no-create-home \
    --shell "$(command -v nologin || echo /usr/sbin/nologin)" "$ENGINE_USER"
usermod -aG "$GROUP" "$HUMAN"

# 2. Layout. The pipeline may create files in inbox/ and read share/, nothing else.
E=$ENGINE_USER
install -d -o "$E" -g "$E"     -m 0711 "$HOME_DIR"
install -d -o "$E" -g "$E"     -m 0700 "$HOME_DIR/.config" "$HOME_DIR/.config/policy-engine"
install -d -o "$E" -g "$E"     -m 0700 "$HOME_DIR/.foundry" "$HOME_DIR/.foundry/keystores"
install -d -o "$E" -g "$GROUP" -m 0710 "$HOME_DIR/spool"
install -d -o "$E" -g "$GROUP" -m 1730 "$HOME_DIR/spool/inbox"
install -d -o "$E" -g "$E"     -m 0700 "$HOME_DIR/spool/processing" "$HOME_DIR/spool/done" "$HOME_DIR/spool/rejected"
install -d -o "$E" -g "$GROUP" -m 2750 "$HOME_DIR/share"
chmod g+s "$HOME_DIR/share" # install -m doesn't keep setgid on every system

# 3. Binaries where sudo's secure_path finds them and the engine user can read them.
install -o root -g root -m 0755 "$CAST_BIN" /usr/local/bin/cast
install -o root -g root -m 0755 "$ENGINE_BIN" /usr/local/bin/policy-engine

# 4. sudo: the human may run only the engine, as the engine user, without a password (D68).
#    What protects the money is the keystore password (every send) and the policy password
#    (anything that loosens policy or adds a payee), both asked by the engine itself.
tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
cat >"$tmp" <<SUDOERS
$HUMAN ALL=($ENGINE_USER) NOPASSWD: /usr/local/bin/policy-engine
Defaults>$ENGINE_USER env_keep += "POLICY_RPC_URL"
SUDOERS
visudo -cf "$tmp" >/dev/null
install -o root -g root -m 0440 "$tmp" /etc/sudoers.d/policy-engine

# 5. The wrapper.
cat >/usr/local/bin/pe <<'PE'
#!/bin/sh
exec sudo -u policy-engine /usr/local/bin/policy-engine "$@"
PE
chmod 0755 /usr/local/bin/pe

cat <<DONE
Done. Remaining manual steps:
  1. Log out and back in, so $HUMAN is in the $GROUP group.
  2. Set the policy password now, before anything else running as $HUMAN can:
       pe password set
     (Skip this if you move in a store that already has one, step 4.)
  3. Move your keystores to the engine user, then delete your copies:
       sudo install -o $E -g $E -m 0600 ~/.foundry/keystores/<account> $HOME_DIR/.foundry/keystores/
  4. Re-add wallets and payees with 'pe payer add' and 'pe payee add', or move an existing store in:
       sudo install -o $E -g $E -m 0600 ~/.config/policy-engine/store.json $HOME_DIR/.config/policy-engine/
  5. Point the pipeline at $HOME_DIR/spool/inbox and
       PIPELINE_DIRECTORY=$HOME_DIR/share/directory.json
     To let it read caps and history ('pe query ...'), turn reads on: pe pipeline allow
  6. Then run 'pe next' to claim and approve each request.
DONE
