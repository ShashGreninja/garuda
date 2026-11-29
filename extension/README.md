# AI Wallet browser extension

A Chrome side panel for the policy-engine wallet. It does the same job as the `wallet` TUI with a chat window instead of a terminal.

The extension doesn't hold keys, passwords or model keys, and it doesn't build requests. It passes your text to a native-messaging host, `wallet-host` (`policy-engine/bridge/src/bin/wallet-host.rs`). Chrome starts the host when the panel opens. The host:

- runs the real CaMeL pipeline as a sandboxed child, the same way the TUI does;
- connects to the engine at `/run/policy-engine/engine.sock`.

```
side panel ──native messaging (stdio)──► wallet-host ──► engine.sock ──► policy-engine daemon
                                              │
                                              └──► python -I -m pipeline.serve  (Landlock sandbox)
```

## Setup (Linux)

You need the engine set up as for the TUI. See `SETUP.md` and `policy-engine/scripts/setup-engine-user.sh`.

### 1. Build the host

```bash
cd policy-engine/bridge
cargo build --release --bin wallet-host
```

`bridge` is a separate Cargo workspace with its own `Cargo.lock`. `wallet-host` compiles the wallet's `helper.rs`, `models.rs` and `trace.rs` in through `#[path]`, so it has the same sandbox, ownership check and model settings as the TUI.

### 2. Install it

There are two ways.

**Setgid mode** (the real security model):

```bash
sudo policy-engine/scripts/setup-engine-user.sh --mode setgid      # from the repo root; installs /opt/ef-pipeline
sudo install -o root -g pe-clients -m 2750 policy-engine/bridge/target/release/wallet-host /usr/local/bin/wallet-host
sudo setfacl -m "u:$USER:rx" /usr/local/bin/wallet-host
```

The host runs with the `pe-clients` group, so it can reach the socket. It starts the pipeline from the root-owned `/opt/ef-pipeline` under Landlock, and refuses to start it if the pipeline isn't owned by root.

**Demo mode** (no root, on a local anvil):

```bash
cp policy-engine/bridge/target/release/wallet-host ~/wallet-host
policy-engine/scripts/demo.sh                                        # keep it running
```

In demo mode the host runs the pipeline from this checkout (or `EF_PIPELINE_DIR`), so run `uv sync` first.

### 3. Load the extension

Open `chrome://extensions`, turn on Developer mode, click **Load unpacked** and select `extension/`.

The `key` in `manifest.json` pins the extension ID, so it's the same on every machine: `efbnkdiacejkfegcmcagkbiaeofljflh`. `native-host/check-id.sh` checks that every install file uses that ID.

### 4. Register the host with the browser

From the repo root:

```bash
extension/native-host/install.sh --mode setgid      # or --mode demo
```

This writes `~/.config/google-chrome/NativeMessagingHosts/com.ef.wallet.json`. That file tells Chrome where `wallet-host` is and that only this extension ID may start it. For other browsers, add `--browser chromium` or `--browser brave`.

In demo mode, the script writes a small wrapper that points the host at the newest `demo.sh` socket.

### 5. Choose the models

The host reads the same `models.json` format as the TUI, from `~/.config/wallet-extension/models.json`. With no file, the planner runs on local Ollama.

For a quick local setup:

```bash
ollama pull qwen2.5:7b-instruct
extension/native-host/install.sh --mode setgid --local-model qwen2.5:7b-instruct
```

The `--local-model` flag writes `~/.config/wallet-extension/ollama_model`. A remote planner (OpenRouter) is set in `models.json`, and its key file goes beside it.

### 6. Open it

Reload the extension and open the side panel. If it stays disconnected, the host log says why: `~/.local/state/ef-wallet/wallet-host.log`.

## Talking to it

Write what you want in plain words, for example:

- "pay rahul 0.01 for rent"
- "add payee zed 0x… then pay zed 0.01"
- "what's my balance and pay rahul 0.01"
- "how much did I spend this week"
- "if my balance is above 1 eth pay parth 0.01"

One message can hold several requests. Every payment still gets its own approval card.

The CLI's typed commands work as typed and never reach the model. Examples: `batch mode B`, `speed up 0x…`, `cancel 0x…`, `mandates`, `network ephemery`, `rpcs`, `tx 0x…`, `recent` and `set password`. Type `help`, or press the Commands chip, for the full list. The engine asks for the policy password, or shows a card, exactly as it does in the CLI.

## How it is built

| File | What it does |
|---|---|
| `panel.html`, `panel.js` | The chat. It shows what the engine sent and sends plain text and files. It builds no requests and never sees a password |
| `sessions.js`, `menu.js`, `cards.js` | The history sidebar, the wallet and settings pages, and the cards for engine answers |
| `approve.html`, `approve.js` | The approval window. It opens when the engine asks something and holds the only password fields. Closing it declines |
| `background.js` | Owns the one connection to the host (`chrome.runtime.connectNative("com.ef.wallet")`), keeps saved conversations, and passes answers on only from the approval window |
| `ui.css`, `icons.js`, `theme.js`, `fonts/`, `icons/` | The design system, the icon set, and the early theme script that avoids a flash of the wrong theme. Inter is under the SIL OFL, and its licence is in `fonts/` |
| `native-host/install.sh` | Registers the host with the browser |
| `native-host/check-id.sh` | Checks that install files use the ID from the manifest's `key` |
| `native-host/install.ps1` | Registers a host running in WSL with Windows Chrome. WSL isn't a supported target; this is kept for development |
| `native-host/mock_pipeline.py` | The old rule-based stand-in for the pipeline. The host no longer uses it |
| `design/` | Older static mocks |
| `RED-TEAM.md` | Attacks tried against the extension and host |

### What the host allows

The host accepts these from the browser:

- `hello` and `user_text`;
- a short list of reads;
- answers to questions the engine has open;
- `admin` operations, which it passes to the engine unchanged (D123).

It never forwards `submit` or `sequence` from the browser. Those come only from the pipeline, after the release gate. The host keeps one pipeline turn open at a time and holds your next message until that turn is done (D125, D126).

For an if/else, the pipeline gets only the one value it compares, never the rows behind it, and the model never sees that value.

### The WebSocket bridge

`policy-engine/bridge/src/main.rs` is an older WebSocket bridge (`ws://127.0.0.1:8787` → `engine.sock`). This panel doesn't use it, and it must not be installed on a user's machine.

## Removing it

- `rm ~/.config/google-chrome/NativeMessagingHosts/com.ef.wallet.json` (or the Chromium or Brave path)
- Remove the extension in `chrome://extensions`.
