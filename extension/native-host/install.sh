#!/usr/bin/env bash
# Register the com.ef.wallet native-messaging host with Chrome. Works on Linux and in WSL
# (in WSL it runs install.ps1 so Windows Chrome launches the host through wsl.exe).
#   setgid: extension/native-host/install.sh [--mode setgid] [--host /usr/local/bin/wallet-host]
#   demo:   extension/native-host/install.sh --mode demo [--host ~/wallet-host]
# Options: --id <extension id> (default: derived from the `key` in extension/manifest.json), --browser chrome|chromium|brave,
#          --local-model <ollama tag> (answer with that local model when Groq's quota is used up, D128)
set -euo pipefail

# The ID Chrome gives the extension is a function of the public `key` in manifest.json: SHA-256 of
# the DER key, first 16 bytes, each hex digit mapped 0-f to a-p. Deriving it here keeps the manifest
# the one place the ID comes from, so the host's allowed_origins can't drift from it.
HERE=$(dirname "$(readlink -f "$0")")
ID=""
if KEY=$(sed -n 's/.*"key": *"\([^"]*\)".*/\1/p' "$HERE/../manifest.json" 2>/dev/null) && [[ -n $KEY ]]; then
  ID=$(printf '%s' "$KEY" | base64 -d 2>/dev/null | sha256sum | head -c 32 | tr '0-9a-f' 'a-p')
fi
MODE=setgid
HOSTBIN=""
BROWSER=chrome
LOCAL=""
while [[ $# -gt 0 ]]; do
  case $1 in
    --id) ID=$2; shift 2 ;;
    --mode) MODE=$2; shift 2 ;;
    --host) HOSTBIN=$2; shift 2 ;;
    --browser) BROWSER=$2; shift 2 ;;
    --local-model) LOCAL=$2; shift 2 ;;
    *) echo "unknown argument $1" >&2; exit 1 ;;
  esac
done
[[ $ID =~ ^[a-p]{32}$ ]] || { echo "No extension ID: manifest.json has no usable \`key\`. Pass --id (32 letters a to p), the ID shown in chrome://extensions." >&2; exit 1; }
echo "Extension ID: $ID (from extension/manifest.json; it should match chrome://extensions)"

if [[ -n $LOCAL ]]; then
  [[ $LOCAL =~ ^[A-Za-z0-9._:/-]{1,128}$ ]] || { echo "--local-model is an ollama tag, like qwen2.5:7b-instruct" >&2; exit 1; }
  mkdir -p "$HOME/.config/ef-wallet"
  (umask 077 && printf '%s\n' "$LOCAL" >"$HOME/.config/ef-wallet/ollama_model")
  echo "Local model: $LOCAL (ollama on 127.0.0.1:11434; run: ollama pull $LOCAL)"
fi

# Inside WSL the browser runs on Windows: hand over to install.ps1, which registers the host
# in the Windows registry and launches it through wsl.exe in this distro.
if grep -qi microsoft /proc/version 2>/dev/null && command -v powershell.exe >/dev/null; then
  PS1=$(wslpath -w "$(dirname "$(readlink -f "$0")")/install.ps1")
  ARGS=(-ExtensionId "$ID" -Mode "$MODE")
  [[ -n ${WSL_DISTRO_NAME:-} ]] && ARGS+=(-Distro "$WSL_DISTRO_NAME")
  [[ -n $HOSTBIN ]] && ARGS+=(-HostPath "$HOSTBIN")
  [[ $BROWSER == chrome ]] || echo "warning: --browser is ignored on Windows (Chrome only)" >&2
  exec powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$PS1" "${ARGS[@]}"
fi

case $BROWSER in
  chrome) DIR=$HOME/.config/google-chrome/NativeMessagingHosts ;;
  chromium) DIR=$HOME/.config/chromium/NativeMessagingHosts ;;
  brave) DIR=$HOME/.config/BraveSoftware/Brave-Browser/NativeMessagingHosts ;;
  *) echo "--browser is chrome, chromium or brave" >&2; exit 1 ;;
esac
mkdir -p "$DIR"

if [[ $MODE == setgid ]]; then
  PATH_IN_MANIFEST=${HOSTBIN:-/usr/local/bin/wallet-host}
  [[ -x $PATH_IN_MANIFEST ]] || echo "warning: $PATH_IN_MANIFEST is missing or not executable" >&2
  [[ -g $PATH_IN_MANIFEST ]] || echo "warning: $PATH_IN_MANIFEST is not setgid, it won't reach the socket" >&2
  [[ -f /usr/local/lib/ef-wallet/mock_pipeline.py ]] || echo "warning: the assistant isn't installed at /usr/local/lib/ef-wallet/mock_pipeline.py (see extension/README.md)" >&2
elif [[ $MODE == demo ]]; then
  BIN=${HOSTBIN:-$HOME/wallet-host}
  [[ -f $HOME/mock_pipeline.py ]] || echo "warning: copy extension/native-host/mock_pipeline.py to ~/mock_pipeline.py" >&2
  WRAP=$HOME/.local/share/ef-wallet/wallet-host-demo.sh
  mkdir -p "$(dirname "$WRAP")"
  # The newest demo engine's socket (scripts/demo.sh), and the assistant copied to the home folder.
  cat >"$WRAP" <<EOF
#!/bin/sh
WALLET_SOCKET=\$(ls -dt "\${TMPDIR:-/tmp}"/wallet-demo.*/engine.sock 2>/dev/null | head -1) \\
WALLET_PIPELINE=\$HOME/mock_pipeline.py exec "$BIN" "\$@"
EOF
  chmod 755 "$WRAP"
  PATH_IN_MANIFEST=$WRAP
else
  echo "--mode is setgid or demo" >&2; exit 1
fi

cat >"$DIR/com.ef.wallet.json" <<EOF
{
  "name": "com.ef.wallet",
  "description": "AI Wallet native host",
  "path": "$PATH_IN_MANIFEST",
  "type": "stdio",
  "allowed_origins": ["chrome-extension://$ID/"]
}
EOF
echo "Installed ($MODE mode): $DIR/com.ef.wallet.json -> $PATH_IN_MANIFEST"
echo "Reload the extension in chrome://extensions and reopen the side panel. Host log: ~/.local/state/ef-wallet/wallet-host.log"
