# pipeline/security/

Small, dependency-light checks used by both the prompt path and the document path.

| File | What it does | Used as |
|---|---|---|
| `normalize.py` | NFKC (full-width `０ｘ` → `0x`), strips zero-width/bidi/tag characters, flags words mixing Latin with look-alike scripts; `skeleton()` maps Cyrillic/Greek look-alikes to Latin for **comparing** names (never rewrites data) | prompt: suspicious Unicode stops the request; documents: findings and homoglyph row exclusion |
| `secrets.py` | `detect()`: 64-hex keys, xprv, WIF, labelled secrets, API keys/JWTs, 12+ BIP-39 words. `redact()`: only for logs and errors. | prompt: stop before any model; documents: block (or mask 64-hex values); audit log: redaction |
| `injection.py` | heuristic rules (override, role markers, model-directed text, redirect, inflate, extra payments, skip approval, exfiltration, tool/URL calls, encoded payloads, fake model JSON) + optional local transformer (`PROMPT_GUARD_MODEL_DIR`) | **a risk signal, never the gate**: excludes nearby rows; with an address or amount on the same line it blocks the document; in the prompt box it triggers "did you paste this?" |

Why the injection detector is not the gate: docs/LLM-ARCHITECTURE.md §6 and FAILURE-ANALYSIS.md (D02, D04).
