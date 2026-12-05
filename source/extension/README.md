# AI Wallet browser extension

A Chrome side panel for the policy-engine wallet. It is the second front end, next to the terminal `wallet`. It does the same job, but in a chat window instead of a terminal.

The extension doesn't hold keys, passwords or model keys, and it doesn't build requests. It passes your text to a native-messaging host, `wallet-host` (`policy-engine/bridge/src/bin/wallet-host.rs`). Chrome starts the host when the panel opens. The host:

- runs the same sandboxed CaMeL pipeline as the terminal wallet;
- sends the requests the pipeline releases to the engine at `engine.sock`;
- passes the engine's questions to the approval window.

```
side panel ──native messaging (stdio)──► wallet-host ──► engine.sock ──► policy-engine daemon
                                              │
                                              └──► python -I -m pipeline.serve  (Landlock sandbox)
```

On Linux the host runs directly. On Windows it runs inside WSL, and Chrome starts it through `wsl.exe`. The protocol and the model settings are in [reference/policy-engine/EXTENSION-CAMEL.md](../reference/policy-engine/EXTENSION-CAMEL.md).

The [user guide](../reference/policy-engine/EXTENSION-RELEASE.md) covers installing the packaged companion and loading the extension folder in Chrome.

## Setup (Linux, or Windows + WSL)

Set up the engine as you would for the terminal wallet. See the [service setup guide](../../docs/README.md#5-path-b-the-service). On Windows, run the commands below inside WSL.

### 1. Build the host and the pipeline

```bash
cd policy-engine && cargo build --release
cd bridge && cargo build --release --bin wallet-host
cd ../.. && uv sync
uv run python -m pipeline.injection.download      # the injection classifier, needed for attached files
```

`bridge` is a separate Cargo workspace with its own `Cargo.lock`. `wallet-host` compiles the wallet's `helper.rs`, `models.rs` and `trace.rs` in through `#[path]`, so it has the same sandbox, ownership check and model settings as the terminal wallet.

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

In demo mode the host runs the pipeline from this checkout's `.venv`, or from the one `EF_PIPELINE_DIR` points to.

### 3. Choose the models

The host reads `~/.config/wallet-extension/models.json`, or `$XDG_CONFIG_HOME/wallet-extension/` if that is set. The file is separate from the terminal wallet's settings:

```json
{
  "planner": {"provider": "openrouter", "model": "meta-llama/llama-3.3-70b-instruct"},
  "extractor": {"provider": "ollama", "model": "qwen2.5:7b-instruct"}
}
```

Without the file, the host uses the settings above. Use `install.sh --local-model <tag>` to pick a different Ollama model for the extractor. Set `extractor` to `null` to share the planner's settings. Enter the planner's API key in **Planner** at the top of **Settings**, or put it in `<provider>.key` in the same folder. The provider's environment variable, such as `OPENROUTER_API_KEY`, takes priority. Reopen the side panel after editing the file.

### 4. Load the extension

Open `chrome://extensions`, turn on Developer mode, click **Load unpacked** and select `extension/`.

The `key` in `manifest.json` pins the extension ID, so it's the same on every machine: `efbnkdiacejkfegcmcagkbiaeofljflh`. `native-host/check-id.sh` checks that every install file uses that ID.

### 5. Register the host with the browser

From the repo root:

```bash
extension/native-host/install.sh --mode setgid      # or --mode demo
```

On Linux this writes `~/.config/google-chrome/NativeMessagingHosts/com.ef.wallet.json`. That file tells Chrome where `wallet-host` is and that only this extension ID may start it. For other browsers, add `--browser chromium` or `--browser brave`. In demo mode, add `--host /absolute/path/to/wallet-host` if the binary isn't `~/wallet-host`.

In WSL the script calls `install.ps1`, which registers the host in the Windows registry. You can also run that one from PowerShell, adding `-Distro <name>` if you have several WSL distros:

```powershell
powershell -ExecutionPolicy Bypass -File extension\native-host\install.ps1 -Mode setgid
```

### 6. Open it

Reload the extension and open the side panel. If it stays disconnected, the host log says why: `~/.local/state/ef-wallet/wallet-host.log` (inside WSL on Windows).

![Garuda extension side panel with the savings wallet, Anvil network, and quick actions](../reference/images/extension-side-panel.png)

## Talking to it

Write what you want in plain words, for example:

- "pay rahul 0.01 for rent"
- "add payee zed 0x… then pay zed 0.01"
- "what's my balance and pay rahul 0.01"
- "how much did I spend this week"
- "if my balance is above 1 eth pay parth 0.01"

Everything you type goes to the pipeline, which plans it the same way it does for the terminal wallet. One message can hold several requests, and each payment still gets its own approval card.

Press Esc while the assistant is working to cancel the prompt. The panel shows "Request cancelled." and your next prompt starts a fresh session. Answer any open confirmation or payment card in the approval window.

To attach invoices, use the attach button: up to 8 files, 600 KB in all. The pipeline checks them for hidden instructions before any model reads them.

The menu's buttons cover batch mode, mandates, deposits, clearing pending payments, the watchdog, removing a tag and RPC providers. Each button sends a fixed request. The engine then asks for the policy password, a confirmation or an approval card, exactly as it does in the terminal.

The gear opens five tabs. Use **Payments** for Recurring, Payees, Requests and Payment defaults. **Wallet** includes RPC providers for the active network. The URL field is masked and goes straight to the host and engine. Adding a provider requires the policy password and a chain-ID check.

Choose a wallet and network, then configure Planner, Extractor and Filtering. Save model changes on that screen before continuing to Privacy. To run setup again from chat, open **Settings → Onboarding → Run setup again**.

The theme button in the chat header cycles through Dark, Light and System. The **A** beside the sun or moon means the panel follows your system appearance.

**Payments → Recurring** includes every saved wallet, even when it has no active schedule. You can withdraw part of a deposit or withdraw it all with the executor gas. **Analytics** shows recent payments and has sections to inspect activity or download history. In **Settings → Wallet security**, you can change the policy password or clear a session flag. The engine asks for the current password when needed. **Commands** opens Help in Settings.

**Filtering** checks attachments, web pages and pasted text for suspicious instructions. Choose Regular, Enhanced (the default) or Maximum in setup or Settings. After changing the level, reattach any files you want to use in chat.

In **Privacy**, Regular uses direct connections for chain traffic and remote models. Enhanced routes both through Tor. Maximum routes chain traffic through Tor and uses zkAPI for inference. Move the slider to compare modes, then select **Apply** to change routing. Turning off Chain Tor requires the policy password.

In Maximum, expand the client or funding section to check the client or review a quote. For a withdrawal or return, enter an address or choose a saved wallet or payee. For first funding, open setup in the terminal and leave it open while using its client from the panel. Handle one funding operation at a time. The policy password is required to open setup or recovery and to approve a quote. Top-up withdraws first. Review and approve the deposit separately. Returning all public ETH shows the amount after the estimated fees on the approval card.

The screenshots show a balance check and payment approval with demo Anvil data.

![Garuda chat showing a savings wallet balance of 100 test ETH](../reference/images/extension-balance.png)

![Extension approval window for a 0.01 ETH test payment](../reference/images/extension-approval.png)

## How it is built

| File | What it does |
|---|---|
| `panel.html`, `panel.js` | The chat. It shows what the engine sent and sends plain text and files. It builds no requests and never sees a password |
| `sessions.js`, `menu.js`, `cards.js` | The history sidebar, the wallet and settings pages, and the cards for engine answers |
| `approve.html`, `approve.js` | The approval window. It opens when the engine or the pipeline asks something and holds the only password fields. Closing it declines |
| `background.js` | Owns the one connection to the host (`chrome.runtime.connectNative("com.ef.wallet")`), keeps saved conversations, and passes answers on only from the approval window |
| `ui.css`, `icons.js`, `theme.js`, `fonts/`, `icons/` | The design system (lavender and emerald, light and dark), the icon set, and the early theme script that avoids a flash of the wrong theme. Inter is under the SIL OFL, and its licence is in `fonts/` |
| `native-host/install.sh` | Registers the host with the browser |
| `native-host/install.ps1` | Registers a host running in WSL with Windows Chrome |
| `native-host/check-id.sh` | Checks that install files use the ID from the manifest's `key` |
| `design/` | Older static mocks |
| `tests/` | The JavaScript tests (`node --test extension/tests/*.test.js`) |
| `RED-TEAM.md` | Attacks tried against the extension and host |

### What the host allows

The host accepts these from the browser:

- `hello` and `user_text` (with its files);
- a short list of reads;
- menu actions;
- answers to questions the engine has open.

It never forwards `submit`, `sequence` or a raw `admin` message from the browser. It builds every request from a fixed template or from what the pipeline released, and it stamps `requested_at` itself. It runs the pipeline as its child, inside the wallet's Landlock sandbox (Extension D162).

For an if/else, the host reads the one value the plan compares, so neither the pipeline nor the model ever sees it.

## Removing it

- Linux: `rm ~/.config/google-chrome/NativeMessagingHosts/com.ef.wallet.json` (or the Chromium or Brave path)
- Windows: `reg delete "HKCU\Software\Google\Chrome\NativeMessagingHosts\com.ef.wallet" /f`
- Remove the extension in `chrome://extensions`.
