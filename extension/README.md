# AI Wallet browser extension

Chrome side panel for the policy-engine wallet. It talks to `engine.sock` through a native-messaging host (`policy-engine/bridge/src/bin/wallet-host.rs`). The host runs on Linux, or inside WSL on Windows, where Chrome starts it through `wsl.exe`. Dev-mode alternative: the WebSocket bridge (`policy-engine/bridge/src/main.rs`).

## Setup (Linux, or Windows + WSL)

1. Build and start the engine (in WSL on Windows):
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
2. Chrome: `chrome://extensions` → Developer mode → **Load unpacked** → select `extension/`. The manifest's `key` pins the extension ID, so it is the same on every machine. The install scripts derive the ID from that key; `chrome://extensions` should show `efbnkdiacejkfegcmcagkbiaeofljflh`.
3. Register the host, from the repo root (in WSL on Windows):
   ```bash
   extension/native-host/install.sh --mode setgid
   ```
   Use `--mode demo` for the demo setup. On Linux the script writes `~/.config/google-chrome/NativeMessagingHosts/com.ef.wallet.json`; add `--browser chromium` or `--browser brave` for those browsers. In WSL it calls `install.ps1`, which registers the host in the Windows registry. You can also run that one from PowerShell:
   ```powershell
   powershell -ExecutionPolicy Bypass -File extension\native-host\install.ps1 -Mode setgid
   ```
   Add `-Distro <name>` if you have several WSL distros.
4. Optional: a local model for when Groq's free quota runs out (about 85 messages a day). Install [ollama](https://ollama.com), then:
   ```bash
   ollama pull qwen2.5:7b-instruct
   extension/native-host/install.sh --mode setgid --local-model qwen2.5:7b-instruct
   ```
   The host then answers with that model whenever Groq says the limit is used up. `WALLET_LLM=ollama` in the host's environment uses it for every message.
5. Reload the extension and open the side panel. If it stays disconnected, the host log at `~/.local/state/ef-wallet/wallet-host.log` (inside WSL on Windows) says why.

## Talking to it

Write what you want in plain words: "pay rahul 0.01 for rent", "add payee zed 0x… then pay zed 0.01", "what's my balance and pay rahul 0.01", "how much did I spend this week", "if my balance is above 1 eth pay parth 0.01". One message can hold several requests. Dependent ones run in order as one engine `sequence`; independent ones run one after another, and each payment still gets its own approval card.

The CLI's commands work as typed and never go to the model: `batch mode B`, `speed up 0x…`, `cancel 0x…`, `remove tag rent`, `watchdog off`, `mandates`, `pause mandate 3`, `fund deposit 0.1`, `network ephemery`, `rpcs`, `rpc add <network> <name> <url>`, `tx 0x…`, `recent`, `responses`, `set password` and the rest. Type `help`, or press the Commands chip, for the list. The engine asks for the policy password or shows a card for these exactly as it does in the CLI.

## How it is built

- `panel.html`, `panel.js`: the chat. It shows what the engine sent and sends plain text and files. It builds no requests and never sees a password.
- `sessions.js`, `menu.js`, `cards.js`: the history sidebar, the wallet and settings pages, and the cards for what the engine answered.
- `approve.html`, `approve.js`: the approval window. It opens when the engine asks something and holds the only password fields. Closing it declines.
- `background.js`: owns the one connection to the host, keeps the saved conversations, and passes answers on only from the approval window.
- `native-host/mock_pipeline.py`: the assistant, a stand-in for the real pipeline, started by the host. It reads typed commands by fixed rules and sends everything else to the model through the host. It has no network, key or socket; the host makes the model call and stamps `requested_at` itself.
- `native-host/install.sh`, `native-host/install.ps1`: register the host with Chrome on Linux, or on Windows for a host in WSL.
- `ui.css`, `icons.js`, `theme.js`: the design system (lavender and emerald, light and dark), the icon set, and the early theme script that stops a flash of the wrong theme. `fonts/` holds Inter (SIL OFL, licence beside it) and `icons/` the toolbar icons. `design/` holds older static mocks.

The host (`wallet-host`) accepts `hello`, `user_text`, a short list of reads, answers to questions the engine has open, and `admin` ops. It passes admin ops to the engine unchanged (D123), and the engine asks for the policy password or an approval card where it would for the CLI. It never forwards `submit` or `sequence` from the browser. From the assistant it takes requests, a `sequence`, typed admin ops and a few reads, one open at a time, and holds your next message until the assistant is done (D125, D126). For an if/else the assistant gets only the one value it compares, never the rows, and the model never sees it.

The WebSocket bridge no longer works with this panel; it is kept for other dev tools.

## Removing it

- Linux: `rm ~/.config/google-chrome/NativeMessagingHosts/com.ef.wallet.json`
- Windows: `reg delete "HKCU\Software\Google\Chrome\NativeMessagingHosts\com.ef.wallet" /f`
