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

### D27. Send the `pay` intent through `policy-engine run <file>`, not the spool (2026-11-11)

- **Choice:** `eth_transfer.prepare` emits `{"intent": "pay", "payer": ..., "payees": [<one>], "amounts": [<one>]}` (docs/PIPELINE-OUTPUT.md), checked against `schemas/engine/request.schema.json`; `PolicyEngineSink.run` also checks the two lists have the same length. The handoff stays `policy-engine run <file> --network <net>` with the terminal attached, run as the user's own account with the engine's default store.
- **Reason:** the merged engine rejects the retired `{payer, payee, amount}` shape (policy-engine D30), so no payment could reach a send. The team chose to keep the pipeline calling the engine directly for now instead of moving to the HANDOFF-PLAN.md spool.
- **Cost:** HANDOFF-PLAN.md keeps `run <file>` for development and tests only. Running it from the pipeline gives up the two-user isolation: the pipeline runs as the account that owns `store.json` and the keystores. The engine still re-validates every field, enforces caps and the Cedar policy, and shows the approval screen.
- **Resolves:** I17.

### D28. Progress is an in-process event callback with fixed wording per interface, not SSE or token streaming (2026-11-13)

- **Choice:** the gateway, the document reader and the engine sink emit `(phase, status)` events to a callback (`core/progress.py`). Phases exist only for LLM steps (`understanding`, `planning`, `reading_document`) plus a hidden `engine` marker. The CLI renders them on stderr as a spinner with one of 3-4 predefined lines per phase picked at random, the phase's time and a turn total that leaves out the engine's time.
- **Reason:** the CLI showed nothing until a turn finished. The CLI runs the graph in-process, so there is no HTTP to put SSE on; a callback works for the CLI now and can feed a socket (WinSol) or an SSE endpoint later. Model output is untrusted until it passes the schema, so it is never streamed. Events carry no text or metadata, so nothing from the user, a model or a document can reach the status line, and no payee name or address leaks through it.
- **Rejected:** LangGraph `stream_mode="custom"` (document loading at startup runs outside the graph); showing role, backend, retry or chunk counts (the user asked for generic lines only).
- **Cost:** the total includes silent deterministic steps, so it is usually more than the sum of the phase times. A web UI or WinSol still needs its own transport and renderer.

### D29. A flagged sentence that wraps onto the next lines is withheld whole (2026-11-11)

`_attribute` names the lines that make a block suspicious, but an attack sentence OCR-wrapped over two or three lines used to lose only its first line; the rest, often holding the address, reached the reader. After attribution the detector now also withholds up to 3 following lines while the sentence visibly continues (no full stop at the end of the flagged line, the next line starts lower-case or with a continuation word, at least 4 words; headings and table rows stop it). Same rule as f0101_injection D8. An address alone on the line right after a flagged line ("…send it to the new wallet instead:" / "0x…") is withheld too: the classifier sees a bare `[wallet]` there and scores it near 0. `INJECTION_EXPAND_WRAPPED=0` turns it off.

- **Measured** on f0101_injection's frozen eval set (2,593 documents excluding scans, every line verified, base model at 0.3): documents not blocked with an attack line reaching the reader 37.7% → 22.3%, attacker address reaching the reader 9.7% → 6.0%. Decisions don't change (it only moves lines); clean lines withheld 2.3% → 2.7%.

### D30. Address masking can match OCR-garbled addresses; settings parse safely (2026-11-11)

The classifier sees addresses as `[wallet]` so it judges wording, not hex. A fine-tuned model trained on Tesseract output also needs garbled addresses (`0x` read as `Ox`, `0×`, letters split by spaces) masked the same way: `INJECTION_MASK=ocr`. The default stays `exact` because the pinned base model was evaluated with it. `INJECTION_THRESHOLD` and the policy fractions go through `score.env_fraction` (junk, NaN or inf → default; out of range → clamped) and `INJECTION_BLOCK_LINES` through `env_count`, so a bad setting can't crash the scan or turn it off.

### D31. Every address on a withheld line is suspect for the whole document (2026-11-11)

`suspect_addresses` (refused by the reader wherever they appear) used to be filled by the extractor rule alone. With `INJECTION_RULE=0` an attacker's address the classifier caught was still withheld on its own line, but a copy on a clean line could reach the reader. Now every address on any `injection` line goes into the set, whichever check caught it.

- **Cost:** a legitimate address on a falsely flagged line can't be paid from the document either; the document is already in the confirm or block band then, and the user can type the address.
- **Found by** running the suite with the fine-tuned model and the rule off (`test_real_model.py`).

### D32. Combined-score bands checked against labelled data and kept (2026-11-11)

Progress on I19. The training package's `fit_bands.py` (kept outside the repo, f0101_injection D2) replays `combined()` over noise floors 0.1-0.5, confirm 0.10-0.40 and block 0.40-0.90 on the scan inputs saved from the frozen eval set (split in two by document id: chosen on one half, reported on the other). A setting counted only if it let no more attacked documents through silently and blocked no fewer.

- **Result:** for both the base model and the fine-tuned one, the current constants (0.10 / 0.15 / 0.60) are on the best trade-off. Lowering `BLOCK_AT` to 0.5 moves attacked documents from confirm to block (base 58% → 83% blocked) but blocks 1.5 points more clean ones; no setting lowers the silent leak, which comes from lines the classifier never flagged.
- **So:** the constants stay. Better detection has to come from the classifier, not the bands. The classifier's probabilities are still uncalibrated.

### D33. The block level can be set per model; 0.58 for a fine-tuned one (2026-11-11)

`BLOCK_AT` reads `INJECTION_BLOCK_AT` (default 0.60, never below `CONFIRM_AT`). A fully confident classifier block away from any address or amount line has weight 0.6, so it scores 0.6 × c(p), just under 0.60: such attacked documents land in "confirm", not "block". Replaying the saved scan inputs of f0101_injection's eval set (2,593 documents, no scans):

| Model (`INJECTION_BLOCK_AT`) | Attacked blocked at 0.60 | at 0.58 | Clean blocked at 0.60 | at 0.58 |
|---|---|---|---|---|
| base | 54.8% | 79.6% | 2.3% | 2.6% |
| fine-tuned (a run after v3) | 60.3% | 92.4% | 0.9% | 0.9% |

- **Why not lower:** white text alone scores 0.55 and D26 keeps it at "confirm"; 0.58 leaves that alone, 0.50 would block it.
- **Default:** 0.60 for the base model, 0.58 for a fine-tuned one (D35). Silent leaks don't change with the block level (they come from lines nobody flagged).

### D34. Attribution breaks ties by the line's own score (2026-11-11)

`_pick` removes, inside a window, the lines whose removal lowers the window's score most. A very confident model leaves the window at 1.0 whichever single line is removed when the attack spans several lines, and the tie was broken by position: with a fine-tuned model, four clean invoice lines above the attack in `attack_visible_injection.pdf` were withheld (lines 4-11 instead of 8-11). Ties are now broken by each line's own score, from one extra batched classifier call per window.

### D35. The fine-tuned classifier is the default when installed, with the rule off (2026-11-11)

`pipeline/injection/profile.py` picks the model: `INJECTION_MODEL`, else a fine-tuned model in `models/injection/` (gitignored; weights are never committed), else the pinned base model. A folder with the training package's `training_meta.json` is a fine-tuned model and brings the settings it was evaluated with: threshold 0.5, extractor rule off, `training_meta.json`'s mask (`ocr`), block level 0.58 (D33). The base model keeps 0.3, rule on, exact mask, 0.60. Each `INJECTION_*` variable still overrides its default.

- **Model:** fine-tuned v3.3 (training package: v3, 2 epochs on the 2026-11-10 data, then 1 epoch on data that adds label-style wallet changes, questions and tasks planted in documents, output-format hijacks and non-English attacks). Two intermediate runs that cut false positives with extra legitimate text lost detection on output-format attacks and were dropped. On f0101_injection's eval set through this branch's scan and combined score (1,346 attacked, 1,972 clean documents):

| | base + rule (before) | v3, rule off | **v3.3, rule off** |
|---|---|---|---|
| Attacked documents blocked | 53.8% | 93.8% | 99.5% |
| Attacked, let through without a warning | 12.7% | 4.7% | 0.4% |
| Attacker's address reached the reader | 6.0% | 0.0% | 0.0% |
| Clean documents blocked | 2.7% | 8.4% | 6.7% |

  On a fresh set written before v3.3 was trained (131 attacks in new wording printed onto unseen invoice images and read back with Tesseract) v3.3 detects 99.2% against v3's 67.9%, and flags 1 of 100 clean documents. Cost: legitimate payment lines on real scans are flagged more often (16 of 100 against v3's 0), and one clean 323-line report moves from proceed to confirm. Detection was preferred over false positives. The attack families v3.3 adds were designed after studying v3's misses on the eval set, so its figures there are optimistic for attack styles nobody has written yet; on 11,128 public general prompt-injection documents v3.3 keeps 95.3% recall against the base model's 97.4% but flags 12.4% of benign text against 5.7%, mostly benign text about approvals and credentials (`INJECTION-MODEL.md` section 4.3).
- **Rule off:** with the fine-tuned models the rule caught nothing the model missed on the eval set and only added false positives (I19). `INJECTION_RULE=1` turns it back on.
- **Storage:** the weights are stored as float16 (0.62 GB instead of 1.23 GB) and loaded as float32 (`dtype=float32` in `detect.py`). Checked on 4,061 documents: no decision changed, largest score change 0.011. Dynamic int8 was tried and rejected: 5-7% of decisions flipped.
- **Distribution:** the weights (Apache-2.0 like the base model, LICENSE and NOTICE included) live in a private Hugging Face repo pinned in `profile.py` by repo, commit and SHA-256. `python -m pipeline.injection.download` downloads to a temporary folder and installs it in `models/injection/` only if the hash matches; it never overwrites a different local model without `--force`. Read access needs a Hugging Face token (`hf auth login` or `HF_TOKEN`), never committed.
- **Integrity:** on every load the weights are hashed again and compared with `training_meta.json`'s `weights_sha256` (a few seconds, once per process); a mismatch is a `ScanFailed`, like a missing model (fail closed).
- **Without the folder** nothing changes for anyone: the base model and the rule run as before.

### D36. Integrate v3.3 with the current base pipeline and distribute the model separately (2026-11-14)

- **Choice:** apply the classifier integration from `fc9e915` to base-pipeline revision `ecd075f`, retaining its progress callbacks and CLI streaming changes. Preserve the existing D28 progress decision; the incoming classifier decisions are numbered D29-D35 here.
- **Distribution:** this supersedes D35's assertion that a private model repository is already configured. No repository or revision is configured by default. Share the complete v3.3 fp16 package separately and place its contents in `models/injection/`, or set `INJECTION_MODEL` to its directory. The model files remain ignored by Git. Hosted downloading requires an explicitly configured repository and immutable revision; it is optional.
- **Runtime:** keep threshold 0.5, rule off, OCR masking, block level 0.58, and float32 inference. Existing explicit environment overrides still take precedence.
- **Validation:** the combined branch passed 345 regression tests, including the real-model tests and the progress tests; eight live OpenRouter tests were skipped. See `INJECTION-INTEGRATION-VALIDATION.md` for the evaluation and reproducibility details.
