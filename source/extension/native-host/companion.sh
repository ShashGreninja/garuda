#!/usr/bin/env bash
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
host=/usr/local/bin/wallet-host
service=policy-engine.service
anvil_service=ef-wallet-anvil.service
anvil_bin=/usr/local/lib/ef-wallet/anvil
registration=com.ef.wallet
marker=/opt/ef-pipeline/extension-companion-build

case ${1:-} in
  install)
    [[ $EUID != 0 ]] || { echo "Run as your Ubuntu login user. The installer invokes sudo." >&2; exit 1; }
    [[ -d /run/systemd/system ]] || { echo "Start Ubuntu with systemd enabled and then rerun the installer." >&2; exit 1; }
    id=$(<"$here/extension-id")
    [[ $id =~ ^[a-p]{32}$ ]] || { echo "The companion package has an invalid extension ID." >&2; exit 1; }
    sudo "$here/policy-engine/scripts/setup-engine-user.sh" --mode setgid --packaged-browsers "${2:-$here/foundry/cast}"
    sudo install -o root -g pe-clients -m 2750 "$here/policy-engine/bridge/target/release/wallet-host" "$host"
    sudo setfacl -m "u:$(id -un):rx" "$host"
    sudo install -o root -g root -m 0644 "$here/BUILD" "$marker"
    "$here/extension/native-host/install.sh" --id "$id" --host "$host"
    ;;
  uninstall)
    [[ $EUID != 0 ]] || { echo "Run as your Ubuntu login user. The installer invokes sudo." >&2; exit 1; }
    [[ -f $marker ]] || { echo "No packaged companion installed." >&2; exit 1; }
    # Same check as install.sh, so uninstall removes whichever registration install made.
    if grep -qi microsoft /proc/version 2>/dev/null && command -v powershell.exe >/dev/null; then
      ps1=$(wslpath -w "$here/extension/native-host/install.ps1")
      powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$ps1" -Uninstall
    else
      rm -f -- "$HOME/.config/google-chrome/NativeMessagingHosts/$registration.json"
    fi
    sudo systemctl disable --now "$service"
    if [[ -f /etc/systemd/system/$anvil_service ]]; then
      sudo systemctl disable --now "$anvil_service"
      sudo rm -f -- "/etc/systemd/system/$anvil_service" "$anvil_bin"
    fi
    sudo rm -f -- "$host" /usr/local/bin/wallet /usr/local/bin/policy-engine "/etc/systemd/system/$service"
    sudo rm -rf -- /opt/ef-pipeline
    sudo systemctl daemon-reload
    echo "Companion removed. Wallets, history, and settings are available for reinstall."
    ;;
  *) echo "Usage: $0 install [path/to/cast] | uninstall" >&2; exit 2 ;;
esac
