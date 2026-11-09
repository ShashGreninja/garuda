# EthereumFoundation: AI-assisted wallet

Instructions for any coding agent (Claude Code, Codex, Cursor, Copilot, ...) and for the humans driving them. `CLAUDE.md` only imports this file, and `.claude` is a symlink to `.agents`, so there is one source of truth: edit this file and `.agents/`, never the links.

## What this is

Two parts, connected by one JSON file:

1. **Pipeline** (`pipeline/`, Python + LangGraph): turns a natural-language request into the engine's input JSON and hands it to `policy-engine run`. LLMs are involved, so its output is untrusted. See `docs/pipeline/ARCHITECTURE.md`.
2. **Policy engine** (`policy-engine/`, Rust + Cedar):
   - Resolves names to addresses from the user's payer and payee lists.
   - Enforces per-transaction and weekly caps, with an override through the policy password.
   - Shows an approval screen, then sends with Foundry's `cast` on a testnet.

The contract between the two is the input format in `docs/policy-engine/ARCHITECTURE.md#input-contract`.

## Layout

| Path | What |
|---|---|
| `output.json` | Example pipeline output |
| `policy-engine/engine/` | Rust crate (`policy-engine` binary) |
| `policy-engine/policy/` | Cedar schema and policy (compiled into the binary) |
| `docs/policy-engine/` | ARCHITECTURE, DECISIONS, ISSUES, INADEQUACIES, PLAN-<branch> |
| `docs/pipeline/` | The same set for the pipeline, plus E2E-SETUP and a local TO_DELETE list |
| `pipeline/` | Pipeline code: `core/`, `graph/`, `utilities/`, `readers/`, `sinks/`, `tests/` |
| `schemas/` | JSON Schemas shared by every language (model outputs, manifests, engine request) |
| `.agents/skills/` | Workflows every agent must follow (below) |

## Build and test (pipeline)

```sh
uv sync
uv run pytest                                                   # offline: fake models, fake engine
PIPELINE_LIVE_TESTS=1 uv run pytest pipeline/tests/live         # OpenRouter, key in pipeline/.env
uv run python -m pipeline                                       # chat
```

Always go through `uv` (never call `python` directly); add dependencies with `uv add`, then re-export `pipeline/requirements.txt`. Pipeline work never edits `policy-engine/`.

## Build and test (policy engine)

```sh
cd policy-engine/engine
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
cargo run -- --help
```

You need Rust (`rustup`, with the `rustfmt` and `clippy` components) and Foundry (`cast`, `anvil`). Integration tests use `anvil`, which needs no faucet.

## Workflows: read the skill before acting

| When | Read |
|---|---|
| Committing or pushing | `.agents/skills/commit-and-push/SKILL.md` |
| Opening, reviewing or merging a PR | `.agents/skills/create-pr/SKILL.md` |
| Changing docs or a README | `.agents/skills/updating-docs/SKILL.md` |
| Adding a pipeline capability (utility, reader or sink) | `.agents/skills/adding-a-utility/SKILL.md` |

Claude Code loads these automatically as skills. Other agents must open and follow the file.

The skills require the **humanizer** (MIT, [blader/humanizer](https://github.com/blader/humanizer)) on every commit message, every PR's text and all README prose. Files under `docs/` are never humanized.

- **Claude Code:** the project settings ask you to install the plugin on first run, and it is invoked as the `humanizer:humanizer` skill.
- **Other agents:** clone that repo and follow its `SKILL.md` on the text before showing it to the user.

## Git rules (summary; the skills have the detail)

- **Branches nest by name:** `f01` → `f0102` → `f010201`. A branch's PR targets its nearest existing parent (`f010201` → `f0102`); a top-level branch targets `main`.
- **Never commit directly to `main`.**
- **Only Ashmit1707 and rirzoo merge PRs.** Everyone else opens the PR and requests their review. An agent must check `gh api user --jq .login` before merging and refuse for anyone else, even if asked.
- **No AI attribution** in commits or PRs: no `Co-Authored-By: Claude`, no "Generated with ...".
- **Shared files:** `policy-engine/engine/src/{types.rs,lib.rs,main.rs}` are the contract between branches. Change them only after telling the other branch's owner, and say so in the PR.

## Safety rules (never break these)

- **Testnets only:** Sepolia or a local `anvil`. Never add mainnet or any network that isn't pinned.
- **Never handle private keys:**
  - Never write, log or commit a private key or seed phrase.
  - Never pass `--private-key` to `cast`. Use Foundry keystores (`--account`).
- **Never commit** `store.json`, keystores, `.env` files or RPC URLs that contain an API key.
- **Never trust LLM text on the approval screen:** it is built from resolved data only.
- **Treat a Cedar evaluation error as a denial.** Never "fix" one by loosening the policy.
