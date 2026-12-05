# EthereumFoundation

[Run Garuda locally](../docs/README.md), with the [components guide](../docs/components.md) and [test results](../tests/README.md).

An AI-assisted wallet for Ethereum testnets. Ask for a payment in the terminal wallet or Chrome side panel, or send a proposal from an external agent through the MCP harness. The harness uses the terminal wallet for pairing and approval. The local policy engine checks the payment against your spending rules, builds the approval card, and signs a one-off payment after you enter the keystore password or confirm on a Ledger.

It runs on testnets only: Sepolia, Ephemery, Hoodi and a local anvil chain.

## How it works

```
 you ──▶ wallet (TUI) ──▶ /commands: the wallet's parser
             │
             ├──stdin/stdout──▶ pipeline (Python, sandboxed child)
             │                    P-LLM plans · Q-LLM reads files and pages
             │                    interpreter runs the plan · release gate checks it
             │
             └──engine.sock──▶ policy engine daemon (Rust + Cedar, own OS user)
                                  names → addresses · caps · approval card
                                  signs in its own process · sends with cast
```

| Part | What it does |
|---|---|
| `wallet` | The terminal front end. A command that starts with `/`, such as `/pay rahul 0.01`, runs in the wallet itself. Anything else you type goes to the pipeline. |
| The browser extension | The second front end: a Chrome side panel for the chat and a separate window for approvals. Its native host, `wallet-host`, starts the same sandboxed pipeline and talks to the engine for it. See [extension/README.md](extension/README.md). |
| The pipeline | Follows the CaMeL design. The P-LLM plans from your words and never sees untrusted content. The Q-LLM reads attached files and web pages and returns typed values, but it cannot cause anything to happen. An interpreter runs the plan, and a release gate checks every request before it leaves. Each front end starts the pipeline as a sandboxed child process: Landlock on Linux, Seatbelt on macOS. It can write only to a private session folder. It can connect only to port 443, the local model's port, a remote model endpoint you run on this machine, and the Tor port while model calls go through Tor. It never sees the engine socket, a prompt or a password. |
| The policy engine | Runs as a daemon under its own OS user. It resolves names from your payer and payee lists, enforces per-payment and weekly caps (going over one needs the policy password), and asks you through the wallet. A keystore key is decrypted only inside its signing call and wiped when the call returns; a Ledger key never leaves the device. |

The model output is untrusted from start to finish, and the approval card never shows model text.

## Models

The pipeline uses two models. The Planner (P-LLM) works out what each message asks for. The Extractor (Q-LLM) reads attached files and web pages. You choose both in the wallet's Preferences card (F6).

For each model, set:

- Provider: `ollama` for a model on this machine, or `groq`, `openai`, `openrouter` or `custom` (any OpenAI-compatible URL) for a remote one.
- Model and API key: type them in the card. The key is saved to `~/.config/wallet/<provider>.key`, or read from the provider's env var.

The Extractor can use the Planner's settings or its own. A remote provider receives your prompts, with names and addresses masked first. The status line shows both models and turns red when one of them is remote. Until both models can run, Home shows a Getting started list that begins with the models. Only `/` commands work until then. After that, the wallet walks you through adding your wallets, payees, caps and network.

## Try it

You need Linux, Rust, [Foundry](https://getfoundry.sh) and [uv](https://docs.astral.sh/uv/). For local models you also need [Ollama](https://ollama.com).

```sh
policy-engine/scripts/demo.sh
```

This runs everything as your own user, with no root. It builds the binaries, runs `uv sync` for the pipeline, starts anvil and the daemon in a temporary folder, seeds a wallet with 100 test ETH, a few payees and a payment history, and opens the wallet. If `uv` is missing, `/` commands still work.

![Garuda terminal wallet on the demo chain, showing the first-run checklist and a savings wallet](reference/images/wallet-home.png)

A payment stops at an approval card first, and the wallet reports the result once the engine has signed and sent it.

![Approval card for a 0.01 ETH transfer from savings to Rahul](reference/images/wallet-approval.png)

![Terminal wallet reporting the sent payment and its transaction hash](reference/images/wallet-anvil-result.png)

To send one real payment on Sepolia from a funded Foundry keystore:

```sh
KEYSTORE=~/.foundry/keystores/<name> policy-engine/scripts/demo.sh sepolia
```

[policy-engine/README.md](policy-engine/README.md) covers the wallet's commands, the model and onboarding steps, and the demo in detail.

[Browser extension](extension/README.md)

![Garuda extension side panel with the savings wallet, Anvil network, and quick actions](reference/images/extension-side-panel.png)

## Install

[SETUP.md](SETUP.md) covers every prerequisite, both install paths, what to do when something breaks, and how to wipe everything and start again. To install the bundle with Garuda, see [Install with Garuda on Linux](SETUP.md#install-with-garuda-on-linux). To install from a checkout:

```sh
(cd policy-engine && cargo build --release)
uv sync
sudo policy-engine/scripts/setup-engine-user.sh --mode dev      # or --mode setgid
```

The script creates the `policy-engine` user, installs `policy-engine`, `wallet` and `cast` in `/usr/local/bin`, and starts the daemon as a systemd service. Set the network and RPC in `/etc/policy-engine/env`.

| Mode | Who can reach the engine | Where the pipeline runs from |
|---|---|---|
| `dev` | You and anything you run (your login joins `pe-clients`) | This checkout's `.venv` |
| `setgid` | Only the `wallet` binary, which only you may run | A root-owned copy in `/opt/ef-pipeline`; run the script again after pulling pipeline changes |

The pipeline's Python environment takes about 420 MB. The prompt-injection classifiers run on onnxruntime, so it doesn't need PyTorch. Only the model training code in `training/` does. The full test suite collects those tests too, so run `uv sync --extra cpu --extra webdata` before `uv run pytest`.

## Tests

```sh
cd policy-engine && cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace && cd ..
cargo test --manifest-path policy-engine/bridge/Cargo.toml   # the extension's host, a separate Cargo workspace
(cd policy-engine/contracts && forge test)                    # the Solidity contracts
uv sync --extra cpu --extra webdata                           # the full suite also collects training/ tests
uv run pytest                                                 # pipeline, offline with fake models
node --test extension/tests/*.test.js                         # the extension's JavaScript
PIPELINE_LIVE_TESTS=1 uv run pytest pipeline/tests/live       # real models
```

[reference/TESTING.md](reference/TESTING.md) explains the test types and their tags, what each suite needs, and the rules for adding tests.

See the [wallet test findings](reference/WALLET-TEST-FINDINGS.md) for extension validation, live Anvil results, and observability checks.

## Layout

| Path | What |
|---|---|
| [`policy-engine/`](policy-engine/README.md) | Cargo workspace: the engine and daemon, the socket messages, the `wallet` TUI, the Cedar policy, Solidity batch contracts and the setup scripts. `bridge/` holds `wallet-host`, the extension's native host, in a Cargo workspace of its own |
| [`extension/`](extension/README.md) | The Chrome extension: the side panel and the approval window |
| [`pipeline/`](pipeline/) | The CaMeL pipeline: planner, Q-LLM, interpreter, release gate, document readers, injection checks |
| [`schemas/`](schemas/) | JSON Schemas internal to the pipeline |
| [`pipeline-outputs/`](pipeline-outputs/) | Example requests the engine must accept (`valid/`) or reject (`invalid/`) |
| [`reference/`](reference/) | The contracts between the parts, [FEATURES.md](reference/FEATURES.md), and each component's architecture, decisions, issues and known limits |

The parts talk through three documented contracts: the request format ([PIPELINE-OUTPUT.md](reference/PIPELINE-OUTPUT.md)), the engine socket ([ENGINE-SOCKET.md](reference/ENGINE-SOCKET.md)) and the wallet ↔ pipeline protocol ([PIPELINE-STDIO.md](reference/PIPELINE-STDIO.md)). What isn't protected yet is written down in each `INADEQUACIES.md`.
