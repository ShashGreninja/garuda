# AI Wallet browser extension

Chrome side panel for the policy-engine wallet. It talks to `engine.sock` through a native-messaging host (`policy-engine/bridge/src/bin/wallet-host.rs`) running in WSL. Dev-mode alternative: the WebSocket bridge (`policy-engine/bridge/src/main.rs`).

## Setup (Windows + WSL)

1. In WSL, build and start the engine:
   ```bash
   cd policy-engine && cargo build --release
   cd bridge && cargo build --release --bin wallet-host
   ```
   - **Real setgid mode:** `sudo scripts/setup-engine-user.sh --mode setgid` (from `policy-engine/`), then
     `sudo install -o root -g pe-clients -m 2750 bridge/target/release/wallet-host /usr/local/bin/wallet-host`
     and `sudo setfacl -m "u:$USER:rx" /usr/local/bin/wallet-host`.
   - **Demo (no root):** `cp bridge/target/release/wallet-host ~/wallet-host`, then keep `bash scripts/demo.sh` running.
2. Chrome: `chrome://extensions` → Developer mode → **Load unpacked** → select `extension/`. Copy the extension ID.
3. PowerShell, from the repo root:
   ```powershell
   powershell -ExecutionPolicy Bypass -File extension\native-host\install.ps1 -ExtensionId <ID> -Mode setgid
   ```
   Use `-Mode demo` for the demo setup. Add `-Distro <name>` if you have several WSL distros.
4. Reload the extension and open the side panel.

Remove with: `reg delete "HKCU\Software\Google\Chrome\NativeMessagingHosts\com.ef.wallet" /f`