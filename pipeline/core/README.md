# pipeline/core/

Deterministic logic. No model runs here. This is where every security decision is made.

| File | What it does |
|---|---|
| `values.py` | address rules (EIP-55, same as the engine), exact amounts (Decimal → wei, never float); `Trust` levels and `Sourced(value, trust, label, evidence)` |
| `literals.py` | masks the typed prompt: addresses → `ADDR_n`, amounts with unit → `AMT_n`, bare numbers → `NUM_n`. Rejects ENS, short addresses, bad checksums, comma decimals, exponents, typed ref syntax. |
| `directory.py` | trusted wallets, contacts and optional `role_rates`, read from the engine's `store.json` or `directory.json` |
| `records.py` | document side: masks documents (`@A_n`, `#N_n`), **table reader** (no model), **label reader** for single invoices (no model), address windows sent to the Q-LLM |
| `compiler.py` | **the enforcement point**: typed-text backstops (negation, "or", conditionals, recurring, tokens, no verb), payer resolution, grounding of every ref/name, row safety (injection-adjacent, duplicates, contact mismatch, homoglyphs), batch cap |
| `draft.py` | `Draft`, `Transfer`, `Flag`, `Excluded`; canonical JSON + sha256 digest; `requires_review`; `bind_all()` |
| `review.py` | binding challenges (last 6 address characters, total ETH, approval code) and `verify()` |
| `present.py` | text review screen: full addresses, trust label and source line for each value, flags, excluded rows |
| `output.py` | pydantic output models (`engine`, `intent`, `legacy`) and the writer (one file per payment + `manifest.json`, never overwrites) |
| `audit.py` | redacted JSONL audit log in `~/.ethereum_llm/audit.jsonl` |

Rule of thumb: if a model output could change money movement, the check for it belongs in `compiler.py`
and gets a scenario in `tests/run_scenarios.py`.
