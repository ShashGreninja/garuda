# Running the whole system end to end

anvil (local test chain, id 31337) → policy-engine daemon → the `wallet` TUI → this pipeline as the wallet's child (`python -I -m pipeline.serve`, [PIPELINE-STDIO.md](../../PIPELINE-STDIO.md)). The pipeline has no front end of its own any more: its CLI, `pipeline/scripts/e2e.sh` and `engine_setup.py` were removed (D55).

## Prerequisites

| Tool | Check | Notes |
|---|---|---|
| Rust | `cargo --version` | builds the engine and the wallet |
| Foundry | `anvil --version`, `cast --version` | local chain and signing |
| uv | `uv sync --extra cpu` once | installs `pipeline` and CPU-only PyTorch into `.venv`, which the wallet starts in dev mode; use `--extra cuda` for CUDA PyTorch |
| A model | Ollama running with `qwen2.5:7b-instruct`, or a remote OpenAI-compatible endpoint with a key | chosen in the wallet's model settings, sent to the pipeline in `hello`/`config` |

## One command

```sh
policy-engine/scripts/demo.sh            # anvil: daemon + seeded store + the wallet (dev mode runs the repo's .venv)
```

Text that starts with `/` is a wallet command, run by its parser (only the forms `/help` lists; policy engine D137, D138). Everything else goes to the pipeline, whatever its first word. Engine prompts, the approval card and the passwords are the wallet's; the pipeline only plans and hands back requests.

## Things to type

| Query | What happens |
|---|---|
| `hi, what can you do?` | pipeline chat reply, nothing sent |
| `send rahul a hundredth of an eth` | pipeline → `pay` → the engine's card in the wallet |
| `add payee bob 0x90F79bf6EB2c4f870365E785982E1f101E93b906 and pay bob 0.05` | one `sequence` (`steps`): confirm + policy password, then the card |
| `/attach pipeline/tests/fixtures/documents/invoice_clean.txt` then `pay the invoice in $doc1` | the safety report in the wallet; you confirm the document's address and amount; the card lists the attached file |
| `if savings has more than 1 eth pay rahul 0.1, else pay rahul 0.01` | a `plan` with an `if` item; the wallet reads the balance and runs one branch |
| `how much did I spend today?` | `insight` SQL; the wallet shows the table |

Documents other than `.txt/.md/.csv` need `tesseract` (and LibreOffice for docx/xlsx), and the injection classifier (`icefireman/injection_classifier_eth`, 620 MB) must be downloaded once: `uv run python -m pipeline.injection.download`. Without it every document is blocked (fail closed), and `hello` tells the wallet `documents: false`.

## The pipeline by hand

```sh
cd / && printf '%s\n' '{"type":"hello","id":"w1","version":1,"mode":"dev","config":null,"ready":null}' \
    '{"type":"turn","id":"w2","segments":[{"kind":"typed","text":"hi"}]}' \
  | env -i LANG=C.UTF-8 HOME=$HOME TMPDIR=$(mktemp -d) <repo>/.venv/bin/python -I -m pipeline.serve
```

With `config: null` the model settings come from the environment and `pipeline/.env` (`Settings.from_env`); `ready: null` means no engine, so the P-LLM is told names can't be checked.

## Troubleshooting

| Symptom | Cause |
|---|---|
| `pipeline reads are off` in the P-LLM's context | type `/allow reads` in the wallet (dev access mode; setgid mode always answers) |
| `I couldn't get an answer from a model` | the role's backend isn't reachable; check the Planner and Extractor in the wallet's Preferences card (F6, policy engine D136) |
| `bad_message` errors in `$TMPDIR/pipeline.log` | the wallet and the pipeline disagree on PIPELINE-STDIO |
| `stale` | more than 10 minutes between your message and the engine receiving it |
