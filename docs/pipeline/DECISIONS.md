# Pipeline: Decisions

Newest at the bottom. One entry per decision: what we chose and why.

### D1. uv for the Python environment (2026-11-08)

All Python runs through `uv run`; dependencies are added with `uv add`. `pyproject.toml`, `uv.lock` and `.python-version` are committed (previously gitignored) so anyone can reproduce the environment. `pipeline/requirements.txt` is kept for non-uv users and regenerated with `uv export`. No conda.

### D2. LangGraph and LangChain instead of hand-written clients (2026-11-08)

The interpreter becomes a LangGraph `StateGraph` (fixed control flow, `interrupt()` for clarification, `InMemorySaver` for RAM-only memory). Models are LangChain `ChatOllama` (local) and `ChatOpenAI` pointed at OpenRouter, with `with_retry` / `with_fallbacks`. LangChain agents and tool calling are not used: the model must not choose the next action (CaMeL).

### D3. Schemas are JSON Schema files under `schemas/` (2026-11-08)

Every contract (model outputs, reader records, utility arguments, engine request) is a JSON Schema 2020-12 file in a top-level `schemas/` folder, not a pydantic model, because other languages (the Rust engine, later components) must read the same contracts. Python validates with `jsonschema` and passes the schema dict to `with_structured_output`.

### D4. Plugin architecture: utilities, readers, sinks (2026-11-08)

Capabilities are utilities (manifest + schemas + handler), untrusted sources are readers, side effects go through sinks. The graph and core never name a utility. New capabilities (multiple payments, several tasks, web browsing) are added as plugins. Guide: `.agents/skills/adding-a-utility/SKILL.md`.

### D5. Router and planner as two P-LLM calls (2026-11-08)

A router picks the mode (chat, act, cancel, answer to a pending question) and the utilities; a planner fills one utility's flat argument schema. Small local models fill short flat schemas reliably; one schema uniting every utility grows with each new utility.

### D6. Local model first, OpenRouter fallback for every role (2026-11-08)

Router, planner, chat and reader each try Ollama first and fall back to OpenRouter only when `PIPELINE_ALLOW_CLOUD=1`. Each role masks its cloud input (names, addresses, PII to tokens) and maps tokens back. Replaces the Gemini fallback.

### D7. Secret detection in plain code before any model (2026-11-08)

Private keys (64-hex, xprv, keystore JSON), BIP-39 phrases (`mnemonic` wordlist) and API keys (`detect-secrets`) are detected by local code; the turn is rejected and never stored. A model can't be used for this without seeing the secret.

### D8. `policy-engine/` is read-only for this branch; no end-to-end run (2026-11-08)

The pipeline is tested against a fake engine command that checks the payload against `schemas/engine/request.schema.json` and records it. Engine improvements are proposals for the engine owners (E2E-SETUP.md section 5).

### D9. The router writes the chat reply; no separate chat model call (2026-11-09)

Supersedes the separate "chat" role in PLAN v3 section 5.3. A chat turn is one router call that returns `mode: "chat"` and `reply`. One call fewer per turn matters on rate-limited free models, and the router already sees exactly what a chat role would. Roles are now `router`, `planner`, `reader`.

### D10. Turn-based pending tasks instead of LangGraph `interrupt()` (2026-11-09)

Each user message is one graph run. A half-finished task (waiting for a field, a yes/no, a pick) stays in the checkpointed state and the next message continues it. Every answer then goes through the same ingest (secret scan, masking) and router as any message, so "what's gwei?" or "cancel" in the middle of a question just work. Yes/no, pick numbers and cancel are answered in code without a model.

### D11. Structured output by prompt + parse + jsonschema, not provider features (2026-11-09)

Free OpenRouter models differ in support for `response_format`/tool calling. The gateway puts the JSON Schema in the system prompt, parses the first JSON object of the reply and validates it with `jsonschema`, with one repair attempt per backend. Ollama additionally gets `format=<schema>`. Same behaviour on every backend.

### D12. OpenRouter `openrouter/free` with `data_collection: deny` (2026-11-09)

The user chose `openrouter/free` (routes to whichever free model is available). Probed on 2026-11-09: plain, `data_collection: deny` and `json_object` requests all succeed; `deny` is the default.

### D13. Legacy modules stay but are unused; their tests are ignored (2026-11-09)

The agent doesn't delete files. `pipeline/pllm`, `pipeline/interpreter`, `pipeline/qllm`, `pipeline/demo.py`, `pipeline/provenance.py` and the seven legacy test files are no longer imported by anything; `pyproject.toml` `--ignore`s those tests. All are listed in `TO_DELETE.md`.

### D14. Grounding is scoped to the current task (2026-11-09)

Amounts, units and payee names must appear in the user's messages since the last finished task (the "anchor"), so a value typed for an earlier payment can't ground a new one. Unsupported-request errors don't move the anchor, so "one payment at a time; which first?" → "alice" still sees the original amounts.

### D15. Accepting a typo suggestion counts as choosing a saved payee (2026-11-09)

Found while tracing `flow_example_human.md` example 4: "Did you mean 'alice'?" → "yes" failed grounding, because "alice" wasn't typed. `Confirm` now has `flag_no`; the suggestion records `suggested_payee` on yes (grounding accepts a saved payee with that flag) and `new_payee` on no. `flow_policy.check` also stopped repeating the same taint warning per argument.


### D16. Use the Uniswap Trading API for indicative rates (2026-11-09)

- **Choice:** Fetch exact-input ETH/USDC quotes from `https://trade-api.gateway.uniswap.org/v1/quote`.
- **Reason:** The feature needs a current off-chain rate and does not need to implement pool discovery or swap execution.

### D17. Keep the provider quote-only (2026-11-09)

- **Choice:** Return validated rate data and never sign or broadcast transactions.
- **Reason:** Rate retrieval has a smaller trust and key-management surface and can be consumed independently by other pipeline features.

### D18. Use a provider-owned quote address (2026-11-09)

- **Choice:** Supply a fixed nonzero address internally when the caller does not provide one.
- **Reason:** Uniswap requires `swapper` in the quote schema, but indicative quote callers should not need to own or disclose a wallet address.

### D19. Saved payees are asked of the engine per name, never put in a prompt (2026-11-10)

- **Choice:** The router and planner prompts no longer carry `KNOWN PAYEES`. `eth_transfer` asks the policy engine whether each payee name is saved (`Session.payee_saved`, cached per task). A name the engine doesn't have always gets the "new payee, confirm?" question; typo suggestions are dropped. `KNOWN WALLETS` stays in the prompt, since the planner needs it to pick the payer. `CloudMasker` keeps a payee name list in memory (`Directory.mask_payees`) so names stay masked from the cloud.
- **flow_policy:** `flow_policy.check` now confirms every `Prov.CONTACT` label itself through the session (payee names with the engine, wallets against the payer list), declared per argument in the manifest's `contact_kinds`. An unconfirmed label raises `E_CONTACT_UNCONFIRMED`. This closes H8 in `pipeline/vulnerabilities_to_fix.md` for saved-data labels.
- **Adding payees:** left to the engine. `policy-engine run` already asks for an unknown name's address and offers Add / Not now / Never ask again; the pipeline adds nothing of its own.
- **Reason:** The model doesn't need the whole payee list to copy a name the user typed, and the list shouldn't sit in every prompt. A suggestion needs the list, and the engine never fuzzy-matches names either.
- **Rejected:** a pipeline-side "save this payee?" prompt after the send (it would repeat the engine's own offer); dropping cloud masking of names (names would reach OpenRouter in clear text).
- **Supersedes:** D15 (no suggestion is offered any more, so `suggested_payee` is gone).

### D20. OCR and injection detection talk through two fixed messages (2026-11-10)

f0101_ocr's `extract()` and f0101_injection's `scan_document()` are joined by two JSON messages defined in `core/doc_contract.py`: the OCR message `{lines: [{tag, content, line}]}` (tags `verified`, `unverified`, `white_text`) and the scan message `{combined_score, lines: [{tag, content, line}]}` (adds `injection`). Only `verified` carries text; every other tag carries a fixed macro, so withheld or attacking text can't travel inside a message. `extract.py` is copied verbatim and only `ocr/adapter.py` knows its format, so OCR fixes can be copied over without touching the detector.

### D21. Line numbers run across the whole document; no page field (2026-11-10)

The agreed message has a line number but no page. `extract()` restarts numbering per page, so the adapter renumbers 1..N across pages. The classifier, tuned on whole pages, now scores blocks of 40 consecutive verified lines instead (INADEQUACIES 16).

### D22. OCR-only text (scans, images) is unverified (2026-11-10)

`extract()` marks scan text `unverified` but keeps it. The OCR message carries only the macro for `unverified`, so that text is dropped. Safer, at the cost of image invoices yielding nothing (INADEQUACIES 15).

### D23. Plain-text files are verified but taint the document (2026-11-10)

txt/md/csv lines (`extract()` status `text`) have no render to check against. They go through as `verified` so typed invoices keep working, and the document is tainted ("no visual check") so its values carry the approval warning.

### D24. `combined_score` is a placeholder; injection lines are always dropped (2026-11-10)

The formula isn't decided, so `combined_score` is the constant `COMBINED_SCORE_PLACEHOLDER` and gates nothing. Safety doesn't depend on it: injection, white-text and unverified lines never reach the reader, rule-caught addresses are refused, and any failure blocks the document.

### D25. Classifier blocks are split evenly (2026-11-11)

With the real model, fixed blocks of 40 split the 121-line `payroll_120_rows.csv` into 40/40/40/1, and the lone last row scored 0.83 (0.07 inside a full block): a false injection. Blocks are now at most 40 lines and as even as possible (121 → 31/30/30/30). A document of one verified line is still scored alone. Results in `pipeline/tests/results/injection-real-model.md`.

### D26. Combined score: noisy-OR attack evidence plus a coverage gap, three bands (2026-11-11)

Supersedes D24. `combined_score = 1 − (1 − A)(1 − 0.5·C)`, with `A` a noisy-OR of the classifier's block scores above a 0.10 noise floor and the deterministic hits (tag characters 1.0, rule 0.95, white text 0.55), each weighted 1.0 near a line with an address or amount and 0.6 elsewhere, and `C` the weighted share of unverified lines. Below 0.15 the file is used; from 0.15 it is tainted with the score as a reason; at 0.60 it is blocked.

- **Why not IES (the average):** one redirect line in a 1,000-line file scores 0.001 (tested). A single line is enough to redirect a payment.
- **Why not the maximum:** it ignores several weaker signals and the unverified share.
- **Why the noise floor:** without it, the 120-row payroll's four blocks at 0.05-0.07 add up to 0.22.
- **Why A and C stay apart:** an unverified line is missing evidence, not an attack. `C` alone tops out at 0.5, so a fully unverified file is confirmed, never blocked by the score (it is blocked anyway when no line is verified).
- **White text at 0.55, not 0.7 as first proposed:** its text is withheld and never read, and 0.7 near the amount would block the white-text invoice outright; 0.55 keeps it at "confirm".
- **Constants are not fitted yet** (ISSUES I19). Results on 29 files: `pipeline/tests/results/injection-real-model.md`.

### D27. Remove document-level risk scoring (2026-11-12)

Supersedes D26. Remove IES and combined document risk scores, their score bands, and score fields from the scan contract. The detector still tags injection, white-text, and unverified lines, and the reader continues to use verified lines only. A document can proceed when it has verified text even if other lines were flagged; OCR/classifier failures and documents with no verified text remain blocked. This avoids rejecting an entire document based on an aggregate score while keeping line-level filtering.

### D28. Keep page-aware OCR lines and classify image OCR text (2026-11-12)

The in-memory scan record carries page, global line number, origin (`text` or `image`), tag, and content. Image OCR text stays available as `unverified`; unverified text-layer lines use `ocr not detected`; injection and white-text lines use `white text`. The classifier processes every line, while the document reader continues to extract candidate payment values only from `verified` lines.

### D29. Retain image-only documents in the session (2026-11-12)

Supersedes D27's no-verified-text blocking clause for image OCR. If a document has no verified text but has recognized image OCR text, keep its complete tagged scan record in RAM. The document reader still receives verified lines only, so this change retains image content for follow-up handling without treating it as verified payment data.

### D30. Nothing detected: the reader gets every line with text (2026-11-12)

Changes D28's verified-only reader input. `ScanMessage.reader_text()` decides what the Q-LLM reads: when the scan tags no line `injection` (no classifier, rule, tag-character or white-text hit), every line that carries real text goes to the reader, in order: verified lines and unverified image OCR text. Unverified text-layer lines are skipped because they hold only the `ocr not detected` placeholder (their text is discarded in `ocr/adapter.py`). When any line is tagged `injection`, the reader gets verified lines only, as before.

- **Why:** scanned and image invoices yielded nothing (INADEQUACIES 15) even when the classifier found nothing wrong.
- **What still holds:** the document stays tainted when any line is unverified, every reader value is `Prov.UNTRUSTED`, and `suspect_addresses` are dropped.
- **What is weaker:** unverified image OCR text is now read by the model when the scan is clean, so a misread digit or a classifier miss in image text can reach a candidate (INADEQUACIES 15).


### D31. The reader gets every line, with placeholders where text was withheld (2026-11-12)

Supersedes D30's verified-only fallback. `ScanMessage.reader_text()` now returns every scan line in order, whether or not anything was detected: verified lines and image OCR text as read, and each withheld line as its placeholder. A flagged block therefore reaches the reader whole, with only its flagged lines replaced.

- **Placeholders:** a line the injection classifier flagged carries `injection detected` (`INJECTED_CONTENT`); OCR white text, and lines flagged only by hidden tag characters or the extractor rule, carry `white text`; unverified text-layer lines carry `ocr not detected`. The scan contract (`doc_contract.py`, `schemas/doc/scan.schema.json`) allows either `injection detected` or `white text` on an `injection` line.
- **Why:** dropping a whole document's image text, or a flagged block's clean lines, because one line was flagged lost real payment data; the placeholders show the reader where text was removed without passing that text.
- **Reader prompt:** rule 8 tells the reader that placeholder lines hold no values.
- **What still holds:** withheld text never reaches a model; the document is tainted when any line is not verified or flagged; reader values stay `Prov.UNTRUSTED`; `suspect_addresses` are dropped.

### D32. Image-only document values go to the engine as `unverified`, code 1 (2026-11-12)

The reader (Q-LLM) fills payments as before. Plain code then decides where each value came from (`readers/document/evidence.py`): it looks the address and the amount with its unit up in `Document.scan_lines`. A field that appears on lines that are all `verified` somewhere in the document is verified. A field found only where an image OCR line takes part is unverified with code 1 (`UNVERIFIED_IMAGE_OCR`: read by OCR from an image, nothing to check it against), with its line and page numbers. A field found on no line drops the candidate.

- **Payload:** `eth_transfer` adds an optional `unverified` list to the engine payload: `[{"field": "payee"|"amount", "code": 1, "lines": [4], "pages": [2]}]`. It holds field names, codes, line and page numbers only, never document text, so nothing from the document or a model reaches the approval screen as text. The key is left out when nothing is unverified. A typed amount is never listed. `schemas/engine/request.schema.json` allows the field (codes `[1]` only, at most 50 lines and pages per entry).
- **Why plain code and not the model:** the model's own claim about where a value came from is untrusted like everything else it returns; the scan record holds the trusted tag, origin, line and page of every line.
- **Why only code 1:** image OCR lines are the only non-verified lines whose text reaches the reader. Text-layer lines OCR couldn't confirm, white text and flagged lines reach it as placeholders, so a value can't come from them; when such a value is needed, the user has to give it.
- **Why one verified occurrence wins:** if the same address or amount also stands on verified lines, that string is confirmed by the text layer, whatever line the model copied it from.
- **Codes:** listed in `UNVERIFIED_CODES` (`core/doc_contract.py`); a code is only ever added, never renumbered or reused.
- **Not changed:** reader values stay `Prov.UNTRUSTED`, the document taint and its warning stay, and the payload keeps its `{payer, payee, amount}` shape (I17 is still open), so an entry needs no payment index yet. The engine doesn't accept the field until its owner adds it (I26).
