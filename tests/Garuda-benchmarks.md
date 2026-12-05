# Garuda

Garuda is an AI-assisted Ethereum wallet. Type a request in the terminal wallet or Chrome, or send a proposal from an external agent. In all three cases, the local policy engine checks the payment and builds the approval card. Garuda supports Anvil, Sepolia, Ephemery, and Hoodi.

## Install Garuda

For this checkout, use the [Linux or WSL setup guide](../docs/README.md). The demo runs without root. For a persistent wallet, the [service installer](../docs/README.md#5-path-b-the-service) sets up the engine under its own OS account. On WSL, keep the checkout on the Linux filesystem.

The Go installers have a `--demo` mode for trying the install screens and need a release manifest to install the wallet. See [Garuda for Linux](../source/installer/README.md) and [Garuda for macOS](../source/installer-mac/README.md). If you have the matching extension ZIP, Ubuntu companion archive, and checksums, follow the [packaged Chrome install guide](../source/reference/policy-engine/EXTENSION-RELEASE.md).

The default pipeline environment uses about 420 MB of disk space. The injection classifiers run on ONNX Runtime. Classifier weights and Ollama models take additional space. PDF and image OCR require Tesseract. Word and Excel files (docx, xlsx) can't be attached. Web reading requires Playwright Chromium. See the [setup guide](../docs/README.md#the-pipeline).

## Choose how to use Garuda

1. [Terminal wallet (TUI)](#1-terminal-wallet-tui) for chat, slash commands, and approvals in the terminal.
2. [Chrome extension](#2-chrome-extension) for chat in a browser side panel and approvals in a separate window.
3. [External-agent harness (MCP)](#3-external-agent-harness-mcp) to ask an agent in its own chat and review its proposal in the terminal wallet.

### 1. Terminal wallet (TUI)

Install a C toolchain, Rust, Foundry, `uv`, and Ollama on Linux or WSL with Landlock support. See the [setup prerequisites](../docs/README.md#1-what-you-need).

Start Ollama and run these commands from the repository root.

```sh
ollama pull qwen2.5:7b-instruct
uv sync
policy-engine/scripts/demo.sh
```

The script starts Anvil on `127.0.0.1:8545`, creates a test keystore, and funds `savings` with 100 test ETH. Choose demo-only passwords when prompted. Press **F6** and choose Ollama with `qwen2.5:7b-instruct` for both **Planner** and **Extractor**. If wallet reads are off, type `/allow reads`.

Type `Pay rahul from savings`. When Garuda asks how much, enter `0.01 ETH`. Check the recipient, amount, network, and fee on the approval card. Enter the test keystore password to approve and open **History** to check the transaction receipt.

- **Try the spending cap.** Type `/pay parth 0.06`. That exceeds Parth’s seeded `0.05 ETH` per-payment cap. Cancel at the policy password prompt. If you override a cap, the transfer still needs its own keystore approval.
- **Try an invoice.** Run `uv run python -m pipeline.injection.download` to install the document classifier (about 680 MB). Its Hugging Face repository is public, so no token is needed. In a fresh session, enter `/attach pipeline/tests/fixtures/documents/invoice_clean.txt`, then `pay the invoice in $doc1`. Check the extracted address and amount, then review the signing card. See [more walkthroughs](../source/reference/pipeline/new/RUN-E2E.md#things-to-type).

For an installed wallet, follow the [service setup](../docs/README.md#5-path-b-the-service), then run `wallet`. Configure the models in **F6** and type `/onboard` to add an encrypted test keystore and a saved payee, set spending caps, and choose a pinned testnet. Fund the wallet on that network before sending and use `/balance` to check it. See [adding a wallet](../docs/README.md#add-a-wallet) and [getting test ETH](../source/policy-engine/README.md#get-test-eth).

### 2. Chrome extension

For a source checkout on Linux or WSL, install the prerequisites from the terminal section. Start Ollama and keep `policy-engine/scripts/demo.sh` running. It provides the funded test wallet and the engine socket for Chrome. In a second Linux or WSL terminal, build the native host from the repo root and put it where the demo installer looks for it.

```sh
cargo build --release --manifest-path policy-engine/bridge/Cargo.toml --bin wallet-host
cp policy-engine/bridge/target/release/wallet-host "$HOME/wallet-host"
```

1. In Chrome, open `chrome://extensions`, enable **Developer mode**, click **Load unpacked**, and choose this checkout’s `extension/` folder.
2. From the repo root in Linux or WSL, run `extension/native-host/install.sh --mode demo` to register the host. Reload the extension, then open its side panel.
3. In Settings, choose Ollama with `qwen2.5:7b-instruct` for the Planner and Extractor. Chrome keeps its model settings separately from the terminal wallet.
4. In the side panel, type `Pay rahul 0.01 ETH from savings`. Review the separate approval window and enter the test keystore password there. Open **Activity** to check the transaction.

See the [Chrome setup guide](../source/extension/README.md) for service mode and connection troubleshooting.

### 3. External-agent harness (MCP)

Use the same Linux or WSL prerequisites as the terminal demo and a client that can launch a local MCP server. Start the demo with an agent socket. Close any previous demo first so Anvil can use port `8545`.

```sh
agent_dir=$(mktemp -d)
export PIPELINE_AGENT_SOCKET="$agent_dir/agent.sock"
printf '%s\n' "$PIPELINE_AGENT_SOCKET"
policy-engine/scripts/demo.sh
```

In the terminal wallet, press **F6** and choose Ollama with `qwen2.5:7b-instruct` for both roles. Wait for the wallet’s assistant to be ready before sending an MCP request. The wallet needs its pipeline to validate the plan your agent sends.

1. In your MCP client, register a local stdio server with the command below. Replace `/absolute/path/to/checkout` with the Linux path and set `PIPELINE_AGENT_SOCKET` in the server’s environment to the path printed above. Run the server in the same Linux or WSL environment as the wallet.

   ```sh
   uv run --directory /absolute/path/to/checkout python -I -m pipeline.mcp
   ```

2. Ask the agent `Send 0.01 ETH to rahul from savings using the Garuda wallet tools`. The agent prepares a proposal and calls `submit_script`.
3. The first request asks you to allow the agent in the terminal wallet. Pairing lets the agent submit proposals for that session. Review the payment separately on the engine’s approval card and enter the test keystore password there. The agent receives an outcome code. Use the wallet to inspect the transaction or manage the connection with `/agent`.

The harness returns outcome codes to the agent. Read balances and history in the wallet, and use wallet chat for documents, web pages, and conditional requests. See the [MCP setup guide](../source/reference/pipeline/new/MCP.md#trying-it-docker-on-macos-or-windows-linux-runs-it-natively) for Docker and client examples, the [harness limits](../source/reference/pipeline/new/MCP.md#limits), and the [agent inbox reference](../source/reference/AGENT-INBOX.md) for socket behavior.

## What you can do

| Task | Where to start |
| --- | --- |
| Send ETH or request a payment | Use `/pay` or `/request`. Anvil and Sepolia also support one-off USDC and USDT payments in the test tokens configured for those networks. See [payments](../source/reference/FEATURES.md#payments) and [wallet commands](../source/policy-engine/README.md#use-the-wallet). |
| Pay several people or set up a recurring payment | See [batching modes](../source/policy-engine/README.md#batching-mode) and [recurring payments](../source/policy-engine/README.md#recurring-payments). Batching and recurring payments use ETH. |
| Check history, export it, or manage a pending payment | Use `/history`, `/export history`, or `/pending`. Chrome collects transaction controls under **Activity**. See [wallet commands](../source/policy-engine/README.md#use-the-wallet) and [reads and insights](../source/reference/FEATURES.md#reads-and-insights). |
| Read a document, web page, or pasted text | Documents use the document classifier. Pages and pastes use a separate model installed with `uv run python -m pipeline.injection.web_download`. Both models download from public Hugging Face repositories and need no token. Web reading also needs Playwright Chromium. See [document setup](../docs/README.md#the-pipeline), [web reading](../source/reference/pipeline/new/WEB.md), and [paste handling](../source/reference/pipeline/new/PASTE.md). |
| Change privacy or model routing | See [Chain Tor and Model Tor](../docs/components.md#tor-routing) and [zkAPI’s separate funding account](../docs/components.md#who-can-sign-or-move-funds). |

## How a payment works

![Garuda architecture showing both front ends, the sandboxed pipeline, local signing, and optional external connections](../diagram/5709_architecture.svg)

[Open the interactive diagram](../diagram/5709_architecture.svg). From GitHub, download the SVG and open it in a browser to select a block and see its details.

1. The front end starts the sandboxed pipeline. For terminal and Chrome chat, the **Planner** reads the request and permitted wallet context. It asks for missing details in chat or writes a plan for the restricted interpreter. With the harness, the external agent writes the plan and submits it to the terminal wallet through MCP.
2. If the plan needs an invoice value, the **Extractor** reads prepared text from the document. The interpreter queues a proposal. The release gate checks where the fields came from and can ask you to confirm an extracted value before the front end sends the proposal to the engine.
3. The **policy engine** resolves the payer and recipient, checks the network and spending caps, and builds the card from resolved transaction fields. For an ordinary payment, the daemon unlocks the Foundry keystore after approval. It signs locally, checks the signed transaction, and sends it through the configured RPC. A recurring mandate gives specific authority to collect or pay due installments without a fresh approval for each one.

The [component guide](../docs/components.md) explains what Garuda builds, which tools it reuses, and who can move funds, including the separate zkAPI funding account. It also covers the [information boundaries](../docs/components.md#information-boundaries). Local Ollama uses loopback. With a remote model selected, pattern-based masking covers some fields, and the remaining prompt or source text can reach the provider. A website sees a fetch, an RPC provider sees chain queries and signed broadcasts, and public testnet transaction data is visible on chain. Optional development traces can contain prompts, source text, and transaction details. See [source and model checks](../source/reference/pipeline/new/SECURITY.md) and [known pipeline limits](../source/reference/pipeline/INADEQUACIES.md).

## Where to read the code

| Area | Source | Start here |
| --- | --- | --- |
| Planning, extraction, interpreter, and release checks | [`pipeline/`](../source/pipeline/) | [Pipeline architecture](../source/reference/pipeline/new/ARCHITECTURE.md) and [design decisions](../source/reference/pipeline/DECISIONS.md) |
| Terminal wallet and local daemon | [`policy-engine/wallet/`](../source/policy-engine/wallet/) and [`policy-engine/engine/`](../source/policy-engine/engine/) | [Policy engine architecture](../source/reference/policy-engine/ARCHITECTURE.md) and [design decisions](../source/reference/policy-engine/DECISIONS.md) |
| Chrome side panel and native host | [`extension/`](../source/extension/) and [`policy-engine/bridge/`](../source/policy-engine/bridge/) | [Browser integration](../source/reference/policy-engine/EXTENSION-CAMEL.md) |
| External-agent harness | [`pipeline/mcp/`](../source/pipeline/mcp/) and [`policy-engine/wallet/src/agent.rs`](../source/policy-engine/wallet/src/agent.rs) | [MCP server and agent flow](../source/reference/pipeline/new/MCP.md) |
| Recurring payments and batching | [`policy-engine/contracts/`](../source/policy-engine/contracts/) | [Signing authority](../docs/components.md#who-can-sign-or-move-funds) |

For the interfaces between processes, start with the [front end and pipeline protocol](../source/reference/PIPELINE-STDIO.md), then read the [proposal format](../source/reference/PIPELINE-OUTPUT.md) and the [engine socket protocol](../source/reference/ENGINE-SOCKET.md). The [feature inventory](../source/reference/FEATURES.md) records what is implemented. The optional [agent inbox](../source/reference/AGENT-INBOX.md) lets a paired agent propose requests through the terminal wallet.

## Tests and observations

- The latest benchmark confirmed all 240 measured warm payments on Anvil across the terminal and Chrome. Balance reads returned `ok` in 46 of 120 warm attempts. The combined report covers extension validation, invoice timing, resource use, and telemetry. [Wallet test findings](../source/reference/WALLET-TEST-FINDINGS.md)
- The [historical baseline](../source/reference/TESTING.md#baseline-the-integration-baseline-at-1933a46f-before-any-change) records test totals and the missing-Tesseract failure at `1933a46f`. The [mutation audit](../source/reference/TESTING.md#mutation-testing-and-coverage-2026-12-01) explains how the suite missed the exact spending cap and what the regression now checks.
- The [external-agent report](../source/pipeline/tests/results/agent-attacks.md) records the scripted outcomes, remaining weaknesses, and trade-offs. The [test guide](../source/reference/TESTING.md#running) gives the commands for the Python, Rust, Solidity, and extension suites. The [test index](../source/reference/TEST-INDEX.md) maps coverage to components.

The [observability guide](../source/reference/OBSERVABILITY.md) shows how to run the local Jaeger, Prometheus, and Grafana stack. For a synthetic run where you need to inspect a proposal or the messages passed between components, see the [Flowtrace guide](../source/reference/pipeline/new/FLOWTRACE.md).
