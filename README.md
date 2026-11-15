# EthereumFoundation

A command-line wallet with an AI assistant, for Ethereum testnets. You say what you want in plain words. A pipeline turns that into a structured request. A policy engine checks the request against your payees and caps, shows you an approval card, and signs only after you type your keystore password.

| Path | What |
|---|---|
| [`policy-engine/`](policy-engine/README.md) | The policy engine daemon, the `wallet` terminal app with a mock pipeline, and the Solidity batch contracts. Start here. |
| [`contracts/`](contracts/) | Foundry project: the `RecurringPayments` hub, its EIP-7702 delegate, and a keeper bot |
| [`offchain/`](offchain/) | Exchange-rate helper for the pipeline (`rates.py`) |
| [`pipeline-outputs/`](pipeline-outputs/) | Example requests the engine must accept (`valid/`) or reject (`invalid/`) |
| [`docs/`](docs/) | The request format ([PIPELINE-OUTPUT.md](docs/PIPELINE-OUTPUT.md)), the socket protocol ([ENGINE-SOCKET.md](docs/ENGINE-SOCKET.md)), [FEATURES.md](docs/FEATURES.md), and each component's architecture, decisions, issues and limits |

It runs on testnets only: Sepolia, Ephemery, Hoodi and a local anvil chain. To try it with no setup, run `policy-engine/scripts/demo.sh`.
