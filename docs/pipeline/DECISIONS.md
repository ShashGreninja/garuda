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

### D29. One P-LLM call that answers in chat or writes a program; the interpreter runs it (2026-11-13)

- **Choice:** the router + per-utility planner pair is replaced by one P-LLM call per user message (`pipeline/pllm/`). It returns `{"kind": "chat"|"program", "reply", "script", "schemas"}`. A program is a small Python subset run by our own AST evaluator (`pipeline/interpreter/runtime.py`); the P-LLM is not called again for that message. Details: docs/pipeline/new/.
- **Reason:** the team asked for this architecture. It also lets one prompt drive any of the 12 engine intents, several requests per prompt and document reads without a model call per step, and the P-LLM never sees untrusted data or results (CaMeL).
- **Rejected:** a JSON list of steps (easier to validate, but awkward for models to write loops and comprehensions over document rows); running model-written Python with `exec` in a sandbox (one escape is game over).
- **Supersedes:** the router/planner/`eth_transfer` design of `PLAN-f0101_pllm.md` and D19 (saved payee names are now in the prompt, as `query context` gives them; see D33).

### D30. The interpreter runs in a separate process with a JSON job and result (2026-11-13)

- **Choice:** `python -m pipeline.interpreter`, job on stdin, one result line on stdout (`interpreter/job.py`). The child gets the program, schemas, document paths and wallet names; not the conversation, the vault or the engine socket path. The parent trusts only the shape-checked JSON.
- **Reason:** the user asked for a separate process; it also keeps a crash, a hang (timeout) or a memory blow-up in a document parser away from the session holding the vault and the engine connection.
- **Cost:** about 0.5 s start-up per program. Same OS user, so not a sandbox (INADEQUACIES).

### D31. The P-LLM declares the Q-LLM's schema from a fixed set of field types (2026-11-13)

- **Choice:** `schemas` in the P-LLM output name fields and pick types from `address`, `eth_amount`, `decimal`, `integer`, `date`, `name`, `text`, `boolean`, `enum` (`interpreter/schema_types.py`). Code builds the Q-LLM's JSON Schema and validates every value; addresses and amounts must appear verbatim in the chunk.
- **Reason:** the user asked for the P-LLM to define the schema at each level; a fixed type set keeps every value checkable in code and stops open-ended blobs from reaching an intent.

### D32. A release gate in code between the interpreter and the engine (2026-11-13)

- **Choice:** `gate/release.py` checks every value by provenance and field kind: document values are refused in sensitive fields (all of `config`, payer, hashes, URLs) and need the user's yes for payees and amounts; P-LLM literals must be grounded in what the user typed; then tokens are unmasked, the envelope and meta added and the payload validated with the pipeline-output models.
- **Reason:** the interpreter only reports what the program queued; something has to enforce the trust rules the old `flow_policy` did before anything reaches the engine. Agreed in the plan review.

### D33. The engine is reached only through the daemon socket; the P-LLM's grounding is `query context` (2026-11-13)

- **Choice:** `engine/client.py` speaks ENGINE-SOCKET.md (hello, query, submit, sequence, answers to prompts). `policy-engine run <file>` is no longer used. Before each P-LLM call the pipeline asks `query context` and `query schema`.
- **Reason:** `policy-engine-daemon-intents` makes the daemon the only interface for clients; `run` is engine-user only there. `query context` is the engine's stated grounding for the model (PIPELINE-OUTPUT section 8).
- **Supersedes:** D27 (handoff by `policy-engine run`) and D19 (no saved payees in the prompt).

### D34. Local Ollama when it is running, else OpenRouter (2026-11-13)

- **Choice:** `Settings.local_enabled()` probes `OLLAMA_HOST/api/tags` (1.5 s, cached 60 s) and needs the configured models pulled; otherwise the gateway goes straight to OpenRouter (`openrouter/free` by default). Roles are now `pllm` and `qllm`.
- **Reason:** the user asked for local first with OpenRouter free models as the fallback; probing avoids a 60 s local timeout per call when Ollama isn't running.

### D35. Web input is a placeholder (2026-11-13)

- **Choice:** `fetch_web` is in the catalog as unavailable; the interpreter refuses it with `E_WEB_UNSUPPORTED`; `pipeline/readers/web/` holds only the plan.
- **Reason:** the user asked to leave web input for later. The plan (docs/pipeline/new/WEB-PLACEHOLDER.md) reuses the document path so web text gets the same injection scan.

### D36. Use the extractor and classifier from f010102_ocr_injection, copied into the current layout (2026-11-14)

- **Choice:** `doc_tools/extractor.py` -> `pipeline/ocr/extract.py`, `doc_tools/injection_classifier/*` -> `pipeline/injection/`, `doc_tools/doc_contract.py` -> `pipeline/core/doc_contract.py`, changed for the rules below. The model is `icefireman/injection_classifier_eth@89c8fc5a` in a git-ignored folder. The old adapter, detector, combined score (D26), address-override rule and Horizon model are removed.
- **Reason:** the branch's extractor keeps unverified text and counts hidden characters, and its model is trained for this wallet's documents. The branch is an orphan commit, so files are copied rather than merged; we own the copies.
- **Supersedes:** D21-D26 (the OCR/scan messages with fixed macros, the Horizon classifier, the combined score and its bands).

### D37. Five line tags; injection lines never reach the Q-LLM; white text only at easy (2026-11-14)

- **Choice:** `verified`, `unverified` (text layer read, OCR disagreed), `ocr_only` (OCR only), `white_text` (any hidden kind, the whole line, kept for the classifier and the user), `injection` (classifier-flagged). Every line is classified, including white text. Withheld lines are replaced by placeholders wherever stored; their addresses become suspects. `unverified` and `ocr_only` lines are read, labelled `reliable_unverified` / `unreliable_unverified`. Details: docs/pipeline/new/DOCUMENT-SAFETY.md.
- **Reason:** agreed with the user (2026-11-14): verifying OCR-dependent values is left to the engine's approval card via meta 405/601, not asked by the pipeline.

### D38. One risk score S and three safety levels (2026-11-14)

- **Choice:** S = max(I/I_max, r/r_max, [u > u_max], W, m·[M ≥ 0.4], a·[I ≥ 1]) with per-level limits; bands proceed / report / ask / block; easy never asks; the unverified share only blocks. Level from `PIPELINE_INJECTION_LEVEL`, `--safety` or the chat command `safety`, default medium.
- **Reason:** the user wanted one number per document and a choice of strictness. M (highest chunk score) replaces the source branch's `delta_dash` average, which dilutes one bad chunk in a long document. Writing the tests showed the plain ratio form asked on easy and on a sub-limit unverified share, against the agreed table; both were fixed (easy never asks, `[u > u_max]`).

### D39. Documents are prepared at attach time, in a separate process (2026-11-14)

- **Choice:** `Session.attach` runs `python -m pipeline.readers.document` (extract, classify, decide), shows the report and asks there; the interpreter gets only the prepared readable lines and never opens the file.
- **Reason:** the interpreter process has no UI, and the user's yes/no must come before any model reads the document. The interpreter no longer loads OCR or the classifier model.
- **Rejected:** stopping the program at `parse_document`, asking, and running it again (two runs, more state).

### D40. Meta 405, 601, 604, 605; 600 is now R (2026-11-14)

- **Choice:** recorded in PIPELINE-OUTPUT 9 and 9.1 (policy-engine D108, ISSUES I41): 405 source lines with reliability, 601 least reliable, 604 level, 605 S; 600 = 1.0 if a line was flagged else M.
- **Reason:** lets the engine show the user which lines an unverified value came from before approval.


### D41. Web pages and pastes go through the document path: same classifier, formula and levels (2026-11-15)

- **Choice:** a web page (`$webN`) and a long paste (`$pasteN`) become tagged lines in the document message shape (`core/doc_contract.py`) and go through `readers/document/prepare.prepare_message`: the injection classifier, `decide()` with the session's level, sanitise, secret scan. Hidden page text is a `white_text` line, counted and withheld exactly as in a document. The formula and its limits are unchanged; only `report_text` got a label ("Web page", "Pasted text"). The Q-LLM reads them with a P-LLM schema like a document. Details: docs/pipeline/new/WEB.md, PASTE.md.
- **Reason:** agreed with the user (2026-11-15): one risk score for every untrusted source, without changing the agreed document formula.
- **Rejected:** extra score terms for web pages (render mismatch, hidden payment data, look-alike letters, no browser).

### D42. The web-extract branch was copied over, not merged (2026-11-15)

- **Choice:** from `f0101_web_extract_and_detect_cpy_paste` (`ingest/`): `web.py` → `readers/web/fetch.py`, the Markdown builder of `html_clean.py` → `readers/web/page.py`, `normalize.py` → `readers/web/normalize.py`, the reader of `paste.py` → `readers/paste/terminal.py`, its table detection → `readers/paste/prepare.py`. Left out: `tables.py` and `extract_csv`/`extract_image` (`ocr/extract.py` already reads PDF, CSV and images into tagged lines), `pdf_hidden.py` (PyMuPDF is AGPL-3.0; `ocr/extract.py`'s render check covers the text tricks), `web_render.py`/`visual_check.py` (replaced, D43), `bundle.to_report`/`to_markdown` (one report format, `decide.report_text`), its CLI, its root `pyproject.toml`, `route()`'s writing of pastes to disk.
- **Reason:** the branch shares only the first two commits with this one and is a separate project at the repo root; a merge would add a second PDF reader and a second project.

### D43. The browser check is an element check in Playwright's pinned Chromium (2026-11-15)

- **Choice:** `readers/web/browser.py` opens the fetched HTML in Playwright's headless Chromium with page JavaScript off, loads the page's stylesheets and images only through `safe_fetch`, and asks the browser per text node whether it is laid out, visible, opaque, large enough, on the page, not clipped, not the background colour and not covered. Chromium is downloaded by `ensure_installed()` the first time a message names a site. No Chromium → the page is not read.
- **Reason:** the source branch's check needed the user's own Chrome on PATH and silently skipped when it was missing, and screenshot OCR misreads small or decorative text (false positives) and can't see text hidden only by an external stylesheet. The spike (2026-11-15) showed `page.evaluate` runs with page JS off, the page's own script didn't, and all four CSS/display decoys of the sample were caught in under a second.
- **Rejected:** the user's installed Chrome (not shippable), a Docker image (later, for servers), evaluating CSS in Python (no layout).

### D44. Web pages are fetched when the message arrives; fetch_web takes a handle (2026-11-15)

- **Choice:** `Session.ingest` turns every web address into `$webN` and fetches and checks the page before the P-LLM is called, like `attach` (D39). A page that can't be fetched, can't be checked, is blocked or is declined is kept as unusable: the message goes on, the P-LLM sees "could not be read", and `fetch_web` on it stops the program with the reason. `fetch_web` accepts only a `$web` handle; a URL in the script is refused.
- **Reason:** the user's choice (all sources checked as soon as they come in); the ask must come from the parent's UI; the P-LLM must never choose which address is visited (exfiltration through a query string, SSRF). The cost, sites only mentioned are fetched too, is ISSUES I33.

### D45. Paste routing: 160 characters, and the user's own text isn't a paste (2026-11-15)

- **Choice:** a paste of at most 160 characters stays inline as typed text and isn't classified; a longer one becomes `$pasteN` and is checked. A paste of text the user already typed in this message or an earlier one counts as typed. A blocked or declined paste stops the message.
- **Reason:** agreed with the user (2026-11-15): "under two lines" as a character count; a pasted address must keep working; copying your own words isn't third-party content.

### D46. Q-LLM chunking: whole lines, bigger chunks, table headers, records merged in code (2026-11-15)

- **Choice:** `qllm/extractor.py` replaces the 1500-character `RecursiveCharacterTextSplitter` with `chunk_lines`: whole lines, ~6000 characters, ~400 overlap, cuts before a heading or after a table, a continued table's header repeated. Partial records are kept per chunk and merged after the last chunk (`merge_records`): records that agree on every field they both have are joined when they share an address or name or one adds nothing; for a single-record schema the parts are combined when no field disagrees; `required` is checked after the merge. 60 records per chunk; `MAX_CHUNKS` follows `MAX_CHARS`. The local Q-LLM gets `num_ctx` 16384 (`QLLM_NUM_CTX`). Applies to documents too.
- **Reason:** with 1500-character chunks an invoice with the payee at the top and the total at the bottom was lost (each half dropped for a missing required field), overlapping chunks produced near-duplicates that made `pay()` fail on a repeated payee, and later table chunks had no header. The Q-LLM still sees one chunk at a time and every value is still checked against the chunk it came from.
- **Rejected:** feeding the records found so far into the next chunk's prompt (a 7B model drops rows when recopying a list; grounding would have to move to the whole document).

### D47. Link targets with payment data are kept, as unverified lines; look-alike letters only flagged (2026-11-15)

- **Choice:** a link whose target holds an address, ENS name or e-mail keeps the target next to its text (as on the source branch); the line is `unverified` because the target isn't drawn. Links are never visited. Look-alike letters (mixed-script words) are flagged in the report and folded to Latin only in the classifier's copy, for web pages only, not in S.
- **Reason:** the user's choice (2026-11-15); the source branch measured the Q-LLM missing a payee whose address was only in an Etherscan link. Look-alike letters in the score and for documents are ISSUES I35.

### D48. Hidden page furniture is withheld but not counted (hidden_ui) (2026-11-15)

- **Choice:** a new line tag `hidden_ui`, web pages only. A line whose hidden text is hidden the way page furniture is (no layout box, `visibility`, clipping, a tiny box) inside a menu, navigation, dialog, closed `<details>`, popover or an element a control opens (`aria-controls`, `popovertarget`, `data-bs-target`), or whose counted hidden text is one short label (4 words or fewer, no digits, no address or ENS name), is `hidden_ui`. It is withheld like `white_text` on medium and hard (read on easy), scored by the classifier (a flagged one becomes `injection` and counts in Ic), and its addresses become suspects; it is not counted in WT, I or S, and the report says how many there were. Colour, transparency, tiny text, off-page and covered text always stay `white_text`. The formula and its limits are unchanged.
- **Reason:** agreed with the user (2026-11-15) after measuring real sites: ethereum.org had 43 `white_text` lines and a GitHub repo page 141, almost all dropdown menus and "skip to content" links, so every real site blocked on medium (ISSUES I34). With D48: 4, 5 and 0 counted lines on ethereum.org, GitHub and docs.python.org; the sample's 4 planted decoys still count and still block. Hiding text in a menu gains an attacker nothing: it is never read on medium or hard, the classifier still scores it, its addresses are still refused.
- **Rejected:** higher web limits (the share-of-lines term still blocks), ignoring hidden web text (loses the main signal).

### D49. The pipeline is a helper behind the front end (2026-11-13)

- **Choice:** the pipeline never connects to `engine.sock`. The front end (the terminal `wallet`, later the extension bridge) starts it and talks JSON lines over stdin and stdout: the pipeline answers with requests, and sends a `query` line when it needs engine data mid-plan; the front end forwards it and returns the answer. See the policy engine's D94.
- **Reason:** the approval card and the keystore password stay in the front end the user typed into, and the pipeline needs no socket access.

### D50. If/else folds into the plan; the model knows the date and how the engine works (2026-11-14)

- **Choice:** a conditional prompt becomes one plan with `if` items (a read: a wallet's balance, a payee's weekly cap left, or the first cell of an insight query; a comparison; `then` and `else` items). The interpreter runs the read, compares exact decimals and sends only the chosen branch; the value is shown to the user and never returned to the model. The Groq stub (`wallet/src/llm.rs`) does this today as `{"plan": [...]}`, `parts` kept as an alias. The system prompt now states today's date, how to turn "until <date>" into `counts`, and what the engine does (caps, cards, passwords, reads, what answers `unsupported`).
- **Reason:** CaMeL: the P-LLM writes the program once from the prompt alone, and data it never saw drives the branch. The engine keeps checking every request as usual, so a condition can't loosen a cap. Without the date the model picked a start in June 2026 and the engine refused every recurring prompt (`bad_request`, a start before today).

### D51. Payment requests: create, mark paid, cancel, read (2026-11-14)

- **Choice:** "ask X to pay me", "request money from X", "invoice X" is `{"intent":"request","wallet":null,"counterparty":"<name or address>","amount":"<ETH>"}`, never `pay`; "X paid me" is `{"intent":"request","action":"mark_paid","id":<n>}` and "cancel my request to X" is `{"intent":"request","action":"cancel","id":<n>}`, with the number from `query context`'s `requests` labels; "has X paid me" and "my requests" are `status` with section `requests`. The Groq stub (`wallet/src/llm.rs`) and the mock (`request 0.5 eth from alice`, `ask alice for 0.5`, `requests`, `mark request 3 paid`, `cancel request 3`) do this today. See the policy engine's D102.
- **Reason:** the engine resolves the names and shows the card, so the model only names who and how much, the same as for a payment. The engine doesn't check the chain, so "paid" comes from the user, and the card confirms it.

### D52. The history schema lists three more tables (2026-11-15)

- **Choice:** `query schema` now also lists `receipts`, `node_errors` and `responses` (policy engine D103, PIPELINE-OUTPUT section 8), so the model may write `insight` SQL over what the chain and the engine answered. No intent or field changed, so nothing on the pipeline side needs to change.
- **Reason:** the engine now keeps receipts, node errors and its own answers; the user asked for them to be logged and readable.

### D53. A `wallet` intent for adding a wallet (2026-11-15)

- **Choice:** the pipeline may emit `{"intent":"wallet","action":"add","name":"<name>"}` (PIPELINE-OUTPUT section 3, policy engine D105) when the user asks to add a wallet. There is no `create`: a request to make a new wallet gets no intent, and the user makes the key with `cast wallet new`, then adds it. Only the name: the keystore file is picked and the passwords typed on the engine's prompts. A request with a file path is refused.
- **Reason:** the user asked for wallets to be added from a prompt, without letting the model choose which file the engine reads.

### D54. ENS names as payees (2026-11-15)

- **Choice:** the pipeline may write an ASCII `.eth` name the user typed wherever a payee goes (`payees[]`, `tag_link.payee`, status `payees[]`) and as `payee_add.ens` instead of `address` (PIPELINE-OUTPUT sections 1 and 3.2, policy engine D106). It never writes a name the user didn't type, and never resolves one itself: the engine looks it up on Sepolia and shows the address on the card.
- **Reason:** the user asked for ENS names to be resolved; keeping the lookup in the engine means a model can't choose the address.

### D55. The pipeline speaks `docs/PIPELINE-STDIO.md` to the wallet (2026-11-16)

- **Choice:** the pipeline's own CLI, socket client and terminal UI give way to `python -I -m pipeline.serve`, the child the wallet starts (D49, policy engine D109). The five `UI` moments become `ui` lines the wallet draws; engine reads go out as `query` lines the wallet relays; the released requests come back as one `reply` in the Groq stub's shape (`chat`, a request, `steps`, or `plan` with `if` items the wallet evaluates, D50). Model settings arrive in `hello`/`config` instead of env and `.env`: per role a primary and an optional fallback, each `local` (Ollama) or `remote` (any OpenAI-compatible endpoint with the user's key, OpenRouter by default), and `on_fail` `auto`, `ask` or `off`. The child calls `prctl(PR_SET_DUMPABLE, 0)` first.
- **Reason:** the user made the wallet TUI the only front end (2026-11-16), and asked for local and remote models to be switchable per role with a user-chosen fallback.

### D56. Conditions are planned by the pipeline and read by the wallet (2026-11-16)

- **Choice:** supersedes the part of D50 where the interpreter runs the read. `read_balance(wallet)`, `weekly_left(payee)` and `insight_value(sql)` return a handle, never a value; the interpreter only allows one in an `if` test against a number literal, runs both branches and records the condition. The gate checks the condition's argument like the field it names and its number like an amount, then releases mode `plan`: requests and `{"if": {"read", <arg>, "op", "value"}, "then", "else"}` items in the wallet's `pipeline::Item`/`Cond` shape (PIPELINE-STDIO `reply`). The wallet reads the value and runs one branch; the value never reaches the pipeline.
- **Reason:** the user chose the wallet as the evaluator (2026-11-15): it already evaluates `Cond` for the stub, it holds the engine socket, and the pipeline then never holds a balance or a cap. Only a top-level `pay` carries its attached file (`Released.attachments`); see INADEQUACIES 32.

### D57. Request ids and ENS names are grounded like payees (2026-11-16)

- **Choice:** a `request` `id` is released only if the user typed the number or it is the `#<n>` of a `query context` request label the planner was shown (`GateInput.request_labels`). An ENS name is released only if the user typed it whole (`alice.eth` is not grounded by `bob.alice.eth`). Both are lowercased and trimmed at the gate.
- **Reason:** a document or a model must not be able to mark someone else's request paid or cancel it, nor turn a typed name into a different ENS name the engine would resolve.

### D58. Each model role has a primary, a fallback and an `on_fail` policy, local or remote (2026-11-16)

- **Choice:** `pllm` and `qllm` each take a `primary`, an optional `fallback` and `on_fail` (`auto`, `ask`, `off`), set by the wallet in `config` (PIPELINE-STDIO section 5, `Settings.from_config`). A model is `local` (Ollama) or `remote` (any OpenAI-compatible endpoint the user names, with its own key; OpenRouter is the default). The `cloud` backend is renamed `remote`; `Settings.from_env` stays only as the dev and test seed. Details: `docs/pipeline/new/MODELS.md`.
- **Rules:** `local.host` must be loopback (local calls are not masked, so they must stay on the machine; the user kept it so, 2026-11-16). Every remote call is masked, with a PII-only `CloudMasker` when the caller passed none. OpenRouter always gets `provider.data_collection: deny`; `OPENROUTER_DATA_COLLECTION` is gone. `ask` with no asker means no fallback. A local primary is checked per model (`ollama_has(host, model)`), not for all roles at once.
- **Reason:** the user asked for the P-LLM and the Q-LLM to switch between local and remote inference easily, with a remote of their choice and their own key, and for the user to decide when the fallback is used (2026-11-15).

### D59. The pipeline runs only as the wallet's child (2026-11-16)

- **Choice:** builds D49 and D55. `pipeline/serve.py` is the only entry point; `__main__.py`, `TerminalUI`, `cli_progress.py`, `orchestrator/commands.py`, the socket client and `scripts/` are gone. `RelayUI` sends the five UI moments as `ui` lines and `fallback` asks; `RelayEngine` sends reads as `query` lines; the graph returns the `Released` and `serve.reply_of` turns it into the reply shapes. The interpreter child gets the wallet's `config` (`Settings.from_config`); when its Q-LLM fails under `ask`, it stops with `E_MODEL_ASK`, the parent asks the wallet (`ui fallback`) and reruns the job with `on_fail` `auto` (once / always) or `off` (never). Every pipeline process calls `core/nodump.no_dump()` (`PR_SET_DUMPABLE` 0) first and starts its children with `python -I`. `hello.documents` is true only when torch, transformers and the classifier's `config.json` are present.
- **Reason:** the user made the wallet TUI the only front end (2026-11-16). The interpreter child can't talk to the wallet itself, so the question is asked in the parent, the only process holding the pipe.

### D60. Ollama gets the schema without size bounds, and the P-LLM gets its own context size (2026-11-16)

- **Choice:** `models.grammar_schema` drops `maxLength`, `minLength`, `maxItems` and `minItems` from the schema passed to Ollama as `format`; the reply is still validated against the full schema in `ModelGateway._call` (and repaired once), so the bounds still hold. The local P-LLM is called with `num_ctx` `Settings.pllm_num_ctx` (16384, `PLLM_NUM_CTX`), as the Q-LLM already was.
- **Reason:** with Ollama 0.33 the P-LLM output schema's `script` `maxLength` 6000 became the grammar rule `char{0,6000}`, which llama.cpp refuses ("number of repetitions exceeds sane defaults"), so every local P-LLM call failed with `HTTP -1` (`E_MODEL_UNAVAILABLE`). Once that was fixed, the P-LLM ran on Ollama's default 4096-token context; its ~7100-token system prompt was cut from the front, and the model saw only the ENGINE SCHEMA tail and answered every message as a SQL helper. Found on `qwen3.5:9b` (2026-11-16).

### D61. One committed flow tracer for the real run, `FLOWTRACE=1`, dev mode only (`MVP_logging`) (2026-11-16)

- **Choice:** `pipeline/devtools/flowtrace/` (committed) replaces the git-ignored `flowtrace/` folder, which ran its own chat loop against a fake engine and hooked `EngineClient`, a class the pipeline no longer has. With `FLOWTRACE=1` the wallet (dev mode only) and the pipeline log what crosses every boundary into one `0600` JSON-lines file under `$XDG_STATE_HOME/ethereum-wallet/flowtrace/`. The wallet logs its side: the pipeline's stdin and stdout, `engine.sock` both ways and what the user was shown. The pipeline logs its stages as `FT <json>` lines on stderr; the wallet keeps those in the same file and the rest in `pipeline.log`. The interpreter child (which also runs the Q-LLM) writes a temp file in the session dir that the parent forwards. `python -m pipeline.devtools.flowtrace` renders the latest run (HTML, terminal or live).
- **Adding logging:** `@trace(stage)` on a function, `point(stage, title, data)` inside one, `watch("module:Class.method", stage)` from outside, or `watch_all(class, stage, prefix="_tool_")` for a family. New intents and interpreter tools are logged by the existing hooks. A test fails when a hook target no longer exists.
- **Safety:** a line carrying a `secret` is never parsed by the wallet, keys that look like secrets are masked, base64 is cut, and a `turn`'s typed text is logged only by the pipeline's ingest hook after its secret scan accepted it. The setgid wallet never traces and never passes `FLOWTRACE`; the pipeline installs the hooks only on a `dev` hello. No sandbox access is added.
- **Reason:** the team needs to see what each part really sends the next, against the real models and the real daemon, and to extend that logging as the pipeline grows. The user asked for it on 2026-11-16 (real values, not masked: it is the developer's own run).

### D62. A message that only asks to fetch or read a handle is a chat reply (`MVP_logging`) (2026-11-16)

- **Choice:** `pipeline/pllm/prompts/system.txt` tells the P-LLM that `fetch`, `open`, `get`, `read`, `show`, `visit`, `look at` or `summarize` of a `$web`, `$doc` or `$paste` handle, with no action named, is a chat that asks what to do with it. A program must queue at least one intent. "Web pages" is no longer in the refusal list (it contradicted the `fetch_web` tool), and an example `fetch $web1` was added.
- **Reason:** the flow trace of "fetch www.google.com" (2026-11-16) showed the planner writing `page = fetch_web("$web1")`; the interpreter ran it, queued nothing, and the gate rejected it with a generic `E_PLAN_REJECTED`. The tool's name made the 7B model treat the verb as a program. Checked on `qwen2.5:7b-instruct`: fetch-style messages answer in chat 12 of 12 times, and "pay the people on $web1 ...", "pay the invoice in $doc1" and "pay rahul 0.01" stay programs. A code-level fallback (turn an empty program into a chat reply) is not done; the gate's rule stays strict.


### D63. Flowtrace is installed only when asked for, and a missing or broken tracer never stops the pipeline (`MVP_flowtrace_fix`) (2026-11-17)

- **Choice:** `pipeline/devtools/__init__.py` gains `install_flowtrace(*roles)`. It does nothing unless `FLOWTRACE` is set to a value the wallet also reads as on (not `""`, `0`, `false`, `no`, `off`), and if `pipeline.devtools.flowtrace` is missing or its `install` raises, it logs a warning and returns `False`. `serve.py`'s dev-mode `hello` and the interpreter child (`FLOWTRACE_CHILD_FILE` set) call it instead of importing the package directly. The root `.gitignore` rule becomes `/flowtrace/`. Refines D61.
- **Reason:** on MVP (520464f) every dev-mode `hello` imported `pipeline.devtools.flowtrace` whether or not `FLOWTRACE` was set, and the package was not in git (I48), so the child died on its first message under `demo.sh` and `--mode dev` and the wallet fell back to the mock: the real pipeline never ran. 28 offline tests in `tests/serve` failed the same way.
- **Now:** dev mode runs the real pipeline with or without the tracer; `tests/devtools/test_install.py` covers the off words, the missing package and a dev-mode turn with `FLOWTRACE=1` and no package.

### D64. Unused code and stale docs removed (`MVP_flowtrace_fix`) (2026-11-18)

- **Choice:** removed `pipeline/core/provenance.py` (nothing imported it; `interpreter/values.py` carries provenance), the dependencies `langchain-huggingface` and `langchain-text-splitters` (never imported; I38), and the docs of finished work: `PLAN-f0101_pllm.md`, `PLAN-f010104_web_copy_pipeline_integration.md`, `PLAN-f04_exchangeratefetch.md`, `E2E-SETUP.md` (superseded by `new/RUN-E2E.md`) and `new/CHANGES.md`. `pipeline/requirements.txt` lost only those two packages' lines; nothing else was re-exported.
- **Reason:** dead code and documents that described branches already merged; the policy engine's own plans went the same way in D113. Asked for by the user (2026-11-18), together with policy engine D131.

### D65. The pipeline emits every change the engine accepts: `directory`, `settings`, `preferences`, and Live `mandate`, `deposit`, `tx_control` (`wallet-engine-admin-messages`) (2026-11-18)

- **Choice:** with the engine's `admin` message gone (policy engine D135), the catalog renames `config` to `directory` (`DIRECTORY_CHANGE_FIELDS`; `tag_remove` Live), adds `settings` (`action` only) and `preferences` (`batch_mode`, `recurring_method`, `watchdog`, at least one), marks `mandate`, `deposit` and `tx_control` Live, and widens them: `deposit` `rotate`, `tx_control` `clear_pending` (no `target`), `network` `calibrate`. The planner prompt says a `settings` change must be the only request and that a password is never an argument.
- **Provenance:** every field of `directory`, `settings`, `preferences`, `mandate`, `deposit` and `tx_control` is `untrusted="never"`: a value read from a document is `E_FLOW_BLOCKED`. Hashes and `#<id>` are grounded only by what the user typed.
- **Settings alone:** `gate.release._settings_alone` refuses a plan with a `settings` request and anything else (another submit, a sequence step, a branch, a second settings) with `E_PLAN_REJECTED`; the detail names the change ("turning on pipeline reads has to be sent on its own") so the user knows why the prompt didn't go through.
- **RPC from chat:** the user chose to let a prompt add a provider. A typed URL is a `$webN` handle the planner never sees, so the planner writes `url="$web1"` and the gate puts the typed URL back. Intake still opens it once in the headless browser, as it does any typed URL.
- **Secrets in typed URLs (bug fixed):** intake replaced typed URLs with `$webN` before the secret scan, so an API key inside a URL was never scanned, was fetched, and was kept in meta 105. The scan now covers the typed URLs before anything is fetched, and when it drops a turn that holds a URL it suggests `/rpc add`, which the wallet handles without a model.
- **Preference replies:** I47's `{"intent": "preference"}` reply stays for what lives in the wallet (the default wallet, a role's model); engine preferences and settings are now ordinary intents the engine asks about.
- **Reason:** the user wants every change available from a prompt; the engine's prompts and this gate are the guards (policy engine D135).

### Policy engine D137: removed payees are retired (2026-11-16)
- **Contract change, from the engine side:** `payee_remove` now retires a payee instead of deleting it. `status` gains a `retired` section and a `status` on each `payees` entry (`active` or `retiring`); see `PIPELINE-OUTPUT.md` 3.5. A retired name no longer resolves (`unknown_payee`), and a recurring request for a retiring payee is refused (`payee_retiring`).
- **For the pipeline:** nothing it sends changes shape. It should not offer a retired name as a payee, and may read `retired` to tell the user who an address used to be (ISSUES row for the pipeline).

### D66. `settings` `unflag` and `preferences` `speedup_limit` (policy engine D138, D139) (`MVP-pr50-port`) (2026-11-18)
- **Contract change, from the engine side:** `SettingsOutput.action` gains `unflag` (clears the prompt guard's session flag, policy password; the gate's "must be alone" refusal names it "clearing the session flag"), and `PreferencesOutput` gains `speedup_limit` (`economy`, `normal`, `express`). Both are in the catalog spec and in the P-LLM's settings and preferences rule; the JSON Schemas are regenerated.
- **For the pipeline:** nothing else changes shape. The engine's strike counting (policy engine D138) is a socket message the wallet sends, never an intent, so the pipeline can't emit one.
### D67. `rate` is Live: the engine answers it, so the catalog marks it `live` and the same-asset check moves into the model (`MVP-intent-swap`) (2026-11-18)

- **Choice:** `rate` in `catalog/spec.py` is `live` (it was `parsed`, which told the planner "not built yet"). Its `amount` doc now says the default is the engine's fixed quote size (0.01 ETH, 10 USDC), not 1, and the field docs say ETH or USDC only. `RateOutput` refuses `base == quote`, as `SwapOutput` refuses `sell == buy`, so the pipeline and the engine agree (`pipeline-outputs/invalid/rate-same-asset.json`). `valid/rate-usdc-eth.json` is the second example.
- **Nothing else changes here:** the rate is produced and trusted by the engine (policy engine D136), shown to the user, and never fed back to a model: it travels the same relay-query route as other reads (`pipeline/engine/client.py`). The engine's payload field is `effective_rate`, not `rate`.
- **`offchain/rates.py` is superseded** by the engine's `rates.rs` for the wallet. It stays until its owner removes it; it still uses the Trading API, an API key and the field name `rate`.
- **Why:** the planner should offer `rate` now that it works, and a request the engine would refuse should fail at the model first.

### D68. CPU PyTorch is the default; CUDA is opt-in (`MVP_fix_1`) (2026-11-17)

- **Choice:** `torch` is an optional `cpu` or `cuda` extra. Setup and demo install the CPU wheel by default; `setup-engine-user.sh` asks whether to use the CUDA wheel. The classifier continues to choose CUDA only when `torch.cuda.is_available()`.
- **Reason:** most users do not have an NVIDIA GPU, and CUDA packages add a large download; CPU inference remains supported.

### D69. `activity`: what the chain saw, not what the engine sent (2026-11-15)

- **Choice:** "money I received", "did X pay me", "payments from my other app", "transactions not in my history" are `{"intent":"activity","direction":"in"|"out"|"all","counterparty":...,"unsynced":true|false,"since":"7d"|"YYYY-MM-DD"|null}` (PIPELINE-OUTPUT 3.9, policy engine D145). "Show my payments" stays `history`. "Has X paid me" moves from `status` `requests` to `activity` with `direction: "in"` and `counterparty: X`; the engine says which open request the transfer fits. "X paid me" (the user says so) stays `request` `mark_paid`.
- **Reason:** the engine can now look on chain (Ephemery, through the indexer), so a question about receiving money is answered from the chain, not from the user's word. The rows go to the user, never back to the model, like the other reads.

### D70. "My transactions" is `history`, which now includes the chain (2026-11-15)

- **Choice:** "my last N transactions", "recent payments" is `history` with `limit: N`, never `insight`. On Ephemery the engine adds the chain's transfers to the rows (policy engine D147). "How much did I spend / receive" and "how many transactions" are `insight` over the view `all_transfers`, never `transactions` alone: a payment from the same address through another app is still the user's.
- **Reason:** one place for the list the user expects, with money received in it, and a table the model can SELECT from for totals. The model never sees the rows.

### D71. Lists by direction, last-N in a subquery, and one retry after a refused read (2026-11-15)
- **Merged into MVP (`MVP-pr48`, 2026-11-20):** written on `policy-engine-daemon-inbound` as D12-D14. On MVP the wallet's in-process model (`llm.rs`, policy engine D110) is gone, so these describe what the Python pipeline should do; pipeline I53-I55 carry the work.
- **Choice:** "list my expenses / expenditure / outgoing payments" is `{"intent":"history","direction":"out"}`, "money I received" `direction: "in"` (policy engine D148); "the last transaction(s)" with no number is one. Totals of the last N choose the rows in a subquery: `SELECT coalesce(sum(amount_gwei),0) AS spent_gwei FROM (SELECT amount_gwei FROM all_transfers WHERE direction='out' ... ORDER BY at DESC LIMIT N)`; times compare with `unixepoch(...)`; counts are `count(*)`; the other side is named and grouped by `counterparty`; amounts keep a `_gwei` or `_wei` name and are never divided. The Groq/Ollama stub (`wallet/src/llm.rs`) carries these as rules and question → answer examples, and before sending: rewrites SQL with `engine_proto::sql` (`fix_sql`, also for `if` conditions) and drops a stray trailing `}`; reads an answer whose only key is a read intent (`{"status":["requests"]}`) as that intent; turns `history` `status: "sent"` into `direction: "out"`; and takes a request written inside a `chat` line. When the engine refuses the model's SQL (`refused`, "query refused") or its read (`bad_request`), the turn leaves the chat history and the model is asked once more with the engine's error (`retry_prompt`). The wallet shows `*_wei` columns in ETH, like `*_gwei`. `wallet/src/eval.rs` is the live check: `WALLET_LLM=ollama cargo test -p wallet --release eval -- --ignored --nocapture` (`EVAL_ONLY=<text>` for a subset).
- **Reason:** the 9B local model copied example numbers, summed for "how many", grouped by a column that is NULL for unsaved addresses and compared Unix seconds with text; examples fixed most of it, and the code fixes the shapes no prompt makes reliable. 24 of the eval's 96 phrasings are held out (unlike any example); 23 pass. The engine still re-checks every request and every payment has a card.

### D72. The pipeline emits `activity`, and `history` takes `direction` (`MVP-pr48`) (2026-11-20)

- **Choice:** `catalog/intents.py` gains `ActivityOutput` (PIPELINE-OUTPUT 3.9, policy engine D145) with the engine's rules: `direction` one of `in`, `out`, `all`; `since` a span (`7d`, `24h`, `30m`, `2w`) or a UTC day; `limit` at most 500; at most 32 `wallets`, each a plain name; `counterparty` a payee name, ENS name or address. `HistoryOutput` gains `direction` (policy engine D148). The catalog entry tells the planner that "did X pay me" is `direction: "in"` with `counterparty` X and "not in my history" is `unsynced`.
- **Provenance:** every `activity` field is `untrusted="never"`. `wallets` is kind `payer` and `counterparty` kind `payee`, so the gate grounds them like any wallet or payee name; a document value is `E_FLOW_BLOCKED`. It is a read: meta 700 carries the question, and the rows go to the user through the wallet, never back to a model.
- **Reason:** the merge of PR #48 into MVP (policy engine D152) added `pipeline-outputs/valid/activity.json`, which the contract tests require the catalog to parse; and since policy engine D137 plain words reach only the pipeline, so without the intent "did rahul pay me?" could not be answered.
- **Not done:** pipeline D70 and D71's routing and SQL guidance (I54, I55).

### D73. Pin validated web addresses and refuse compressed bodies (2026-11-20)

- Each web fetch hop connects to a validated public IP while preserving the original hostname for TLS and HTTP. Connections are not reused between hops.
- Responses with a non-identity content encoding are refused before reading the body, so decompression cannot bypass the body size limit.

### D74. The compact planner catalog keeps every field description (`MVP-compact-catalog`) (2026-11-20)

- **Choice:** on the HTTP 413 retry, `render(compact=True)` keeps each intent's summary and every field description and drops only the per-intent `e.g.` lines; `compact_prompt()` still drops the system prompt's EXAMPLES. The static prefix goes from ~20.0k to ~15.5k chars (it was ~11.5k when the compact catalog listed field names only).
- **Reason:** field descriptions carry the allowed values, units and per-field rules (`rate.amount` is in the base asset while rule 1 says amounts are ETH; the `action` values of mandate, deposit, tx_control, network and settings; the networks; the preferences values). With names only, the retried planner had to guess them. Examples teach shape, which the output schema and the rules still cover.
- **Limit:** the retry fixes only provider 413s on remote planner calls. A local model with a small `PLLM_NUM_CTX` never sends 413: Ollama cuts the prompt instead, and no compact form fits a ~3k-token window.

### D75. The wallet selects direct-provider or wallet-proxy inference for both roles (2026-11-27)
- **Choice:** `inference.mode` and `inference.proxy_socket` arrive through the existing wallet `config` message. `normal` leaves the existing `ChatOllama` / `ChatOpenAI` path unchanged. `zkapi` makes both roles use `ChatOpenAI` with an HTTPX Unix-socket transport and a role header; provider endpoints and keys are omitted from the pipeline config, and model failures never fall back to provider APIs.
- **Why:** the Rust wallet owns the persisted mode and proxy listener; Python does not read wallet files. HTTPX's custom UDS transport has no TCP fallback. The wallet proxy currently returns an explicit 503 because the Go-client backend has not been connected.
- **Follow-up:** I56 tracks Go-client UDS integration and readiness.
### D78. `submit_script` answers within 45 s and never sends the same plan twice by accident (`MVP_harness_ingiration`) (2026-11-30)

- **Choice.** `Harness.submit_script` hands the plan to the wallet on a background thread and waits `PIPELINE_AGENT_WAIT` seconds (45); if the user is still deciding it answers `outcome: "pending"` with a `ticket`, and the new tool `get_result(ticket)` waits again. Plans are keyed by a hash of the script and the user's words: the same plan while one is pending answers that ticket; the same plan within ten minutes of an outcome of `sent`, `partial`, `denied` or `cancelled` answers that result with `repeat: true` and sends nothing, unless `new_request: true` (the user asked again). `busy` and `error` ran nothing, so they can be retried. `pipeline.mcp.server.serve` runs each `tools/call` on its own thread with one lock for stdout, so `ping` is answered while a call waits. `inbox` reads the wallet's new `partial` outcome (policy engine D181).
- **Why.** D88's call blocked for up to 600 s, longer than many MCP clients wait for a tool; the agent then saw a timeout and could submit again, and a second submit after the first finished paid twice.
- **Rejected.** An idempotency key chosen by the agent (a manipulated agent picks a fresh one each time; the hash of what it sends can't be dodged without changing the words, which the gate then grounds again); answering only `pending` and always polling (the common fast case would need two calls).

### D79. Remove `offchain/` and the saved test-result files (`MVP-testing`) (2026-11-30)

- `offchain/rates.py`, its 13 tests and `.env.example` (which only set `UNISWAP_API_KEY` for it) are deleted. Nothing called the helper since the engine answers `rate` itself (pipeline D67, policy engine D143), and its tests were outside pytest's `testpaths`, so they never ran. Its limits (INADEQUACIES 12-14) go with it.
- `pipeline/tests/results/` and the `PIPELINE_TEST_RESULTS` hook in `conftest.py` are deleted. The files were from 2026-11-14 and listed 30 tests that no longer exist. The generated `docs/TEST-INDEX.md` and CI runs replace them; `docs/TESTING.md` holds the repo-wide test rules.

### D80. The injection classifier narrows a flagged chunk by halving; OCR no longer breaks a line at a wide gap (`MVP-testing`) (2026-11-30)

- **Recorded late:** the change came in PR #77 (`MVP_fix_1`, commit `1a49b66c`, merged in `47f6703f`) with no decision entry; this entry records it as the code stands.
- **Classifier (`injection/classifier.py` `_blame`):** a chunk scoring at or above `THRESHOLD` (0.5) is split into two halves and both are scored. If exactly one half scores at or above the threshold, that half is split again, down to one line, which is flagged. If both halves or neither do, the split did not isolate the attack (two attacks, or one that needs context across the split), so the whole current segment is flagged and W is set. `MAX_PICK` (8) and the old leave-one-line-out ranking are gone.
- **What W means now:** "the classifier could not narrow a flagged chunk to one line": the flagged segment may be anything from 2 to 40 lines. W still blocks at every level (DOCUMENT-SAFETY.md). Before, W meant 8 lines were not enough and the whole 40-line chunk was flagged.
- **OCR (`ocr/extract.py` `_page_lines`):** a text-layer line is no longer closed when the next character is more than 3 times the text height further along the baseline ("other column"). A line still ends when the direction or the baseline changes or the text jumps back (overprint). Table rows and lines with wide spacing stay one line; text in two columns on the same baseline is now one line (INADEQUACIES 38).
- **Why (PR #77):** halving takes about two model calls per level instead of one per line, and is not capped at 8 lines. The gap rule split a row with wide spacing, such as an invoice table row, into several lines.
- **Not protected:** when exactly one half scores high, the lines of the other half are no longer flagged, so a payload that scores high only with context from both halves could leave part of itself unflagged (INADEQUACIES 16).

### D81. The pipeline has two front ends: the `wallet` and the extension's `wallet-host` (`MVP-testing`) (2026-11-30)

- **Correction to D59:** D59 made the wallet TUI the only front end. Since policy engine Extension D162 (merged into MVP with PR #76 and #79), the browser extension's native host `wallet-host` (`policy-engine/bridge/src/bin/wallet-host.rs`) starts the same `python -I -m pipeline.serve` child, through the wallet's own launcher and Landlock sandbox (`wallet/src/helper.rs`, compiled into the host with `#[path]`), and speaks the same PIPELINE-STDIO protocol. Its model settings are its own (`wallet-extension/models.json`, EXTENSION-CAMEL.md).
- **Nothing changes in the pipeline:** `serve.py` is still the only entry point, and the pipeline can't tell the two front ends apart. The docs that said "the wallet" (PIPELINE-STDIO.md, ARCHITECTURE.md, new/FRONTEND-INTEGRATION.md, ISSUES I37) now name both.
- **Not yet in the extension:** the panel doesn't send `pasted: true` (the host accepts it), and a `choose` picker is declined (EXTENSION-CAMEL.md "UI handoff").

### D82. Decision numbers corrected after the renumbering (`MVP-testing`) (2026-11-30)

- **Why:** when PR #50's port and the `rate` work were merged, their policy engine decisions were renumbered (policy engine D139 to D143), but several citations kept the old numbers. Edit-in-place docs (ARCHITECTURE, FEATURES, ISSUES, INADEQUACIES, PIPELINE-OUTPUT, ENGINE-SOCKET) are fixed in place. The append-only entries below keep their text; read them with this table.

| Old citation | Means | Correct |
|---|---|---|
| policy engine D136 for `rate` (D67, I14, I26, I51) | `rate` is Live | policy engine D143 |
| policy engine D137 for retired payees (the "Policy engine D137" entry after D65, I50) | payees are retired | policy engine D140 |
| policy engine D138 for strikes and `unflag` (D66) | the engine keeps the prompt guard's strikes | policy engine D141 |
| policy engine D139 for `speedup_limit` and the watchdog (D66) | watchdog off and speed-up limit | policy engine D142 |
| pipeline D66 for `rate` (I51) | `rate` is Live | pipeline D67 |
| pipeline D68 for `activity` grounding (ARCHITECTURE.md) | the pipeline emits `activity` | pipeline D72 |

- Policy engine D136 (models in the Preferences card), D137 (words without `/` go to the model), D138 (only what `/help` lists is live) and D139 (executor re-sends) are cited correctly where they mean those.

### D83. Classifier chunks are 40 lines that overlap by 10, the last one aligned to the end (`MVP-testing`) (2026-12-01)

- **Recorded late:** the change came in commit `31bf44c9` (2026-11-14) with no decision entry; this entry records it as the code stands, and supersedes D25's even split.
- **Choice (`injection/classifier.py` `chunks`):** a document of up to `CHUNK_LINES` (40) lines is one chunk. A longer one is cut into 40-line chunks whose neighbours share `OVERLAP_LINES` (10), and the last chunk is moved back so it ends on the last line: 121 lines give chunks starting at 0, 30, 60 and 81, all 40 long.
- **Why:** every chunk is full length, so D25's lone short last block (a single row scored 0.83 on its own) can't happen, and a line near a boundary is scored with context on both sides. The model was trained on up to 40 consecutive lines. A flagged chunk is then narrowed by halving (D80).
- **Test:** `test_chunks_overlap_and_align_to_the_end` (`tests/ingest/test_documents.py`, tagged `regression("pipeline D25")`). D25's results file was deleted with D79.

### D84. A remote planner call that gets HTTP 413 is retried once with a compact prompt (`MVP-testing`) (2026-12-01)

- **Recorded late:** the retry came in commit `6a9d3612` (2026-11-20) with no decision entry; D74 later changed what the compact catalog keeps.
- **Choice (`core/models.py` `ModelGateway._call`):** when a remote P-LLM call fails with status 413 (the provider says the request is too large), the gateway rebuilds the system prompt with `pllm.planner.compact_prompt` and sends the same conversation once more. `compact_prompt` keeps the planner's rules, drops the EXAMPLES section and renders the catalog with `render(compact=True)`; the wallet context after the static prefix is kept whole. If the prompt can't be shortened, or the retry fails too, the call fails as before and the role's fallback, if any, applies.
- **Why:** a request can exceed the provider's size limit when the prompt or the conversation is large (ARCHITECTURE.md, "Remote planner requests"); the worked examples are the part the planner can most easily do without.
- **Limits:** remote planner calls only; the Q-LLM and local models never retry (D74's limit). Tests: the 413 cases in `tests/core/test_models_config.py`, tagged `regression("pipeline D74")`.

### D85. Ground rate requests and retry invalid program syntax (2026-11-29)

- **Choice:** Rate asset symbols must occur in user conversation. The gate checks named USDC/USDT symbols and explicit numeric base amounts, including simple corrections and requests for both. The planner is instructed to preserve USDT so the engine can explain its unsupported status. Code-written memory records released rate pairs and amounts, never engine results. A program with invalid Python syntax gets one planner retry before interpretation; the interpreter and gate still validate the result.
- **Reason:** A model substituted USDC for USDT, omitted an explicitly requested amount, and generated invalid syntax for a multi-rate follow-up.
- **Limit:** Natural-language grounding is heuristic; other phrasings and symbols may need clarification or further checks. The syntax retry does not guarantee a valid or complete plan.

### D86. Give chat fixed asset capabilities and rate outcomes (2026-11-29)

- **Choice:** The planner receives a code-written capability summary distinguishing ETH-only payments from Sepolia ETH/USDC rates. A wallet `note` is paired with the prior released rate requests only when intent order matches, and converted to a fixed outcome label. No quote, engine message or other read data enters model context; unmatched notes retain only their existing intent/code summary.
- **Reason:** In a live extension test, the model asserted that USDC payments were supported and claimed it had substituted USDC after an unsupported USDT rate. Explicit capability facts and request-specific outcomes give follow-ups the information needed to avoid those assertions.
- **Limit:** Free-form chat is still model-generated and is not fact-checked against the capability summary.

### D87. Guard common stablecoin chat claims and recover typed rate amounts (2026-11-29)

- **Choice:** For USDC/USDT comparisons and corrections, replace model replies that discuss wallet capabilities with fixed text about rate and payment support. If a rate program omits a numeric amount immediately before its base symbol in the current message, the gate copies that amount directly from the user's text; a conflicting amount is refused.
- **Reason:** Live retesting still produced incorrect advice to use ETH for an unsupported USDT quote, and the local planner omitted a typed amount. These checks require no engine result text in model context.
- **Limit:** The chat guard covers those specific phrasings, not every possible capability claim; amount extraction covers only this numeric pattern.

### D88. External agents write the script; the wallet takes it as a second input (`MVP_harness_ingiration`) (2026-11-21)

- **Choice.** The user types a request into their own agent (Claude Code, Codex, Antigravity). The agent, through the MCP server `pipeline/mcp` (`wallet_context`, `check_script`, `submit_script`), writes the script in the P-LLM's place and sends it with the user's words to the wallet's agent socket (docs/AGENT-INBOX.md), on only with `wallet --agent`. The wallet sends the pipeline child an `agent{id, script, user_text}` message (PIPELINE-STDIO section 3). The child ingests `user_text` as a typed message, runs the script on the interpreter and releases it through the gate in its normal mode (`orchestrator/agent.py`): the same grounding and the same one check as a P-LLM program, then the same caps, Cedar policy and approval card. Meta 101 `mcp:external-agent`, 102 `agent`. The agent gets the outcome and `[{intent, code}]` only.
- **Addresses.** An address the user typed becomes its `<ADDR_n>` in the script; an address only the agent wrote stays raw and is never added to the vault, so the gate refuses it.
- **Rejected.** The agent typing into the wallet's TUI (screen-scraping, and its text would pass as typed with no mark); the agent as an interpreter tool (the P-LLM would still plan); an extra accept card and a separate agent budget (the user chose one check and the P-LLM pipeline's limits); the MCP process on `engine.sock` (it would get the engine's password prompts, and the wallet is the engine's only client).
- **Limit.** `user_text` comes from the agent: a manipulated agent can send words the user didn't type. The caps, Cedar and the approval card with the user's password remain; see docs/pipeline/new/MCP.md.

### D89. An agent's plan runs in a throwaway session; no web addresses, conditions or `insight` for agents (`MVP_harness_ingiration`) (2026-11-30)

The first agent decision was D71 on the branch and D75 in PR #82. Its current number is D88.

- **Choice.** `run_agent_script` (`orchestrator/agent.py`) runs each plan in `_scratch(session)`: a copy with a fresh vault and no earlier messages, documents, web pages or pastes. Only `released` is set on the wallet's session. Before `ingest`, a web address in `user_text` (the same `find_urls` intake uses) is `E_PLAN_REJECTED`. After the interpreter and before the gate, a result with a condition (`conds`, or a request with a `path`) or an `insight` request is `E_PLAN_REJECTED`.
- **Why.** D88 ingested `user_text` into the wallet's session: the agent's words stayed in `user_texts` and its addresses in the vault, so a later typed message could be grounded in words the user never typed, and the agent's script got every document the user had attached. A link in `user_text` made the wallet fetch a page the agent chose. A condition's branch showed in the `[{intent, code}]` the agent gets back (one bit per plan, with no card, since reads need none), and an `insight` query can be written to fail on the user's data.
- **Cost.** An agent can't name an address typed earlier in the wallet's chat (it must be in `user_text`, or saved as a payee), can't read documents or pages, and can't ask conditional or SQL questions; those stay typed requests.
- **Tests.** `pipeline/tests/serve/test_agent_message.py` (the Phase A section).

### D90. The MCP server's identity, and the agent's name in meta 101 (`MVP_harness_ingiration`) (2026-11-30)

- **Choice.** `pipeline/mcp` sends every plan with `agent: {name, key}` (socket version 2, docs/AGENT-INBOX.md): the name from MCP `initialize` (`clientInfo.name`, cleaned by `inbox.clean_name`; `PIPELINE_AGENT_NAME` overrides it) and a key from `secrets.token_hex(32)` made when the process starts, held only in `Harness.key` (never in a tool result, never on disk). The wallet passes the allowed agent's name to the child as `agent.agent_name` (required, `[a-z0-9._-]{1,32}`), and `run_agent_script` sets meta 101 to `mcp:<name>` instead of `mcp:external-agent`.
- **Why.** The wallet needs a key to ask the user about each new agent once (policy engine D180), and the request log should say which agent planned a request. Meta 101 already means "what planned it", so no new meta ID and no engine change.
- **Rejected.** A pairing code the user types into the agent: it would pass through the agent's model and its provider, the untrusted part, and the agent would have to store it where any process of the user could read it.

### D91. OpenRouter plans and Ollama extracts by default (2026-12-02)

- **Choice:** the development environment tries OpenRouter for the planner when cloud use is enabled and a key is set. Ollama is the planner fallback and the default extractor, keeping document extraction local. Explicit backend and role settings still take precedence. The wallet sends its own role configuration (policy engine D182).

### D92. Request USDT pool quotes on Sepolia (`MVP-default-changes`) (2026-12-02)

- Supersedes D85's USDT support statement. The planner preserves the requested symbol and amount and calls `rate` for USDT. The engine decides whether a usable pool quote exists (policy engine D183).

### D93. Pool disagreement details are for display (`MVP-default-changes`) (2026-12-02)

- The engine's `refused` rate response may carry individual pool quotes (policy engine D184). The wallet and extension render them. The planner receives only the existing request outcome label.

### D94. Remote model calls through a Tor proxy from `config.proxy` (`MVP-pr48`) (2026-11-21)

- **Choice:** `Settings.from_config` accepts an optional top-level `proxy`: `socks5h://` to `127.0.0.1`, `localhost` or `[::1]` with a port and nothing else (no user, path, query); anything else is `E_CONFIG`. `core/models.py::_remote` then gives `ChatOpenAI` explicit `httpx.Client` / `httpx.AsyncClient` with that proxy, so no environment variable decides the route; an endpoint on loopback stays direct, and Ollama never uses it. A connect failure through the proxy reads "unreachable through Tor: is tor running? Or turn "Tor · model calls" off in Preferences (F6)" (`ModelGateway._why`). `httpx[socks]` (socksio) is a dependency. Flowtrace notes "Remote calls go through Tor / direct" on each model call, never the address.
- **Reason:** policy engine D185, the wallet's "Tor · model calls" row. Explicit clients over `ALL_PROXY`: the child's environment is cleared by the wallet anyway, and a per-client proxy keeps the web reader (`trust_env=False`) and local calls unchanged.
- **Not done:** the web reader still fetches pages directly (INADEQUACIES 44).
- zkAPI mode uses the wallet-owned Unix socket (D75). The wallet and native host strip the Tor proxy when building a zkAPI config, and the pipeline rejects a config that supplies both routes.
### D95. USDT payments: the asset is grounded in what the user typed, and dollars never convert (`USDT`) (2026-11-18)

- **Choice:** the pipeline emits USDT payments, requests and caps now that the engine pays USDT (policy engine D186): `pay(..., assets=["USDT"])`, `request(..., asset="USDT")` and `payee_set_cap` with `"asset": "USDT"`.
- **New field kind `asset`** (`catalog/spec.py`) for `pay.assets`, `request.asset` and `payee_set_cap.asset`, untrusted `never`. The gate (`_check_literal`) lets a P-LLM literal through only if it is `ETH` or a token symbol the user typed (`typed_asset`: as a word, or right after a number, `20usdt`). Before, `assets` was `free`: the model could have turned "pay kabir 20" into a USDT payment. A document can never set the asset.
- **Dollars:** "20 dollars in usdt" is amount `"20"` in USDT. The gate's typed-amount scan accepts `usdt`, `usd`, `dollar(s)` after a number (factor 1), so the amount needs no confirm. "20 dollars" with no asset, or "20 dollars in eth", is asked about in chat (system prompt rule 18): there is no exchange rate, and the planner never converts.
- **Contract models:** `TOKEN_DECIMALS` mirrors the engine's registry (USDT: 6). `PayOutput` refuses a mix of assets and token amounts with more decimals than the token has, at the call's line in the interpreter; `RequestOutput` likewise; `PayeeSetCap` takes `asset`.
- **Context:** `query context`'s `assets` (`["ETH", "USDT"]` on Sepolia and anvil) is shown to the planner as "assets on this network", so it offers USDT only where the engine has it.
- **Wallet mock:** `/pay kabir 20 usdt`, `/pay kabir $20 in usdt`, `/pay rahul 1 usdt and parth 2 usdt` and `/request 20 usdt from alice` build the same intents locally; dollars without an asset ask which.
- **Reason:** the user's example is "pay kabir 20 dollars in eth/usdc/usdt (the user picks one) for dinner"; this branch does USDT. The model may pick the wording apart, but the user, not the model, decides which asset leaves the wallet.

### D96. USDC: the asset is grounded like an amount (policy engine D187) (`USDC`) (2026-11-19)
- **Choice:** `pay` takes `assets` with `ETH` or `USDC`; `check_asset_amount` limits a USDC amount to 6 decimals. The gate (`_ground_assets`) refuses a token in `assets` the user never typed (`E_UNGROUNDED`), and refuses a plan that pays only ETH when the user typed `usdc` (`E_PLAN_REJECTED`). `payee_add` / `payee_set_cap` take `usdc_tx_cap` / `usdc_weekly_cap`, set with the ETH cap of the same kind. The P-LLM prompt's amount rule says to keep USDC in USDC and set `assets`, with a `pay alice 10 usdc` example.
- **Reason:** before this "pay alice 10 usdc" with `assets` left out released 10 ETH: the amount `10` was grounded by the typed text, and `assets` was a free field. An asset changes what an amount means, so it is checked against what the user typed like the amount is.

### D97. USDT follows D96's asset rules; D95's one-asset rule and `payee_set_cap.asset` are dropped (`USDT`) (2026-11-21)
- **Choice:** merging `USDT` into `MVP-StableCoins_and_otherTokens` (policy engine D188). `ASSET_DECIMALS` lists `USDT: 6` beside USDC, so each `amounts[i]` is checked in its own asset and a `pay` may mix assets. `payee_add` / `payee_set_cap` take `usdt_tx_cap` / `usdt_weekly_cap`, set with the ETH cap of the same kind like `usdc_*`. D95's `asset` field kind stays for `pay.assets` and `request.asset` (a symbol the user typed), and D96's `_ground_assets` now covers `usdt` and `request` too. The typed-amount scan accepts `usdc` as well as `usdt` and dollars after a number.
- **New rule:** with no token typed, a message that names dollars (`usd`, `dollar(s)`, `$20`) and a plan that pays or requests anything is `E_PLAN_REJECTED`. D95 relied on the prompt alone, while the gate still grounded "20 dollars" as an ETH amount of 20.
- **Reason:** one design for every token, the same as the engine's.

### D98. MVP merged into this branch again: the asset entries move to D95-D97 (2026-12-02)

- **Renumbering:** MVP reached pipeline D94 and policy engine D185, so this branch's D85, D86 and D87 are D95, D96 and D97, and policy engine D164 to D167 are D186 to D189. ISSUES I60 is I61 here, and policy engine I52 and I53 are I55 and I56; INADEQUACIES 39 and 40 are 45 and 46, and policy engine 86 to 88 are 90 to 92. References in the code, prompts and tests moved with them. MVP's own entries keep their numbers.
- **Prompt:** system.txt keeps this branch's rule 18 (USDC and USDT) and adds MVP's rate rule as 19, so a USDT rate request and a USDC payment are both described, and rule 1 still points at rule 18 for the asset.
- **Gate:** `Gate.release` runs `_ground_assets` and `_check_rate_request` on every plan: a rate request keeps MVP's symbol grounding, correction and typed-amount rules, and a payment keeps this branch's asset grounding.
- **Tests:** `pipeline/tests/gate`, `pipeline/tests/flows`, `pipeline/tests/catalog` and `pipeline/tests/test_planner_prompt.py` pass (247 tests), asset and rate cases included.
