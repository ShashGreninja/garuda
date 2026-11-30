# AI Wallet browser extension

This is the Chrome side panel for the policy-engine wallet. It is the second front end, next to the terminal `wallet`. It talks to `engine.sock` only through a native-messaging host, `wallet-host` (`policy-engine/bridge/src/bin/wallet-host.rs`). The host starts the same sandboxed CaMeL pipeline that the terminal wallet runs, sends the requests the pipeline releases to the engine, and passes the engine's questions to the approval window. On Linux the host runs directly. On Windows it runs inside WSL, and Chrome starts it through `wsl.exe`. The protocol and the model settings are in [docs/policy-engine/EXTENSION-CAMEL.md](../docs/policy-engine/EXTENSION-CAMEL.md).

## Setup (Linux, or Windows + WSL)

1. Build the engine, the host and the pipeline (in WSL on Windows):
   ```bash
   cd policy-engine && cargo build --release
   cd bridge && cargo build --release --bin wallet-host
   cd ../.. && uv sync --extra cpu
   uv run python -m pipeline.injection.download      # the injection classifier, needed for attached files
   ```
   - **Real setgid mode:** run `sudo scripts/setup-engine-user.sh --mode setgid` from `policy-engine/`. It installs the engine and a root-owned copy of the pipeline in `/opt/ef-pipeline`, and the host runs that copy in this mode. Then install the host with `sudo install -o root -g pe-clients -m 2750 bridge/target/release/wallet-host /usr/local/bin/wallet-host` and give your user access with `sudo setfacl -m "u:$USER:rx" /usr/local/bin/wallet-host`.
   - **Demo (no root):** copy the host with `cp bridge/target/release/wallet-host ~/wallet-host`, then keep `bash scripts/demo.sh` running. The host runs the pipeline from this checkout's `.venv`, or from the one `EF_PIPELINE_DIR` points to.
2. Pick the models. The host reads `~/.config/wallet-extension/models.json`, or `$XDG_CONFIG_HOME/wallet-extension/` if that is set. The file is separate from the terminal wallet's settings:
   ```json
   {
     "planner": {"provider": "ollama", "model": "qwen2.5:7b-instruct"},
     "extractor": null
   }
   ```
   `extractor: null` uses the Planner's settings for both. Without the file, the host uses local Ollama with `qwen2.5:7b-instruct`, or the model that `install.sh --local-model <tag>` saved. Put a remote provider's key in `<provider>.key` in the same folder, or in the provider's environment variable, which takes priority. Reopen the side panel after you edit the file.
3. Chrome: `chrome://extensions` → Developer mode → **Load unpacked** → select `extension/`. The manifest's `key` pins the extension ID, so it is the same on every machine. The install scripts derive the ID from that key; `chrome://extensions` should show `efbnkdiacejkfegcmcagkbiaeofljflh`.
4. Register the host, from the repo root (in WSL on Windows):
   ```bash
   extension/native-host/install.sh --mode setgid
   ```
   Use `--mode demo` for the demo setup (`--host /absolute/path/to/wallet-host` if the binary isn't `~/wallet-host`). On Linux the script writes `~/.config/google-chrome/NativeMessagingHosts/com.ef.wallet.json`; add `--browser chromium` or `--browser brave` for those browsers. In WSL it calls `install.ps1`, which registers the host in the Windows registry. You can also run that one from PowerShell:
   ```powershell
   powershell -ExecutionPolicy Bypass -File extension\native-host\install.ps1 -Mode setgid
   ```
   Add `-Distro <name>` if you have several WSL distros.
5. Reload the extension and open the side panel. If it stays disconnected, the host log at `~/.local/state/ef-wallet/wallet-host.log` (inside WSL on Windows) says why.

## Talking to it

Type what you want in plain words, for example: "pay rahul 0.01 for rent", "add payee zed 0x… then pay zed 0.01", "what's my balance and pay rahul 0.01", "how much did I spend this week", or "if my balance is above 1 eth pay parth 0.01". Everything you type goes to the pipeline, which plans it the same way it does for the terminal wallet. One message can hold several requests, and each payment still gets its own approval card. To attach invoices, use the attach button: up to 8 files, 600 KB in all. The pipeline checks them for hidden instructions before any model reads them.

The menu's buttons cover batch mode, mandates, deposits, clearing pending payments, the watchdog, removing a tag and RPC providers. Each button sends a fixed request. The engine then asks for the policy password, a confirmation or an approval card, exactly as it does in the terminal.

## How it is built

- `panel.html`, `panel.js`: the chat. It shows what the engine sent, and it sends plain text and files. It builds no requests and never sees a password.
- `sessions.js`, `menu.js`, `cards.js`: the history sidebar, the wallet and settings pages, and the cards that show the engine's answers.
- `approve.html`, `approve.js`: the approval window. It opens when the engine or the pipeline asks something, and it holds the only password fields. Closing it declines.
- `background.js`: owns the one connection to the host, keeps saved conversations, and passes answers on only from the approval window.
- `native-host/install.sh`, `native-host/install.ps1`: register the host with Chrome on Linux, or on Windows for a host in WSL.
- `ui.css`, `icons.js`, `theme.js`: the design system (lavender and emerald, light and dark), the icon set, and the early theme script that prevents a flash of the wrong theme. `fonts/` holds Inter (SIL OFL, licence beside it), and `icons/` holds the toolbar icons. `design/` holds older static mocks.

The host accepts `hello`, `user_text` (with its files), a short list of reads, menu actions, and answers to questions the engine has open. It never forwards `submit`, `sequence` or a raw `admin` message from the browser. It builds every request from a fixed template or from what the pipeline released, and it stamps `requested_at` itself. It runs the pipeline as its child, inside the wallet's Landlock sandbox (Extension D162). For an if/else, the host reads the one value the plan compares, so neither the pipeline nor the model ever sees it.

## Removing it

- Linux: `rm ~/.config/google-chrome/NativeMessagingHosts/com.ef.wallet.json`
- Windows: `reg delete "HKCU\Software\Google\Chrome\NativeMessagingHosts\com.ef.wallet" /f`
