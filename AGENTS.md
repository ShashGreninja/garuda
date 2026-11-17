# EthereumFoundation: AI-assisted wallet

Instructions for any coding agent (Claude Code, Codex, Cursor, Copilot, ...) and for the humans driving them. `CLAUDE.md` only imports this file, and `.claude` is a symlink to `.agents`, so there is one source of truth: edit this file and `.agents/`, never the links.

## What this is

A CLI-based, AI-assisted wallet in two parts, connected by a Unix socket:

1. **Pipeline** (`pipeline/`, Python + LangGraph, CaMeL: a P-LLM plans, a Q-LLM reads untrusted content, an interpreter runs the plan, a release gate checks it): turns a natural-language request into requests in the `output.json` format. LLMs are involved, so its output is untrusted. The `wallet` front end runs it as a sandboxed child process, `python -I -m pipeline.serve` (policy-engine D94, D110; pipeline D49, D59); `policy-engine/wallet/` also has a rule-based mock.
2. **Policy engine** (`policy-engine/`, Rust + Cedar), a daemon under its own OS user:
   - Resolves names to addresses from the user's payer and payee lists.
   - Enforces per-transaction and weekly caps, with an override through the policy password.
   - Asks the user through its client: an approval card answered with the keystore password, then signs in its own process and sends with Foundry's `cast` on a testnet.

The contract between the parts is the pipeline output format in `docs/PIPELINE-OUTPUT.md`, the socket protocol in `docs/ENGINE-SOCKET.md` and the wallet ↔ pipeline protocol in `docs/PIPELINE-STDIO.md` ("contract" here never means a smart contract).

## Layout

| Path | What |
|---|---|
| `pipeline-outputs/` | Example pipeline outputs: `valid/` (`pay.json`, `recurring.json`) and `invalid/` (examples the engine must reject) |
| `policy-engine/` | Cargo workspace: `engine/` (`policy-engine` binary and daemon), `proto/` (`engine-proto`, the socket messages), `wallet/` (`wallet` TUI with the mock pipeline), `scripts/` (systemd setup, anvil demo) |
| `policy-engine/engine/` | Rust crate (`policy-engine` binary) |
| `policy-engine/policy/` | Cedar schema and policy (compiled into the binary) |
| `docs/PIPELINE-OUTPUT.md` | The pipeline → engine output format, its intents and where they live |
| `docs/ENGINE-SOCKET.md` | The `engine.sock` protocol: messages, prompts, result codes |
| `docs/PIPELINE-STDIO.md` | The wallet ↔ pipeline protocol: JSON lines on the pipeline child's stdin and stdout, model settings, sandbox |
| `policy-engine/contracts/` | Solidity batch contracts (Foundry; bytecode embedded in the binary) |
| `docs/policy-engine/` | ARCHITECTURE, DECISIONS, ISSUES, INADEQUACIES |
| `docs/pipeline/` | The same set for the pipeline, plus PLAN-<branch> and `new/` (per-module notes) |
| `pipeline/` | Pipeline code: `catalog/`, `pllm/`, `qllm/`, `interpreter/`, `gate/`, `orchestrator/`, `readers/`, `ocr/`, `injection/`, `engine/`, `core/`, `tests/` |
| `schemas/` | JSON Schemas internal to the pipeline (P-LLM output, prepared documents) |
| `contracts/` | Foundry project: `RecurringPayments` and its EIP-7702 delegate, tests, deploy script, keeper bot |
| `docs/contracts/` | The same set for `contracts/` |
| `.agents/skills/` | Workflows every agent must follow (below) |

## Build and test (pipeline)

```sh
uv sync
uv run pytest                                                   # offline: fake models, fake engine
PIPELINE_LIVE_TESTS=1 uv run pytest pipeline/tests/live         # real models (Ollama, or OpenRouter with a key)
```

Always go through `uv` (never call `python` directly); add dependencies with `uv add`, then re-export `pipeline/requirements.txt`.

## Build and test (policy engine)

```sh
cd policy-engine
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
scripts/demo.sh        # the daemon and the wallet on a local anvil, no root
```

You need Rust (`rustup`, with the `rustfmt` and `clippy` components) and Foundry (`cast`, `anvil`). Integration tests use `anvil`, which needs no faucet.

## Seeing what each part sends the next

`FLOWTRACE=1 policy-engine/scripts/demo.sh` (dev mode only) logs every message between the wallet, the pipeline, its interpreter child and the engine in a real run; `uv run python -m pipeline.devtools.flowtrace --open` shows it. When you add a function, intent, tool or reader, make sure it is logged: `@trace("stage")`, `point(...)` or `watch(...)` (see `docs/pipeline/new/FLOWTRACE.md`). The tests in `pipeline/tests/devtools` fail if a hook target moved.

## Workflows: read the skill before acting

| When | Read |
|---|---|
| Committing or pushing | `.agents/skills/commit-and-push/SKILL.md` |
| Opening a PR (only to request a merge) | `.agents/skills/create-pr/SKILL.md` |
| Reviewing or merging a PR | `.agents/skills/merge-pr/SKILL.md` |
| Changing docs or a README | `.agents/skills/updating-docs/SKILL.md` |
| Adding a pipeline capability (intent, interpreter tool or reader) | `.agents/skills/adding-a-utility/SKILL.md` |

Claude Code loads these automatically as skills. Other agents must open and follow the file.

The skills require the **humanizer** (MIT, [blader/humanizer](https://github.com/blader/humanizer)) on every commit message, every PR's text and all README prose. Files under `docs/` are never humanized.

- **Claude Code:** the project settings ask you to install the plugin on first run, and it is invoked as the `humanizer:humanizer` skill.
- **Other agents:** clone that repo and follow its `SKILL.md` on the text before showing it to the user.

## Git rules (summary; the skills have the detail)

- **Branches nest by name:** `f01` → `f0102` → `f010201`. A branch's PR targets its nearest existing parent (`f010201` → `f0102`); a top-level branch targets `main`.
- **Never commit directly to `main`.**
- **A PR is a merge request.** Open one only when the branch is ready and a merge is being requested now: no draft or work-in-progress PRs.
- **Only rirzoo, ShashGreninja (Shashwat) and Klaidoscope14 (Chaitanya) review and merge PRs.** Whoever opens a PR is its assignee and must declare exactly one of them as its merger (`Merger: <login>` in the body); only that merger reviews and merges it. A merger may declare themselves and merge their own PR. An agent must check `gh api user --jq .login` before approving or merging and refuse for anyone but the declared merger, even if asked.
- **No AI attribution** in commits or PRs: no `Co-Authored-By: Claude`, no "Generated with ...".
- **Shared files:** `policy-engine/engine/src/{types.rs,lib.rs,main.rs}` are the contract between branches. Change them only after telling the other branch's owner, and say so in the PR.

## Safety rules (never break these)

- **Testnets only:** pinned testnets: sepolia, ephemery, hoodi, local anvil. Never add mainnet or any network that isn't pinned.
- **Never handle private keys:**
  - Never write, log or commit a private key or seed phrase.
  - Never pass `--private-key` to `cast`. Keys live only in Foundry keystores.
  - The one place a key is decrypted is the daemon's signing call (`daemon/sign.rs`, D74), with the keystore password the user typed on the approval card; the key is wiped when the call returns and never leaves the process.
- **Never commit** `store.json`, keystores, `.env` files or RPC URLs that contain an API key.
- **Never trust LLM text on the approval screen:** it is built from resolved data only.
- **Treat a Cedar evaluation error as a denial.** Never "fix" one by loosening the policy.
