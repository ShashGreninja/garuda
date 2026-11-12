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

### D27. The pipeline emits the `pay` intent; the fake engine checks it (2026-11-12)

Fixes BUG-025 (tests/bugs.md) and resolves ISSUES I17's payload part. `eth_transfer.prepare` builds `{"intent": "pay", "payer", "payees": [payee], "amounts": [amount]}` (lists of one), as docs/PIPELINE-OUTPUT.md section 2 requires. `schemas/engine/request.schema.json` now describes that intent (and rejects the retired shape), and `tests/fixtures/fake_engine.py` validates against the same schema plus equal list lengths, so a fake that accepts what the real engine refuses can't hide a contract break again. The schema is stricter than the engine on names on purpose (lowercase, trimmed), so `pipeline-outputs/valid/pay-payer-mixed-case-and-space.json` is an engine-only example. The JSON Schema stays the pipeline's source (not the pydantic model sketched in PIPELINE-OUTPUT 4.1); the spool `inbox/` handoff is still open (I17).

### D28. Quoted or forwarded text needs a named confirmation (2026-11-12)

Fixes BUG-030. Chosen over a new router output field (more model surface, needs live re-testing) and over refusing outright (users do ask "pay what this says"). Two layers:
- The router prompt says quoted, forwarded, pasted or "summarise/translate/explain this" text is someone else's and is chat unless the user clearly asks to pay it.
- Code backstop: `handler.QUOTED` (a "texted/emailed/wrote/says ...:" lead-in, quote marks, summarise/translate/explain/rephrase, "fyi", "from the group chat", "this message") makes `validate` ask "Do you yourself want to send <amount> to <payee> from <payer>?" once every field is known. The question names the resolved payee, so a switched payee is visible before the engine.
It is a word list (INADEQUACIES #22): wording outside it passes, and plain double quotes in a real request cost one extra yes.

### D29. What counts as task text (2026-11-12)

Fixes BUG-029 and BUG-037.
- A `chat` or `unclear` turn while a task is pending is added to `consumed`: it is not task text, so a pasted "send 2 eth to bob" can't ground bob or 2 for the pending "pay alice".
- An `E_UNSUPPORTED` message (except "several payments", whose follow-up "which one first?" needs the amounts) keeps the anchor but goes to `context_only`. `Session.amount_texts` (amounts, units, backstops) skips it; `task_texts` (payee and payer grounding) keeps it. "send alice $5" → "0.002 eth" now pays alice 0.002 instead of re-firing the fiat backstop forever.
- `cancel` with no pending task moves the anchor.

### D30. BUG-026 (invoice-fraud wording) is accepted residual risk (2026-11-12)

Decided by the branch owner. Business wording ("our wallet has moved, remit to …") scores 0.00 and passes the rule, and an invoice whose only address is the attacker's can't be told apart from a real one by its text. Comparing candidates with saved payee addresses (which would keep the `payee list` addresses in session memory) and a multi-address flag were considered and not taken now. What stands: the pick screen's fraud warning and taint reasons, and the engine's approval screen showing an unsaved one-off address. `test_payment_redirect_wording_is_flagged` stays a strict xfail with this reason; INADEQUACIES #21.

### D31. Document input: one normalised text, visible Markdown only, cheap limits first (2026-11-12)

Fixes BUG-016, 019, 027, 028, 034, 035.
- **NFKC once, in `ocr/adapter.py`.** The rule used to see raw text and the reader NFKC text, so a fullwidth address passed the rule and became real afterwards. Now every consumer sees the folded line, and `rules.ADDRESS`/`detect._ADDRESS` accept `0X`.
- **Markdown (`extract_md`).** Link targets, reference definitions, HTML comments and tags are removed, the link text kept: the reader sees what a viewer shows. Chosen over "treat addresses outside visible text as unverified", which needs a renderer to know what is visible.
- **Zip guard** from the ZIP directory before either Office path inflates anything: 50 MiB unpacked, 5,000 parts, 100:1 per part over 1 MiB.
- **Size before OCR:** text files over 64 KiB, other files over 20 MiB, refused from `stat()`. 64 KiB keeps the classifier under about 25 s (0.35 s/KiB measured) and is far above any invoice; 200,000 characters (`MAX_CHARS`) would still have cost about 70 s.
- **File names** are cleaned once (`sanitize.clean_file_name`) and only the cleaned name is shown or used as a reader source.
- **Taint flag** shows the actual reasons instead of a fixed "hidden characters were removed".

### D32. Chat input masking and display (2026-11-12)

Fixes BUG-031, 032, 033; BUG-040 decided.
- **Bare 40 hex** (no `0x`) becomes an opaque `<HEX_n>`: hidden from models, shown back to the user, never a payee (it may be a commit hash, so it isn't promoted to an address). Look-alike runs of 40+ hex characters (fullwidth, math digits) are folded to ASCII first, so `０ｘ…` is masked like `0x…`. Short runs aren't folded, so a lone "²" pick answer stays itself.
- **Typed token literals** (`<ADDR_1>`, `<WALLET_2>`, …) are neutralised to `‹ADDR_1›` before masking: only the vault mints tokens.
- **Display** strips control and format characters (keeping newline and tab) from every reply; handler questions only echo amounts and names that pass their patterns.
- **Transaction hashes stay refused** (fail closed: a 64-hex string can't be told from a private key). The reply now says "64 hex characters; if it is a transaction hash, leave it out".

### D33. Burn addresses refused in the pipeline; engine-side items left to the engine owner (2026-11-12)

BUG-043: the pipeline refuses the zero address and the precompiles (`0x01`-`0x0a`, `0x100`) as payees, typed or picked from a document (`E_BURN_ADDRESS`). The engine still accepts them, and BUG-042 (the engine's amount parser accepts `.5`, ` 1`, `1.`) is engine code; AGENTS.md says pipeline work never edits `policy-engine/`, so both are ISSUES I26 here and a row in policy-engine ISSUES.

### D34. Grounding, backstops and secret scanning tightened (2026-11-12)

Fixes BUG-017, 018, 020, 021, 022, 038, 039, 041.
- **Unit (017):** any other unit word anywhere in the task text asks `unit_mismatch`, unless the number is written right before the chosen unit; the 12-character window is gone.
- **Payer (018):** the planner's payer counts only if `_contains_phrase` finds it in the task text.
- **Pick answers (020):** `\d{1,3}` (Unicode `Nd` only), so `²` and `①` route like any text instead of crashing `int()`.
- **Secrets (021):** NFKC first; seed words are counted after splitting on punctuation and dropping numbering; 12 words within 16 tokens, and up to two typos that keep a word's 4-letter BIP-39 prefix; hex keys split by whitespace into groups of 4+; PEM headers case-insensitive; "my pw is …", "password <word with a digit>", "pass: …".
- **Fiat, network, schedule, relative backstops (022, 039):** currency words on either side of the number (yen, CHF, bucks, quid, US$, grand, …), more symbols, L2 names and "on base/scroll", daily/biweekly/quarterly/"in 3 days"/"on friday"/"next friday"/"twice a month", "the rest of the balance". Wallet names after from/to are skipped.
- **Exact amounts (038):** wei is computed from the decimal string with integers; more decimals than the unit allows is refused, never rounded.
- **Engine command (041):** an empty `POLICY_ENGINE_CMD` list or string is `E_CONFIG`.

### D35. `uv.lock` is committed; installs use `uv sync --locked` (2026-11-12)

Fixes BUG-012. `uv.lock` was gitignored, so every `uv sync` resolved the newest versions the `>=` ranges allowed, including the parsers that read attacker-supplied documents (Pillow, pypdfium2, openpyxl, python-docx). The lockfile (119 packages, with hashes) is now committed and AGENTS.md says `uv sync --locked`, as the engine has `Cargo.lock` and the extension `package-lock.json`. The `>=` ranges in `pyproject.toml` stay (they say what is compatible; the lock says what is installed). `pipeline/requirements.txt` is still exported `--no-hashes`; it is a convenience copy, not the install path.
