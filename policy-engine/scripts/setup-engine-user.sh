#!/usr/bin/env bash
# One-time setup: the policy engine as a systemd service under its own OS user (D72).
# Run from your login account:  sudo policy-engine/scripts/setup-engine-user.sh [--mode dev|setgid] [path/to/cast]
# Build first:                  (cd policy-engine && cargo build --release)
# Safe to run again: it only creates what is missing and replaces the binaries and the unit.
# No sudo rule is installed: you reach the engine only through its socket, with `wallet`.
#
# Who can reach the socket (D93). Run it again with the other --mode to switch.
#   dev     your login is in pe-clients, so anything you run can open the socket; reads wait
#           for `allow reads`. The default on a first install, and what `cargo build` needs.
#   setgid  wallet is setgid pe-clients and only you may run it; your login leaves the group;
#           the pipeline is installed root-owned under /opt/ef-pipeline (needs uv and network
#           access: Python 3.14, the pipeline's packages, Chromium and the injection model);
#           reads are open.
# Without --mode it keeps the installed mode, so a re-run never switches by accident.
set -euo pipefail

MODE=
if [[ ${1:-} == --mode ]]; then
  [[ $# -ge 2 ]] || { echo "--mode needs dev or setgid" >&2; exit 1; }
  MODE=$2
  shift 2
fi
PACKAGED_BROWSERS=false
if [[ ${1:-} == --packaged-browsers ]]; then
  PACKAGED_BROWSERS=true
  shift
fi

HUMAN=${SUDO_USER:?run this with sudo from your login account}
ENGINE_USER=policy-engine
GROUP=pe-clients
HOME_DIR=/var/lib/policy-engine
WALLET=/usr/local/bin/wallet
PIPELINE=/opt/ef-pipeline
HERE=$(cd "$(dirname "$0")" && pwd)
BIN=$HERE/../target/release
HUMAN_HOME=$(getent passwd "$HUMAN" | cut -d: -f6)
REPO=$(cd "$HERE/../.." && pwd)
CAST_BIN=${1:-$HUMAN_HOME/.foundry/bin/cast}

[[ $EUID -eq 0 ]] || { echo "run with sudo" >&2; exit 1; }
if [[ -z $MODE ]]; then
  if [[ -g $WALLET ]]; then MODE=setgid; else MODE=dev; fi
fi
[[ $MODE == dev || $MODE == setgid ]] || { echo "--mode is dev or setgid, not $MODE" >&2; exit 1; }
for b in policy-engine wallet; do
  [[ -x $BIN/$b ]] || { echo "missing $BIN/$b: run cargo build --release in policy-engine/" >&2; exit 1; }
done
[[ -x $CAST_BIN ]] || { echo "cast not found at $CAST_BIN: pass its path as the first argument" >&2; exit 1; }
if $PACKAGED_BROWSERS && [[ ! -x $REPO/foundry/anvil ]]; then
  echo "The companion is missing its packaged Anvil executable." >&2
  exit 1
fi
if [[ $MODE == setgid ]] && ! command -v setfacl >/dev/null; then
  echo "setfacl not found: install the acl package (setgid mode limits wallet to $HUMAN with an ACL)" >&2
  exit 1
fi
UV=
for c in "$(command -v uv || true)" "$HUMAN_HOME/.local/bin/uv" "$HUMAN_HOME/.cargo/bin/uv"; do
  if [[ -n $c && -x $c ]]; then UV=$c; break; fi
done
[[ -n $UV ]] || { echo "uv not found: install it from https://docs.astral.sh/uv/" >&2; exit 1; }
[[ -f $REPO/pyproject.toml && -d $REPO/pipeline && -d $REPO/schemas ]] ||
  { echo "no pipeline checkout at $REPO (pyproject.toml, pipeline/, schemas/)" >&2; exit 1; }
if $PACKAGED_BROWSERS; then
  compgen -G "$REPO/browsers/chromium_headless_shell-*" >/dev/null ||
    { echo "The companion is missing its packaged Chromium Headless Shell." >&2; exit 1; }
fi

read -r -p "Install CUDA-enabled PyTorch for the injection classifier? [y/N] " CUDA_ANSWER
if [[ $CUDA_ANSWER =~ ^[Yy]$ ]]; then
  TORCH_EXTRA=cuda
  echo "CUDA-enabled PyTorch selected. A compatible NVIDIA driver and GPU are required for GPU inference."
else
  TORCH_EXTRA=cpu
  echo "CPU-only PyTorch selected."
fi

# zkAPI: builds the client, its companion and the proof setup from the repo's zkapi-source
# branch as the login user. Network and funding are chosen later, in the wallet's onboarding.
read -r -p "Would you like to install optional zkAPI support? [y/N] " ZKAPI_ANSWER
if [[ $ZKAPI_ANSWER =~ ^[Yy]$ ]]; then
  ZKAPI_SOURCE=${ZKAPI_SOURCE_URL:-}
  if $PACKAGED_BROWSERS && [[ -z $ZKAPI_SOURCE ]]; then
    ZKAPI_SOURCE=https://github.com/ShashGreninja/EthereumFoundation.git
  fi
  sudo -u "$HUMAN" env HOME="$HUMAN_HOME" ZKAPI_SOURCE_URL="$ZKAPI_SOURCE" \
    "$HERE/install-zkapi-clientd.sh" "$REPO" ||
    echo "zkAPI install failed; the rest of setup continues. Rerun policy-engine/scripts/install-zkapi-clientd.sh later." >&2
fi

if [[ $MODE != setgid ]]; then
  sudo -u "$HUMAN" env UV_CACHE_DIR="$HUMAN_HOME/.cache/uv" \
    "$UV" sync --project "$REPO" --extra "$TORCH_EXTRA"
fi

# The pipeline for setgid mode (pipeline I41, PIPELINE-STDIO section 6): a copy of this
# checkout in $PIPELINE/app, installed editable (it reads schemas/ beside its code) into
# $PIPELINE/venv, with an interpreter, Chromium and both injection models (documents in
# $PIPELINE/models, web pages and pastes in $PIPELINE/web_models, pipeline D106) under $PIPELINE too.
# The wallet starts only $PIPELINE/venv/bin/python, and only if every path up to / is
# root-owned and not group- or other-writable.
install_pipeline() {
  local app=$PIPELINE/app py=$PIPELINE/venv/bin/python
  install -d -o root -g root -m 0755 "$PIPELINE" "$app"
  rm -rf "$app/pipeline" "$app/schemas" "$app/pipeline-outputs"
  cp -r "$REPO/pipeline" "$REPO/schemas" "$app/"
  if [[ -d $REPO/pipeline-outputs ]]; then cp -r "$REPO/pipeline-outputs" "$app/"; fi
  rm -rf "$app/pipeline/injection/models"
  find "$app" -name __pycache__ -prune -exec rm -rf {} +
  for f in pyproject.toml README.md; do
    if [[ -f $REPO/$f ]]; then install -o root -g root -m 0644 "$REPO/$f" "$app/$f"; fi
  done
  # Python itself under $PIPELINE, not in root's home, so the user can run it.
  export UV_PYTHON_INSTALL_DIR=$PIPELINE/python UV_CACHE_DIR=$PIPELINE/.uv-cache
  [[ -x $py ]] || "$UV" venv --python 3.14 "$PIPELINE/venv"
  if [[ -f $REPO/uv.lock ]]; then
    (cd "$REPO" && "$UV" export --frozen --no-dev --no-emit-project --no-hashes --emit-index-url \
      --extra "$TORCH_EXTRA") >"$app/requirements.lock"
    "$UV" pip install --python "$py" -r "$app/requirements.lock"
  fi
  "$UV" pip install --python "$py" -e "$app"
  if $PACKAGED_BROWSERS; then
    # Replace, not merge: an upgrade must not keep the old browser revision or model files.
    rm -rf "$PIPELINE/browsers"
    install -d -o root -g root -m 0755 "$PIPELINE/browsers"
    cp -a "$REPO/browsers/." "$PIPELINE/browsers/"
    if [[ -d $REPO/classifier ]]; then
      rm -rf "$PIPELINE/models"
      install -d -o root -g root -m 0755 "$PIPELINE/models"
      cp -a "$REPO/classifier/." "$PIPELINE/models/"
    fi
  else
    PLAYWRIGHT_BROWSERS_PATH=$PIPELINE/browsers "$py" -m playwright install chromium --only-shell
  fi
  if $PACKAGED_BROWSERS && [[ -f $REPO/unpacked-build && ! -d $REPO/classifier ]]; then
    echo "This package has no bundled document classifier. Document reads require an installed classifier."
  else
    # Both model repositories are private (pipeline D108): the document model uses $HF_TOKEN_DOCS and
    # the web model $HF_TOKEN_WEB if set, else $HF_TOKEN (sudo HF_TOKEN_DOCS=... HF_TOKEN_WEB=...
    # ./setup-engine-user.sh), else each asks for a token on the terminal. Tokens are never written anywhere.
    INJECTION_MODEL_DIR=$PIPELINE/models "$py" -m pipeline.injection.download
    # Pinned revision, each file checked against its SHA-256; the wallet passes this folder as
    # WEB_INJECTION_MODEL_DIR (wallet/src/helper.rs).
    WEB_INJECTION_MODEL_DIR=$PIPELINE/web_models "$py" -m pipeline.injection.web_download
  fi
  rm -rf "$PIPELINE/.uv-cache"
}

# 1. The engine user, and the group allowed to open its socket.
getent group "$GROUP" >/dev/null || groupadd --system "$GROUP"
id "$ENGINE_USER" >/dev/null 2>&1 ||
  useradd --system --user-group --home-dir "$HOME_DIR" --no-create-home \
    --shell "$(command -v nologin || echo /usr/sbin/nologin)" "$ENGINE_USER"

# 2. The engine's home: store, history and keystores, readable by nobody else.
E=$ENGINE_USER
install -d -o "$E" -g "$E" -m 0700 "$HOME_DIR" "$HOME_DIR/.config" "$HOME_DIR/.config/policy-engine" \
  "$HOME_DIR/.foundry" "$HOME_DIR/.foundry/keystores"

# 3. Binaries and the service (wallet comes in step 6: how depends on the mode).
install -o root -g root -m 0755 "$CAST_BIN" /usr/local/bin/cast
install -o root -g root -m 0755 "$BIN/policy-engine" /usr/local/bin/policy-engine
install -o root -g root -m 0644 "$HERE/policy-engine.service" /etc/systemd/system/policy-engine.service
install -d -o root -g root -m 0755 /etc/policy-engine
[[ -e /etc/policy-engine/env ]] || install -o root -g root -m 0600 /dev/null /etc/policy-engine/env

# 4. What the sudo-and-spool setup (D59, D69) left behind. The old store and keystores stay.
rm -f /etc/sudoers.d/policy-engine /usr/local/bin/pe

# 5. The policy password, typed here: the daemon never creates one over its socket, where
#    the pipeline could choose it first (BUG-12). Changing it later works in the wallet.
STORE=$HOME_DIR/.config/policy-engine/store.json
engine() { sudo -u "$E" env HOME="$HOME_DIR" /usr/local/bin/policy-engine "$@"; }
if ! grep -q '"passwordHash"' "$STORE" 2>/dev/null; then
  echo "Choose the policy password (it guards caps and settings; at least 4 characters)."
  engine password set
fi

# 6. Who can reach the socket (D93). Each branch undoes the other, ordered so a switch never
#    opens reads while the group is still wide: setgid opens reads last, dev closes them first.
if [[ $MODE == setgid ]]; then
  if id -nG "$HUMAN" | tr ' ' '\n' | grep -qx "$GROUP"; then gpasswd -d "$HUMAN" "$GROUP" >/dev/null; fi
  # The ACL lets only you run it; others on this machine can't, so they can't connect.
  install -o root -g "$GROUP" -m 2750 "$BIN/wallet" "$WALLET"
  setfacl -m "u:$HUMAN:rx" "$WALLET"
  # The pipeline runs as you, without pe-clients (the wallet drops the group before it starts
  # it) and inside Landlock. Root owning every file is what stops anything you run, the
  # pipeline included, from rewriting it.
  install_pipeline
  chown -hR root:root "$PIPELINE"
  chmod -R go-w,a+rX "$PIPELINE"
  engine access-mode setgid
else
  engine access-mode dev
  install -o root -g root -m 0755 "$BIN/wallet" "$WALLET"
  usermod -aG "$GROUP" "$HUMAN"
fi

if $PACKAGED_BROWSERS; then
  install -D -o root -g root -m 0755 "$REPO/foundry/anvil" /usr/local/lib/ef-wallet/anvil
  install -o root -g root -m 0644 "$HERE/ef-wallet-anvil.service" /etc/systemd/system/ef-wallet-anvil.service
fi
systemctl daemon-reload
if $PACKAGED_BROWSERS; then
  systemctl enable ef-wallet-anvil.service
  if ! systemctl restart ef-wallet-anvil.service; then
    echo "Local Anvil could not start. Check whether another app is using port 8545. Public testnets remain available." >&2
  fi
fi
systemctl enable policy-engine.service
# Only a packaged upgrade restarts a running engine; other reruns leave open approvals alone.
if $PACKAGED_BROWSERS; then systemctl restart policy-engine.service; else systemctl start policy-engine.service; fi

if [[ $MODE == setgid ]]; then
  STEP1="Log out of every session, or reboot. Sessions started before this keep the $GROUP
     group and can still open the socket directly, now with reads open."
  STEP4="
  4. The pipeline is installed under $PIPELINE from this checkout. After pulling pipeline
     changes, run this script again to reinstall it. The first time the wallet starts,
     it asks which models to use (local Ollama or a remote endpoint); `setup models` reruns it.
  Back to dev mode: sudo $0 --mode dev"
else
  STEP1="Log out and back in, so $HUMAN is in the $GROUP group."
  STEP4="
  Only the wallet, not everything you run, can reach the engine with: sudo $0 --mode setgid"
fi
cat <<DONE
Done ($MODE mode). The engine runs as $ENGINE_USER; its socket is /run/policy-engine/engine.sock.
  1. $STEP1
  2. Network and RPC (default: sepolia on a public RPC): edit /etc/policy-engine/env, e.g.
       POLICY_NETWORK=sepolia
       POLICY_RPC_URL=https://...
     then: sudo systemctl restart policy-engine
  3. Open the wallet and add a wallet (it asks for the policy password set above):
       wallet
       > add wallet savings ~/.foundry/keystores/<account>
     The keystore is copied to the engine still encrypted; you can delete your copy after.$STEP4
  An existing store moves in with its pepper, which the policy password can't be checked
  without (then run this script again, to set its access mode):
       sudo install -o $ENGINE_USER -g $ENGINE_USER -m 0600 <store.json> $HOME_DIR/.config/policy-engine/store.json
       sudo install -o $ENGINE_USER -g $ENGINE_USER -m 0600 <pepper> $HOME_DIR/.config/policy-engine/pepper
DONE
