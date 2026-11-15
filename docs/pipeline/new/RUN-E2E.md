# Running the whole system end to end

anvil (local test chain, id 31337) → policy-engine daemon (from `policy-engine-daemon-intents`) → this pipeline (P-LLM, interpreter, Q-LLM, gate) in one terminal.

## Prerequisites

| Tool | Check | Notes |
|---|---|---|
| Rust | `cargo --version` | builds the engine |
| Foundry | `~/.foundry/bin/anvil --version` → `anvil Version: 1.x`, `cast --version` | The `anvil` first on PATH on this machine is an unrelated npm package (0.8.1); the script uses `~/.foundry/bin/anvil` (override with `ANVIL=...`) |
| uv | `uv --version` | `uv sync` once |
| A model | Ollama running with `qwen2.5:7b-instruct`, or `OPENROUTER_API_KEY` + `PIPELINE_ALLOW_CLOUD=1` in `pipeline/.env` | local is tried first |

## One command

```sh
pipeline/scripts/e2e.sh            # KEEP=1 keeps /tmp/pe-e2e.XXXX (store, history db, logs) afterwards
```

What it does:

1. `cargo build --release -p policy-engine` (about 90 s the first time).
2. Uses the anvil already on `127.0.0.1:8545` if it answers chain 31337 (and leaves it running), else starts Foundry's anvil.
3. **You choose a keystore password** (`cast wallet new`): a fresh demo wallet, funded with 10 test ETH via `anvil_setBalance`. You type this password on every approval card.
4. **You choose the policy password** (`policy-engine password set`, at least 8 characters).
5. Starts `policy-engine daemon --socket /tmp/pe-e2e.XXXX/engine.sock --network anvil` with its own HOME, store and history database.
6. `pipeline/scripts/engine_setup.py`, commands you run (never the model): adds the wallet `savings` (policy password, then keystore password), allows pipeline reads (policy password), saves payees `vinay` and `alice` (confirm, policy password). Addresses are anvil's public test accounts.
7. Opens the pipeline chat on that socket with `PIPELINE_DEFAULT_PAYER=savings`. `exit` stops the daemon and removes the folder.

## Things to type

| Query | What happens |
|---|---|
| `hi, what can you do?` | chat reply, nothing sent |
| `pay vinay 0.01 eth` | engine card → keystore password → sent on anvil |
| `pay vinay 0.01 and alice 0.02 for rent` | one `pay` with two payees and a tag suggestion, one card |
| `add payee bob 0x90F79bf6EB2c4f870365E785982E1f101E93b906 and pay bob 0.05` | one `sequence`: confirm + policy password, then the card |
| `how much can I still send to vinay this week?` | `status` (caps) shown to you |
| `how much did I spend today?` | `insight` SQL, table shown to you |
| `attach pipeline/tests/fixtures/documents/invoice_clean.txt` then `pay the invoice in $doc1` | OCR + injection scan + Q-LLM; you confirm the document's address and amount; the address isn't saved, so the card says so |
| `show my payment history` | `history` |
| `swap 0.1 eth for usdc` | valid request, engine answers `unsupported` (not built yet) |

Documents other than `.txt/.md/.csv` need `tesseract` (and LibreOffice for docx/xlsx), and the injection classifier (`icefireman/injection_classifier_eth`, 620 MB) must be downloaded once: `uv run python -m pipeline.injection.download`. Without the classifier every document is blocked (fail closed). Attaching a document shows its safety report right away; `safety easy|medium|hard` changes how strict that is (DOCUMENT-SAFETY.md).

## Running the pieces by hand

```sh
cd policy-engine && cargo build --release -p policy-engine && cd ..
mkdir -p /tmp/pe && chmod 700 /tmp/pe
~/.foundry/bin/anvil --port 8545 &                                    # skip if one is running
cast wallet new /tmp/pe/mine                                          # note the address and file
cast rpc anvil_setBalance <address> 0x8ac7230489e80000 --rpc-url http://127.0.0.1:8545
HOME=/tmp/pe policy-engine/target/release/policy-engine --store /tmp/pe/store.json password set
HOME=/tmp/pe policy-engine/target/release/policy-engine --store /tmp/pe/store.json --db /tmp/pe/history.db \
    daemon --socket /tmp/pe/engine.sock --network anvil &
uv run python -m pipeline.scripts.engine_setup --socket /tmp/pe/engine.sock --wallet savings \
    --keystore /tmp/pe/mine/<file> --allow-reads --payee vinay=0x70997970C51812dc3A010C7d01b50e0d17dc79C8
uv run python -m pipeline --socket /tmp/pe/engine.sock
```

The engine's own TUI also works on the same socket (`policy-engine/target/release/wallet --socket /tmp/pe/engine.sock`, after `cargo build --release -p wallet`), with its rule-based mock instead of this pipeline.

## Troubleshooting

| Symptom | Cause |
|---|---|
| `The policy engine isn't reachable` | daemon not running, wrong `--socket`, or socket path over ~108 bytes |
| `pipeline reads are off` | run `engine_setup.py --allow-reads` (needs the policy password) |
| `unknown_payer` | wallet not added, or `PIPELINE_DEFAULT_PAYER` names another wallet |
| `stale` | more than 10 minutes between your message and the engine receiving it |
| `I couldn't get an answer from a model` | Ollama not running and no OpenRouter key / `PIPELINE_ALLOW_CLOUD=0` |
| Something on 8545 answers with another chain | stop it; the anvil network is pinned to 31337 |
