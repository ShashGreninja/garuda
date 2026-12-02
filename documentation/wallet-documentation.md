# Wallet Architecture & System Integration

## Overview
The **Wallet** is the user-facing front end of the EthereumFoundation AI-assisted wallet. It ships in two forms—a Rust terminal UI (`policy-engine/wallet/`) and a Chrome side-panel extension (`extension/` + `policy-engine/bridge/`). Both front ends act as the strict **untrusted-to-trusted broker**: they host and sandbox the Python **CaMeL pipeline** (`pipeline/`), run local prompt-guard checks, relay released intents to the **Policy Engine** daemon over `/run/policy-engine/engine.sock`, and render deterministic approval cards so humans—never LLMs—authorize every sensitive action.

---

## Core Responsibilities & Security Design

- **Sandboxed Pipeline Hosting (`helper.rs`):** The wallet spawns `python -I -m pipeline.serve` over `stdin`/`stdout` (`PIPELINE-STDIO`) via `wallet --sandbox-exec`. Before `exec`, it drops `pe-clients` group privileges, clears the environment, isolates `HOME` and `TMPDIR` in a private `0700` session directory (cleaned on exit), and applies **Landlock** restrictions. In `setgid` mode, it verifies the `/opt/ef-pipeline/venv` install is root-owned and not group- or world-writable.
- **Strict Input Routing (`main.rs`, `pipeline.rs`, `guard.rs`):**
  - **Slash Commands (`/`):** Screen commands (`/help`, `/prefs`, `/export`, `/attach`) and quick reads are handled locally or parsed deterministically by `pipeline.rs` into `submit` intents. Plain natural language never hits the legacy mock parser.
  - **Natural Language:** Passes `guard::check` (which detects known injection/bypass patterns, hidden characters, and suspicious payloads, reporting strikes to the engine via `strike`) before reaching the sandboxed CaMeL child.
- **Deterministic UI & Password Handling (`panel.rs`, `home.rs`, `table.rs`, `editor.rs`):**
  - The TUI renders a **Home** overview (`home::getting_started`), a split **Card / History** side panel (`panel.rs`), and modal prompts (`approve`, `password`, `confirm`, `mode`, `stuck`) built strictly from engine-resolved fields.
  - Passwords (policy password and Foundry keystore passwords) are read without echo, sent once over `engine.sock`, and wiped from memory—never logged or exposed to any LLM.
  - History exports (`export.rs`) save CSV/JSON queries as `0600` files in `~/wallet-exports`.
- **Attachments (`main.rs`):** `/attach <file>` or `Ctrl+O` (up to 512 KiB total) copies files `0600` into the session directory and passes `attach` handles (`$docN`) to the pipeline. Raw file contents never enter the wallet's prompt context.

---

## Model Management, Onboarding & zkAPI Support

- **Per-Role Model Configuration (`models.rs`, `setup.rs`, `prefs.rs`):** Manages Planner (`P-LLM`) and Extractor (`Q-LLM`) settings in `~/.config/wallet/models.json` (`0600`), storing provider API keys separately in `0600` `<provider>.key` files (or environment variables). The **Preferences** card (`F6` / `/prefs`) configures default wallet, batching mode, recurring method, watchdog, pipeline reads, and per-role local/remote providers.
- **Guided Onboarding (`onboard.rs`):** On first run (no policy password or wallet), walks the user through setting up the policy password, wallets, payees, caps, network, and example prompts.
- **Private Inference via zkAPI (`zkapi.rs`, `server_manager.rs`, `zkapi_proxy.rs`, `zkapi_admin.rs`, `zkpanel.rs`):** When zkAPI mode is enabled, the wallet manages `zkapi-clientd` over Unix domain sockets, strips external provider keys from the pipeline config, routes LLM requests through a `0600` wallet-owned UDS proxy, and provides the `F7` zkAPI panel—gating deposits, withdrawals, top-ups, and returns behind the engine's `authorize` policy-password prompt.

---

## Interaction with the Rest of the Codebase

| Component | How the Wallet Interacts |
|---|---|
| **Policy Engine (`policy-engine/engine/`)** | Connects to `/run/policy-engine/engine.sock` (`engine-proto`). Sends `submit`, `sequence`, `query`, `answer`, `strike`, and `authorize` messages; renders `prompt` cards and `done` results. |
| **CaMeL Pipeline (`pipeline/`)** | Runs as a Landlock-sandboxed child process (`helper.rs`). The wallet relays allowed read `query` calls (`context`, `schema`, `recent` without results), evaluates `If`/`Cond` plan branches locally, and dispatches released `Reply` intents (`reply.rs`). |
| **Chrome Extension (`extension/`, `policy-engine/bridge/`)** | `wallet-host` (`bridge/src/bin/wallet-host.rs`) reuses the wallet's `helper.rs`, `models.rs`, and `trace.rs` to run the same sandboxed CaMeL child for Chrome's side panel (`panel.js`), session store (`sessions.js`), and isolated approval window (`approve.js`). |
| **External agents (`submit.rs`, `agent.rs`)** | `wallet submit PLAN.json` checks a coding agent's plan file, opens a new terminal window running `wallet --run-plan`, which asks the user (`AskKind::AgentPlan`), runs the agent's script through the CaMeL child + engine approval card, and writes the outcome to a private `result.json` that `wallet submit` prints. |

