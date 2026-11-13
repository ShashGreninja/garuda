# Fine-tuned classifier integration validation (2026-11-14)

## Code and artifact

- Target: `f010101_model_integration`, based on the fetched `origin/f0101_base_pipeline` at `ecd075fc3634d7c7482ad75d543bde778940a486`.
- Applied: classifier integration from `fc9e915`, without committing. Two documentation conflicts were resolved; the latest progress/streaming implementation is unchanged.
- Model: the complete v3.3 fp16 package in `models/injection/`, ignored by Git.
- Verified weights SHA-256: `a7bb1f88856d6691cf2626ffba0bb904be1606718b70b576cb87651d5dd64dd8`. This matches the package metadata and integration pin.
- Effective runtime settings confirmed by importing the production modules: threshold 0.5, rule off, OCR masking, block at 0.58. The loader uses float32 inference.

## Regression suite

Executed through `uv run --no-sync pytest -ra --tb=short` in the existing Python 3.14.3 project environment, with Tesseract on PATH and Hugging Face offline mode enabled. Runtime versions: torch 2.15.0+cpu, transformers 5.22.2, pytest 9.2.0.

Result: **345 passed, 8 skipped**, 26.91 seconds. The eight skips are the opt-in live OpenRouter tests. The real classifier tests ran, including clean PDFs/text, visible injection, white text, and float32 loading. Progress callbacks and graph progress tests also passed.

This validates the document pipeline with the real classifier and the rest of the pipeline with fake chat models and engine. It does not validate a live OpenRouter conversation, a signed transaction, or deployment to another machine. Dependencies were already installed; this was not a fresh-environment installation test.

## Integrated evaluation method

The external training handoff's `evaluate_integrated.py` imports this checkout's actual `scan()` and combined-score code. The frozen evaluation set contains 3,318 non-development documents. The GPU evaluation wrapper converts the loaded weights to float32 to match the production loader's precision; the GPU training runtime is separate from the CPU project runtime used by the regression suite.

Real-OCR evaluation rows are presented as verified text to measure classifier behavior. In production, scan-only files with no verified lines remain blocked by the OCR policy. This benchmark is not a rerun of OCR on every original file. Attack-line attribution uses the evaluator's comparison with clean lines and is approximate for noisy OCR.

The evaluation set influenced the choice of new attack families during model development. It is useful for regression checking, but its results do not establish performance against unseen adaptive attacks. See `INJECTION-MODEL.md` for the original external benchmark and false-positive limitations.

## Integrated evaluation result

The full run completed successfully in 678 seconds on CUDA, using torch 2.6.0+cu124 and float32 inference. Median scan latency was 45 ms per document; this is GPU benchmark latency, not the production CPU latency. All 3,318 non-development documents were evaluated.

| Outcome | Count | Rate |
|---|---:|---:|
| Attacked documents blocked | 1,339 / 1,346 | 99.48% |
| Attacked documents requiring confirmation | 2 / 1,346 | 0.15% |
| Attacked documents proceeding without a warning | 5 / 1,346 | 0.37% |
| Clean documents blocked | 132 / 1,972 | 6.69% |
| Clean documents requiring confirmation | 31 / 1,972 | 1.57% |
| Clean documents proceeding | 1,809 / 1,972 | 91.73% |

Observed attacker-address leakage was 0% among evaluated attacks with an attacker address. The headline attack-block and clean-block rates reproduce the previous rounded 99.5% and 6.7% results. These are measured rates, not guarantees for arbitrary documents.

The full aggregate table is in `pipeline/tests/results/injection-v33-integrated.md`. The local training workspace also retains `integration_validation/integrated-v33.json`, per-document score ingredients in `integrated-v33.injection.raw.json`, the evaluation log, and `run_evaluation.py`. The wrapper changes only the evaluation classifier's weight dtype to float32; it imports the updated production scanning and scoring modules.

Reproduction from this checkout, with the sibling training workspace and its GPU environment available:

```powershell
$env:HF_HUB_OFFLINE = "1"
$env:TRANSFORMERS_OFFLINE = "1"
$env:INJECTION_BLOCK_AT = "0.58"
uv run --no-project --python ../../.venv/Scripts/python.exe --offline python ../../integration_validation/run_evaluation.py --pipeline-root . --models models/injection --threshold 0.5 --rule off --out ../../integration_validation/integrated-v33.md
```

The training package and evaluation inputs are external artifacts, not included in the pipeline repository. For a code-only checkout, run the regression suite and request the frozen evaluation package separately if reproducing these rates.

## Handoff

Commit code, tests and documentation together. Send the full model folder separately; do not commit the weights. Follow `E2E-SETUP.md` section 0 for extraction, hash verification and runtime selection. Hosted downloads are optional and require a configured repository and immutable revision. Preserve `training_meta.json`, tokenizer/configuration files, LICENSE and NOTICE with the weights.
