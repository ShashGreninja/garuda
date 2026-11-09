#!/usr/bin/env bash
# Builds winsol-bridge and registers it as Chrome's Native Messaging host `com.winsol.bridge`,
# allowed for one extension ID only. Creates $WINSOL_HOME (default ~/.winsol, mode 0700).
#
#   ./install.sh                       # WinSol's pinned ID (from extension/public/manifest.json "key")
#   ./install.sh <extension-id>        # another ID, e.g. if you changed the key
#   ./install.sh --uninstall
set -euo pipefail

PINNED_ID="lhnbannbljhjgckbfmjdlgjhjdfeghjo"
HOST_NAME="com.winsol.bridge"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

case "$(uname -s)" in
  Darwin) TARGETS=("$HOME/Library/Application Support/Google/Chrome/NativeMessagingHosts" "$HOME/Library/Application Support/Chromium/NativeMessagingHosts") ;;
  Linux) TARGETS=("$HOME/.config/google-chrome/NativeMessagingHosts" "$HOME/.config/chromium/NativeMessagingHosts") ;;
  *) echo "Only macOS and Linux are supported." >&2; exit 1 ;;
esac

if [[ "${1:-}" == "--uninstall" ]]; then
  for d in "${TARGETS[@]}"; do rm -f "$d/$HOST_NAME.json"; done
  echo "Removed the $HOST_NAME host manifests. ~/.winsol was left in place."
  exit 0
fi

EXT_ID="${1:-$PINNED_ID}"
if [[ ! "$EXT_ID" =~ ^[a-p]{32}$ ]]; then
  echo "That doesn't look like a Chrome extension ID (32 letters a-p)." >&2
  exit 1
fi

echo "Building winsol-bridge (release)…"
(cd "$HERE" && cargo build --release --quiet)
BIN="$HERE/target/release/winsol-bridge"

WINSOL_HOME="${WINSOL_HOME:-$HOME/.winsol}"
mkdir -p "$WINSOL_HOME"
chmod 700 "$WINSOL_HOME"

for d in "${TARGETS[@]}"; do
  # Only write into browsers that are installed (their profile folder exists).
  parent="$(dirname "$d")"
  [[ -d "$parent" ]] || continue
  mkdir -p "$d"
  cat > "$d/$HOST_NAME.json" <<EOF
{
  "name": "$HOST_NAME",
  "description": "WinSol bridge: forwards messages between the WinSol extension and the local pipeline and engine",
  "path": "$BIN",
  "type": "stdio",
  "allowed_origins": ["chrome-extension://$EXT_ID/"]
}
EOF
  chmod 644 "$d/$HOST_NAME.json"
  echo "Registered $HOST_NAME for chrome-extension://$EXT_ID/ in $d"
done

echo
echo "Done. Sockets: $WINSOL_HOME/pipeline.sock and $WINSOL_HOME/engine.sock (created when WinSol starts the bridge)."
echo "Tokens:  $WINSOL_HOME/pipeline.token and $WINSOL_HOME/engine.token (created on first start)."
