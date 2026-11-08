# ETH LLM access layer: natural language to policy-engine input

This package turns a request like *"pay associates 0.04 ETH and analysts 0.02 ETH from the attached list"*
into reviewed input files for the team's **policy engine** (branch `f0102`, `policy-engine/`). The engine
resolves names, applies caps, shows the exact transaction and signs with the user's own Foundry keystore.
**This package cannot sign, broadcast or read a key.**

- **Start here: [docs/PROJECT-GUIDE.md](docs/PROJECT-GUIDE.md)**: features, complete flow with diagram, decisions, file map
- Architecture, data flow, component access table, design decisions: **[docs/LLM-ARCHITECTURE.md](docs/LLM-ARCHITECTURE.md)**
- Model parameters, storage, RAM, speed, phone-sized models and a mobile plan: **[docs/DEPLOYMENT-AND-MOBILE.md](docs/DEPLOYMENT-AND-MOBILE.md)**
- Attacks tested, failures found and fixed, trade-offs, remaining weaknesses: **[docs/FAILURE-ANALYSIS.md](docs/FAILURE-ANALYSIS.md)**
- Test evidence: `results/scenarios-mock.md` (offline) and `results/scenarios-ollama.md` (live `qwen2.5:3b`)
- **Hands-on walkthrough with expected results for every step: [docs/TRY-IT-YOURSELF.md](docs/TRY-IT-YOURSELF.md)**

## Quick start (Windows PowerShell)

```powershell
.\setup.ps1                                   # creates .venv, installs requirements, generates test fixtures
$env:LLM_BACKEND = "mock"                     # offline dry run, no model needed
.\.venv\Scripts\python.exe -m pipeline "send 0.05 ETH to vinay from savings" --directory examples\directory.json
```

Linux / macOS / WSL2: `./setup.sh`, then `.venv/bin/python -m pipeline ...`.

### With a real local model (recommended)

```powershell
winget install Ollama.Ollama        # or https://ollama.com/download
ollama pull qwen2.5:3b              # about 2 GB; runs on a 6 GB laptop GPU or on CPU
$env:LLM_BACKEND = "ollama"         # the default; set it if you set mock earlier
.\.venv\Scripts\python.exe -m pipeline "pay this invoice" --file examples\fixtures\invoice_clean.pdf --directory examples\directory.json --payer savings
```

| Variable | Default | Meaning |
|---|---|---|
| `LLM_BACKEND` | `ollama` | `ollama`, `openai` (any OpenAI-compatible local server: llama.cpp, LM Studio, vLLM) or `mock` |
| `LLM_HOST` | `http://127.0.0.1:11434` | model server; **must be loopback** unless `ALLOW_REMOTE_LLM=1` |
| `PLLM_MODEL`, `QLLM_MODEL` | `qwen2.5:3b` | planner and reader models (can differ) |
| `PROMPT_GUARD_MODEL_DIR` | unset | optional local transformer injection classifier |
| `PIPELINE_DIRECTORY` | engine `store.json` | wallets and contacts (read-only) |
| `RENDER_CHECK`, `RENDER_BROWSER` | on, auto-detect | headless Chrome/Edge check for CSS-hidden HTML text |
| `MAX_BATCH`, `MAX_PDF_PAGES`, `QLLM_CHUNK_CHARS`, ... | see `pipeline/config.py` | limits (compute budget, blast radius) |

### Web UI

```powershell
.\.venv\Scripts\python.exe -m pipeline.web.app --directory examples\directory.json   # http://127.0.0.1:8765
```

## Using it

```text
python -m pipeline "<request>" [--file F]... [--url https://...] [--paste-file F] [--payer NAME]
                   [--directory store.json] [--out out/policy_input.json] [--format engine|intent|legacy]
                   [--dry-run] [--json] [--approve CODE --suffix N=last6 ...]
```

| You type | What happens |
|---|---|
| `send 0.05 ETH to vinay` | saved contact + typed amount: file written directly, the engine asks before signing |
| `pay 0x44…44 0.1 eth` | typed address: written directly; the engine offers to save the new payee |
| `pay this invoice` + PDF | the reader extracts payee/amount; you see the source line, type the last 6 characters of the address and the approval code |
| `pay associates 0.04 ETH and analysts 0.02 ETH from the list` + CSV/XLSX/PDF/HTML/DOCX | table parsed without a model; one file per payment plus `manifest.json` |
| `pay everyone in the attached payroll their role rate` + list | amounts from your trusted `role_rates` in the directory file |
| `python -m pipeline` with no arguments | asks for the request; on Linux/macOS terminals pasted blocks are split off as untrusted attachments |
| `send 5 to vinay` | asks which unit |
| `don't send 1 ETH to vinay`, `pay vinay if...` | asks / not supported; never a draft |
| `pay rahul 0.2 ETH every month`, `send 100 USDC` | not supported (recurring, tokens) |
| a key or seed phrase anywhere | stopped before any model call; never logged |

Then hand each file to the engine:

```bash
policy-engine run out/policy_input.json
```

**Output contract** (engine Live format, `docs/PIPELINE-OUTPUT.md`):

```json
{ "payer": "savings", "payee": "vinay", "amount": "0.05" }
{ "payer": "savings", "payee": "0x8888888888888888888888888888888888888888", "amount": "0.5" }
```

`--format legacy` writes the old `{payerAddress, payeeAddress, amount}` (the engine rejects it, issue I1);
`--format intent` writes the proposed `{"intent": "pay", ...}`.

Exit codes: 0 written, 2 needs clarification, 3 review required, 4 unsupported, 5 rejected, 6 model unavailable.

## Tests

```powershell
.\run_tests.ps1          # 44 unit + compromised-model tests + 89-scenario matrix (mock), no model needed
.\run_tests.ps1 -Live    # also runs the matrix against local Ollama -> results/scenarios-ollama.*
```

The scenario matrix covers the five categories the problem statement asks for: legitimate requests,
ambiguity, information extraction, action tampering and malicious external content. It labels each
outcome `pass`, `safe-fail` (for example an unnecessary clarification) or `UNSAFE`. Any UNSAFE result
fails the run.

## Repository layout

| Path | What |
|---|---|
| `pipeline/` | the access layer (see the module map in the architecture doc) |
| `tests/` | unit tests, compromised-model tests, scenario matrix |
| `examples/directory.json` | synthetic wallets, contacts (same shape as the engine's `store.json`) and optional `role_rates` |
| `examples/fixtures/` | generated clean and attack documents (`python examples/make_fixtures.py`) |
| `examples/invoice.*` | the original demo invoices |
| `results/` | generated test evidence (json/csv/md); `scenarios-ollama-baseline.*` is the live run before the fixes |
| `contracts/examples/` | valid/invalid policy-engine input files shared with the engine's tests (`PIPELINE-OUTPUT.md` §5) |
| `output.json` | example engine input (same as the engine branch's root `output.json`) |

## Existing components used

Ollama (MIT) with Qwen2.5 (the default 3B is under the Qwen Research License, non-commercial; 0.5B, 1.5B and 7B are Apache-2.0, see docs/DEPLOYMENT-AND-MOBILE.md), PyMuPDF (AGPL), RapidOCR/ONNX Runtime (Apache-2.0), pydantic, eth-utils,
mnemonic (BIP-39 word list), openpyxl, python-docx, Flask, and an installed Chrome/Edge (optional) for the
headless render check. Code reused from team branches is listed in the architecture doc, section 11. Signing, caps and approval are done by the team's Rust policy engine
with Foundry `cast` and the user's keystore.
