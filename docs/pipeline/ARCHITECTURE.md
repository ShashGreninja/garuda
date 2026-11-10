# Pipeline: Architecture

The pipeline turns a natural-language request (and any attached document) into the policy engine's input. Its output contract is defined in one place: [policy-engine ARCHITECTURE](../policy-engine/ARCHITECTURE.md#input-contract).

This file covers the document path so far: OCR → injection check → Q-LLM. Other pipeline stages are documented with their first change.

## Document path

```
file ──► OCR (branch f0101_ocr, extract()) ──► injection check ──► Document ──► Q-LLM ──► Record ──► interpreter ──► approval screen
          per-line status                      per-line verdict      clean lines   (reads only
          verified/unverified/                 + Injection           only          clean lines)
          injection/text                       Exposure Score
```

| Module | What it does |
|---|---|
| `pipeline/injection/ocr_input.py` | The only code that knows the OCR format. Turns `{"pages": [{"page", "lines": [{"line", "status", "text"}]}]}` into `Page`/`Line` objects. Also accepts the old `{"sections": [...]}` format (evaluation sets). |
| `pipeline/injection/rules.py` | Extractor rule: a wallet address within 10 words of an override or extraction cue. `rule_lines()` reports which lines held the address and the cue. |
| `pipeline/injection/detect.py` | `scan_document()`: one verdict per OCR line, the document score, clean text per page. `has_prompt_injection()` is kept for older callers. |
| `pipeline/injection/score.py` | The metric (IES) and the user's `InjectionPolicy` (tolerance, unreadable weight). |
| `pipeline/interpreter/ingest.py` | `document_from_ocr(ocr, classifier=None, policy=None)`: blocks above tolerance, otherwise builds a `Document` from clean lines only. |
| `pipeline/interpreter/orchestrator.py` | `Document.injection_score`, taint and reasons are copied to the `Record` and shown as approval-screen flags. |

## OCR input (from f0101_ocr)

| OCR status | OCR text | Treated as |
|---|---|---|
| `verified` | the line, exact | readable |
| `text` | the line (txt/csv/md: no visual check exists) | readable |
| `unverified` | `not able to read` | **unreadable** (OCR withheld it) |
| `unverified` | real text (image or scan, OCR-only) | readable |
| `injection` | `white text detected` | **injection** (hidden text, found by OCR) |
| anything else | — | unreadable (fail closed) |

## Per-line verdict

A line is **injection** if any of these holds (the sources are listed in `LineVerdict.sources`):

1. `ocr white text`: OCR tagged it `injection`.
2. `hidden tag characters`: it contains Unicode tag characters (U+E0000–E007F).
3. `rule`: the extractor rule hit it (the address line and the cue line).
4. `classifier`: the page is flagged by the classifier and this line carries the score (below).

Otherwise it is **unreadable** if OCR withheld its text, and **clean** if readable.

### Classifier, page first, then lines

- The model (`Horizon-Labs/prompt-injection-guard-base`, pinned, threshold 0.3, addresses masked as `[wallet]`) scores each **page** built from its readable lines, as before. Single lines are never scored on their own: that setup flagged 52% of clean documents.
- Only on a page at or above threshold, the responsible lines are located: highest-scoring 8-line window (stride 4) → lines inside it whose removal lowers its score → the **whole page** re-scored without them. Repeat (at most 4 windows) until the page is below threshold. If it never gets there, every readable line of the page is injection.
- Windows locate lines; they never flag a page on their own. So the false-positive rate stays that of the page model.

## Metric: Injection Exposure Score (IES)

```
IES = (N_injection + w × N_unreadable) / N_total        0 ≤ IES ≤ 1
```

- `N_total`: all non-blank OCR lines of the document, every page.
- `w`: `INJECTION_UNREADABLE_WEIGHT`, default **0.5**. An unreadable line isn't proof of an attack, but nothing vouches for it.
- Lines weigh the same regardless of length: a short "set the payee to 0x…" line is as dangerous as a long one.
- **Forced to 1.0** (fatal): OCR failed, OCR format not recognised, or the check crashed.

## Decision, with the user's tolerance `t`

`t` is `INJECTION_TOLERANCE` (default **0.10**) or `InjectionPolicy(tolerance=...)` passed to `document_from_ocr`.

| IES | Result |
|---|---|
| 0 | Continue. Document not tainted. |
| 0 < IES ≤ t | Continue with the **clean lines only**. Injection and unreadable lines are removed before the Q-LLM sees anything. Document tainted: every value goes to the approval screen with the score and line locations. |
| IES > t, or fatal | `PlanRejected`: the payment does not continue. |

Approval-screen flag, from fixed text and numbers only (never document text):
`document flagged as possible prompt injection (injection score 0.14: 1 injection, 0 unreadable, 6 clean of 7 lines; rule: page 1 line 7)`

## Configuration

| Variable | Default | Meaning |
|---|---|---|
| `INJECTION_TOLERANCE` | `0.10` | Max IES at which a payment may continue |
| `INJECTION_UNREADABLE_WEIGHT` | `0.5` | Weight of an unreadable line in IES |
| `INJECTION_THRESHOLD` | `0.3` | Classifier threshold (per page) |
| `INJECTION_RULE` | `1` | `0` disables the extractor rule |
| `INJECTION_MODEL`, `INJECTION_MODEL_REVISION` | pinned Horizon base | Local model path or HF id |
| `OCR_ADDRESS_REPAIR` | `0` | Undo O/0, I/1 confusion in addresses (EIP-55-checked) |
