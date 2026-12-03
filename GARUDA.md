# Garuda

Type `Pay rahul from savings`. Garuda asks how much to send. Enter `0.01 ETH`, then check the recipient, amount, network, and fee on the approval card. The local policy engine signs after you enter the test keystore password. Open **History** to find the transaction hash and check the receipt.

Garuda is an AI-assisted Ethereum wallet for the terminal and the Chrome side panel. Both use the same local policy engine. The supported networks are Anvil, Sepolia, Ephemery, and Hoodi.

## Run it locally

Use Linux with Landlock support, or WSL with the checkout on its Linux filesystem. Install a C toolchain, Rust, Foundry, `uv`, and Ollama. See the [full setup guide](SETUP.md) for dependencies, builds, service installation, and troubleshooting.

Start Ollama and run these commands from the repository root.

```sh
ollama pull qwen2.5:7b-instruct
uv sync --extra cpu
policy-engine/scripts/demo.sh
```

The script starts Anvil on `127.0.0.1:8545`, creates a test keystore, and funds the demo wallet `savings` with 100 test ETH. Choose demo-only passwords when prompted. In the terminal wallet, press **F6**, select Ollama for both **Planner** and **Extractor**, and use `qwen2.5:7b-instruct` for both. Check that both roles show as local. If wallet reads are off, type `/allow reads`.

Once the dependencies and model are installed, the Anvil payment flow runs on one machine. The demo runs under your OS account. The [service setup](SETUP.md#5-path-b-the-service) runs the engine under a separate account, and the [Chrome setup guide](extension/README.md) covers the native host and its own model settings.

- **Try the spending cap.** Type `/pay parth 0.06`. That exceeds Parth’s seeded `0.05 ETH` per-payment cap. Cancel at the policy password prompt. If you override a cap, the transfer still needs its own keystore approval.
- **Try an invoice.** First run `uv run python -m pipeline.injection.download` to install the document classifier (about 620 MB). In a fresh session, enter `/attach pipeline/tests/fixtures/documents/invoice_clean.txt`, then `pay the invoice in $doc1`. Check the extracted address and amount, then review the separate signing card. See [more walkthroughs](docs/pipeline/new/RUN-E2E.md#things-to-type).

The CPU pipeline environment uses about 1.4 GB of disk space. The optional CUDA build uses about 6 GB. Ollama model files take additional space. PDF and image OCR require Tesseract, Office attachments require LibreOffice, and web reading requires Playwright Chromium. See the [measured runtime and memory figures](security-audit/attack-suite/HARNESS.md#11-measured-on-this-machine-harness-selftest---runs-1) for the audit machine.

## How a payment works

![Garuda architecture showing both front ends, the sandboxed pipeline, local signing, and optional external connections](diagram/garuda-architecture.svg)

[Editable diagram source](diagram/garuda-architecture.mmd)

1. The front end starts the sandboxed pipeline. The **Planner** reads the request and permitted wallet context. It asks for missing details in chat or writes a plan for the restricted interpreter.
2. If the plan needs an invoice value, the **Extractor** reads prepared text from the document. The interpreter queues a proposal. The release gate checks where the fields came from and can ask you to confirm an extracted value before the front end sends the proposal to the engine.
3. The **policy engine** resolves the payer and recipient, checks the network and spending caps, and builds the card from resolved transaction fields. For an ordinary payment, the daemon unlocks the Foundry keystore after approval. It signs locally, checks the signed transaction, and sends it through the configured RPC. A recurring mandate gives specific authority to collect or pay due installments without a fresh approval for each one.

The [component guide](documentation/components.md) explains what Garuda builds, which tools it reuses, and who can move funds, including the separate zkAPI funding account. It also covers the [information boundaries](documentation/components.md#information-boundaries). Local Ollama uses loopback. With a remote model selected, pattern-based masking covers some fields, and the remaining prompt or source text can reach the provider. A website sees a fetch, an RPC provider sees chain queries and signed broadcasts, and public testnet transaction data is visible on chain. Optional development traces can contain prompts, source text, and transaction details. See [source and model checks](docs/pipeline/new/SECURITY.md) and [known pipeline limits](docs/pipeline/INADEQUACIES.md).

## Where to read the code

| Area | Source | Start here |
| --- | --- | --- |
| Planning, extraction, interpreter, and release checks | [`pipeline/`](pipeline/) | [Pipeline architecture](docs/pipeline/new/ARCHITECTURE.md) and [design decisions](docs/pipeline/DECISIONS.md) |
| Terminal wallet and local daemon | [`policy-engine/wallet/`](policy-engine/wallet/) and [`policy-engine/engine/`](policy-engine/engine/) | [Policy engine architecture](docs/policy-engine/ARCHITECTURE.md) and [design decisions](docs/policy-engine/DECISIONS.md) |
| Chrome side panel and native host | [`extension/`](extension/) and [`policy-engine/bridge/`](policy-engine/bridge/) | [Browser integration](docs/policy-engine/EXTENSION-CAMEL.md) |
| Recurring payments and batching | [`policy-engine/contracts/`](policy-engine/contracts/) | [Signing authority](documentation/components.md#who-can-sign-or-move-funds) |

For the interfaces between processes, start with the [front end and pipeline protocol](docs/PIPELINE-STDIO.md), then read the [proposal format](docs/PIPELINE-OUTPUT.md) and the [engine socket protocol](docs/ENGINE-SOCKET.md). The [feature inventory](docs/FEATURES.md) records what is implemented. The optional [agent inbox](docs/AGENT-INBOX.md) lets a paired agent propose requests through the terminal wallet.

## Tests and observations

- On `MVP-observation-testing` at `31143475`, Jaeger traced approved payments through the front end, pipeline, policy checks, signing path, and receipt wait. Prometheus returned metrics, all five Grafana dashboards rendered, and a transfer settled with the collector stopped. Two live payments with warm local Ollama and automated approval took 8.03 s in Chrome and 8.54 s in the terminal. The [observability report](docs/OBSERVABILITY-TEST-REPORT.md) includes model failures, the unmeasured invoice path, and the incomplete remote-model and Tor comparisons.
- The [historical baseline](docs/TESTING.md#baseline-mvp-at-1933a46f-before-any-change) records test totals and the missing-Tesseract failure at `1933a46f`. The [mutation audit](docs/TESTING.md#mutation-testing-and-coverage-2026-12-01) explains how the suite missed the exact spending cap and what the regression now checks.
- The [external-agent report](pipeline/tests/results/agent-attacks.md) records the scripted outcomes, remaining weaknesses, and trade-offs. The [test guide](docs/TESTING.md#running) gives the commands for the Python, Rust, Solidity, and extension suites. The [test index](docs/TEST-INDEX.md) maps coverage to components.

The [Flowtrace guide](docs/pipeline/new/FLOWTRACE.md) shows how to inspect a local proposal and the messages passed between components during a synthetic run.
