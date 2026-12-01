# Browser Extension & Native Bridge Architecture

## Overview
The **Browser Extension** (`extension/`) and its Rust **Native Messaging Bridge** (`policy-engine/bridge/`) provide a Chrome side-panel front end for the EthereumFoundation AI-assisted wallet. Like the terminal wallet, the extension never holds private keys, policy/keystore passwords, or LLM API keys, and it never constructs raw transactions. Instead, it communicates over Chrome Native Messaging (`stdio`) with **`wallet-host`**, which launches the sandboxed CaMeL pipeline, relays released intents to the Policy Engine (`engine.sock`), and routes all sensitive approvals into an isolated approval popup window.

---

## Architecture & Trust Boundaries

```text
Chrome Side Panel (panel.js) ──┐
                               ├── Native Messaging (stdio) ──► wallet-host (Rust)
Approval Window (approve.js) ──┘                                  ├──► python -I -m pipeline.serve (Landlock)
                                                                  └──► /run/policy-engine/engine.sock ──► policy-engine
```

- **Browser Extension (`extension/`):**
  - **Pinned Identity (`manifest.json`):** Uses a pinned manifest key (`efbnkdiacejkfegcmcagkbiaeofljflh`) so Chrome's native messaging allow-list (`com.ef.wallet.json` / Windows registry via `native-host/install.sh` & `install.ps1`) only permits this exact extension to launch `wallet-host`.
  - **Side Panel & Sessions (`panel.html`, `panel.js`, `sessions.js`, `menu.js`, `setup.js`, `theme.js`):** Provides the chat thread, onboarding flow, model/zkAPI settings, activity/history views (including CSV/JSON export), network/wallet switchers, file attachments, and typed-vs-pasted span tracking. Conversations and UI state are stored in profile-local `chrome.storage.local`—passwords and raw keystores are never persisted.
  - **Isolated Approval Window (`approve.html`, `approve.js`, `cards.js`):** Renders deterministic transaction cards, tag editors, speed-tier selectors, confirmation prompts, and the only password inputs (`policy password` and `keystore password`) from engine-resolved fields—never from LLM output.
  - **Background Service Worker (`background.js`):** Manages the native messaging port lifecycle to `wallet-host`, routes prompt/card events to the approval window, and enforces host/worker version compatibility.

- **Native Messaging Host (`policy-engine/bridge/src/bin/wallet-host.rs`, `camel.rs`):**
  - **Shared Security Core:** Compiles the terminal wallet's `helper.rs`, `models.rs`, and `trace.rs` directly via `#[path]`, inheriting the exact same `setgid` (`pe-clients`) socket access, `0700` session directory isolation, and Landlock sandboxing for `python -I -m pipeline.serve`.
  - **Allow-Listed Broker:** Validates every browser message, turns menu/settings actions into fixed-template `submit` intents, stamps `requested_at` and metadata, binds approval answers strictly to open engine prompts, and keeps separate model configuration under `~/.config/wallet-extension/models.json`.
  - **Cross-Platform WSL Support:** Runs natively on Linux or inside WSL on Windows (`wsl.exe` bridge), writing startup diagnostics to `~/.local/state/ef-wallet/wallet-host.log`.

---

## Interaction with the Rest of the Codebase

| Component | How the Extension & Bridge Interact |
|---|---|
| **Policy Engine (`policy-engine/engine/`)** | `wallet-host` connects to `/run/policy-engine/engine.sock` (`engine-proto`), forwards released `submit`/`sequence`/`query` payloads, relays `prompt` cards to `approve.js`, and returns `done` outcomes. |
| **CaMeL Pipeline (`pipeline/`)** | Launched by `wallet-host` (`camel.rs` + `helper.rs`) as a sandboxed child. `wallet-host` passes typed/pasted segments, attachments, and `models.json` config, evaluates `If`/`Cond` plan branches locally, and sends outcome codes back for follow-up turns. |
| **Terminal Wallet (`policy-engine/wallet/`)** | Shares `helper.rs`, `models.rs`, and `trace.rs` at compile time so both front ends enforce identical Landlock sandboxing, root-ownership checks in `setgid` mode, and `0600` key-file handling. |
| **zkAPI Inference (`zkapi-clientd`)** | Extension Settings and `wallet-host` support selecting zkAPI inference, checking component/funding status, and gating deposits/withdrawals/top-ups through the approval window and engine `authorize` prompt. |

