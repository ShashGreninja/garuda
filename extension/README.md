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
     Install the stand-in pipeline root-owned, so the helper can't rewrite itself:
     `sudo install -D -o root -g root -m 0644 ../extension/native-host/mock_pipeline.py /usr/local/lib/ef-wallet/mock_pipeline.py`.
   - **Demo (no root):** `cp bridge/target/release/wallet-host ~/wallet-host` and
     `cp ../extension/native-host/mock_pipeline.py ~/mock_pipeline.py`, then keep `bash scripts/demo.sh` running.
   - The model key goes in `~/.config/ef-wallet/groq_key` (or `GROQ_API_KEY`). Only the host reads it.
2. Chrome: `chrome://extensions` → Developer mode → **Load unpacked** → select `extension/`. Copy the extension ID.
3. PowerShell, from the repo root:
   ```powershell
   powershell -ExecutionPolicy Bypass -File extension\native-host\install.ps1 -ExtensionId <ID> -Mode setgid
   ```
   Use `-Mode demo` for the demo setup. Add `-Distro <name>` if you have several WSL distros.
4. Reload the extension and open the side panel.

## How it is built

- `panel.html`, `panel.js`: the chat. It shows what the engine sent and sends plain text and files. It builds no requests and never sees a password.
- `sessions.js`, `menu.js`, `cards.js`: the history sidebar, the wallet and settings pages, and the cards for what the engine answered.
- `approve.html`, `approve.js`: the approval window. It opens when the engine asks something and holds the only password fields. Closing it declines.
- `background.js`: owns the one connection to the host, keeps the saved conversations, and passes answers on only from the approval window.
- `native-host/mock_pipeline.py`: a stand-in for the real pipeline, started by the host. It has no network, key or socket; the host makes the model call and stamps `requested_at` itself.
- `ui.css`, `icons.js`, `theme.js`: the design system (lavender and emerald, light and dark), the icon set, and the early theme script that stops a flash of the wrong theme. `fonts/` holds Inter (SIL OFL, licence beside it) and `icons/` the toolbar icons. `design/` holds older static mocks.

The host (`wallet-host`) accepts `hello`, `user_text`, a short list of reads, answers to questions the engine has open, and `admin` ops. It passes admin ops to the engine unchanged (D123), and the engine asks for the policy password or an approval card where it would for the CLI. It never forwards `submit` or `sequence` from the browser.

The WebSocket bridge no longer works with this panel; it is kept for other dev tools.

Remove with: `reg delete "HKCU\Software\Google\Chrome\NativeMessagingHosts\com.ef.wallet" /f`