# End-to-end setup: what's needed and what changes

Goal: type `pay 2 eth to alice` in the pipeline CLI and see a real transaction on a local anvil chain (then Sepolia), going through the policy engine's caps, approval screen and keystore signing.

**Reference only.** Branch `f0101_pllm` doesn't do an end-to-end run and doesn't touch `policy-engine/`; it tests the pipeline against a fake engine ([PLAN-f0101_pllm.md](PLAN-f0101_pllm.md) section 10.1). This file records what a full run would need, for whoever does it later.

Nothing here changes `policy-engine/` code. Section 5 lists engine changes that would help later; each needs the engine owners' agreement.

---

## 0. Pipeline on a new machine (no engine needed)

Enough to run the pipeline, its tests and the document check. Sections 1-4 add the engine for a real transfer.

| Need | Install | Check |
|---|---|---|
| `uv` | [docs.astral.sh/uv](https://docs.astral.sh/uv/getting-started/installation/) (it fetches Python 3.14 itself) | `uv --version` |
| Tesseract 5 | Windows `winget install UB-Mannheim.TesseractOCR`, then add `C:\Program Files\Tesseract-OCR` to PATH; Ubuntu `sudo apt install tesseract-ocr`; macOS `brew install tesseract` | `tesseract --version` |
| A model for the chat | Ollama with `ollama pull qwen2.5:7b-instruct`, or an OpenRouter key in `pipeline/.env` | `ollama list` |
| Fine-tuned v3.3 model package | obtain the complete `upload_v33_fp16` folder from the trainer | verify the weights hash below |

1. **Code:**
   ```bash
   git clone git@github.com:ShashGreninja/EthereumFoundation.git && cd EthereumFoundation
   git checkout f0101_base_pipeline && uv sync
   ```
2. **Settings:** copy `pipeline/.env.example` to `pipeline/.env` and fill it in (never commit it).
3. **Injection model** (about 650 MB including the tokenizer, once per checkout): copy the contents of the trainer's `upload_v33_fp16/` folder into `models/injection/`. Keep `model.safetensors`, `config.json`, `tokenizer.json`, `tokenizer_config.json`, `training_meta.json`, `LICENSE`, `NOTICE`, and the model card together. The destination is gitignored; distribute weights separately from the code.

   Verify the weights SHA-256 is `a7bb1f88856d6691cf2626ffba0bb904be1606718b70b576cb87651d5dd64dd8` (`Get-FileHash models/injection/model.safetensors -Algorithm SHA256` in PowerShell). The loader also checks the metadata hash. With no environment overrides, the profile selects threshold 0.5, rule off, OCR masking, and block level 0.58 (D35). Restart the process after changing settings.

   Alternatively, point `INJECTION_MODEL` at the complete extracted folder. Hosted installation is optional and is **not configured by default**: set `INJECTION_FT_REPO`, `INJECTION_FT_REVISION` (an immutable model commit), and, for a different approved artifact, `INJECTION_FT_SHA256`; authenticate with a read token if private, then run `uv run python -m pipeline.injection.download`. Never commit tokens. `--base` downloads the public base model; to select it while a fine-tuned folder is installed, explicitly set `INJECTION_MODEL=Horizon-Labs/prompt-injection-guard-base`.
4. **Offline tests** (fake chat models and engine, plus real classifier tests when installed): `uv run pytest -ra`. Ensure the real-model tests run; only the live OpenRouter tests should be skipped on a fully provisioned machine.
5. **Document check by hand:**
   ```bash
   uv run python -m pipeline --doc pipeline/tests/fixtures/documents/payment_conflict.txt --doc pipeline/tests/fixtures/documents/invoice_clean.pdf
   ```
   Expected: the first file is refused (`injection score 1.00 ... Nothing from it was read`), the second is attached as `$doc1`. Type `exit`. Without a reachable engine the CLI warns that names can't be checked; that is expected here.

---

## 1. Why Foundry (cast and anvil) is needed

The pipeline doesn't use them. The policy engine does, and an end-to-end run goes through the engine.

| Tool | Used by | For |
|---|---|---|
| `cast` | `policy-engine/engine/src/cast.rs` | `chain-id`, `balance`, `gas-price`, `estimate` (preflight) and `send` (signing with a Foundry keystore, `--account`). Without it, `policy-engine run` stops at preflight. |
| `anvil` | you, and `tests/anvil.rs` | A local chain (chain ID 31337) with free test ETH. Lets you demo and test without a faucet or a Sepolia RPC. |
| `cast wallet` | you | Creates the keystore the engine signs with. The pipeline never sees it. |

The pipeline's own unit tests don't need any of this.

---

## 2. Current state

| Piece | State |
|---|---|
| Ollama + `qwen2.5:7b-instruct` (Windows) | ✅ running |
| Pipeline env (uv, Windows) | ✅ `pyproject.toml`, `uv.lock`, deps installed |
| Foundry 1.9.0 (WSL Ubuntu) | ✅ in `~/.foundry/bin`; ❌ not on PATH yet |
| C toolchain in WSL (`build-essential`) | ❌ |
| Rust in WSL | ❌ |
| `policy-engine` binary | ❌ (doesn't compile on native Windows: `store.rs` imports `std::os::unix`, and the MSVC C++ workload is missing) |
| Keystore, payer, payees, policy password | ❌ |
| Pipeline code (plan v3) | ✅ on `f0101_base_pipeline` |

---

## 3. One-time setup (WSL Ubuntu)

Run in a WSL terminal. Steps that need `sudo` must be run by you.

1. **Foundry on PATH, ahead of the Windows npm `anvil`:**
   ```bash
   echo 'export PATH="$HOME/.foundry/bin:$PATH"' >> ~/.bashrc && source ~/.bashrc
   ```
   Check: `command -v anvil` prints `/home/<you>/.foundry/bin/anvil`.

2. **C toolchain** (needs your password):
   ```bash
   sudo apt update && sudo apt install -y build-essential pkg-config
   ```

3. **Rust:**
   ```bash
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y && source ~/.cargo/env
   ```

4. **Build and install the engine** (build output kept on the Linux disk, which is much faster than `/mnt/c`):
   ```bash
   cd /mnt/c/Users/adars/yellow/ethereum/repo/policy-engine/engine
   export CARGO_TARGET_DIR=$HOME/.cache/policy-engine-target
   cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
   cargo install --path . --locked
   ```
   `cargo install` puts `policy-engine` in `~/.cargo/bin`. `cargo test` includes `tests/anvil.rs`, which needs step 1.

---

## 4. Per-demo setup

### 4.1 Local chain (anvil)

1. **Start anvil** in its own WSL terminal and leave it running:
   ```bash
   anvil
   ```
2. **Create a keystore** (you type its password; no private key is shown or typed):
   ```bash
   mkdir -p ~/.foundry/keystores && cast wallet new ~/.foundry/keystores demo
   ```
   Note the address it prints.
3. **Fund it on anvil** (100 ETH; anvil-only RPC method):
   ```bash
   cast rpc anvil_setBalance <ADDRESS> 0x56BC75E2D63100000 --rpc-url http://127.0.0.1:8545
   ```
4. **Register the wallet and payees with the engine:**
   ```bash
   policy-engine payer add savings <ADDRESS> demo
   policy-engine payee add alice 0x70997970C51812dc3A010C7d01b50e0d17dc79C8 --tx-cap 1 --weekly-cap 3
   ```
   The first cap asks you to create the policy password. (The payee address above is anvil's second default account, a public test address.)
5. **Check the engine alone** before involving the pipeline:
   ```bash
   printf '{"intent":"pay","payer":"savings","payees":["alice"],"amounts":["0.1"]}' > /tmp/req.json && policy-engine run /tmp/req.json --network anvil
   ```

### 4.2 Pipeline (Windows)

```bash
uv run python -m pipeline --network anvil
```

The pipeline calls the engine through `wsl.exe -d Ubuntu -- policy-engine` (`POLICY_ENGINE_CMD`), so the engine's prompts appear in the same terminal.

**Check on first run:** the engine refuses to run without a terminal. If it says it isn't attached to one when started through `wsl.exe` from the pipeline, run the pipeline inside WSL instead:

- `uv` is already installed in WSL. Use a Linux-side environment so it doesn't clash with the Windows `.venv`: `export UV_PROJECT_ENVIRONMENT=$HOME/.venvs/ethereum-pipeline`.
- Make Windows Ollama reachable from WSL: add `[wsl2]` / `networkingMode=mirrored` to `%UserProfile%\.wslconfig`, then `wsl --shutdown`.
- Set `POLICY_ENGINE_CMD=policy-engine`.

### 4.3 Sepolia (after anvil works)

- A keystore wallet funded from a Sepolia faucet (faucets may need a login; engine issue I5).
- Optional `POLICY_RPC_URL` for your own RPC (keep keyed URLs out of git; engine INADEQUACIES 14 notes cast errors can echo them).
- Run with `--network sepolia` (the default).

---

## 5. Engine changes that would help (not required; engine owners decide)

| # | Change | Why the pipeline wants it | Files (owner) |
|---|---|---|---|
| E1 | `run --result-json <path>`: write `{status: sent|cancelled|denied|error, reason_code, tx_hash?}` | Tell the user exactly why a transfer stopped, instead of "see above" | `main.rs` (shared) |
| E2 | `payer list --json --names-only`, `payee list --json --names-only` | The pipeline never receives payee addresses at all; no text parsing | `admin.rs` (f010201) |
| E3 | `run --check-only`: parse, resolve and evaluate policy, no prompts, no send | Pipeline tests can check payloads against the real engine | `main.rs` (shared) |
| E4 | Native Windows support: `#[cfg(unix)]` around permission code in `store.rs`, a Windows store path when `HOME` is unset | Run everything on Windows without WSL | `store.rs` (f010201) |
| E5 | A distinct exit code per outcome (0 sent, 1 cancelled, 2 denied, 3 error) | Cheaper alternative to E1 | `main.rs` (shared) |

AGENTS.md: changes to `main.rs`, `lib.rs`, `types.rs` need the other branch owner told, and the PR has to say so.

---

## 6. Done when

- `cargo test` passes in WSL, anvil test included.
- The engine-only run in 4.1 step 5 sends on anvil.
- `uv run pytest` passes on Windows.
- `uv run python -m pipeline --network anvil` → `pay 0.1 eth to alice` → approval screen → `y` → transaction hash, and the anvil terminal shows the transaction.
- The same with `pay 2 eth to this person` → clarification → `alice` → engine cap warning (2 ETH is over alice's 1 ETH cap).
