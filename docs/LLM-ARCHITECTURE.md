# LLM access layer: architecture

This is the design of the `pipeline/` package: the part between the user's natural-language request
(plus any untrusted documents) and the policy engine's input file. The policy engine (branch `f0102`,
`policy-engine/`) owns name resolution, caps, the approval screen and signing. This document covers
everything before that.

> **Models interpret. Code decides. The user binds. The policy engine signs.**

## 1. What it does

Inputs: a typed request; attachments in PDF, PNG/JPG/WEBP/TIFF, CSV/TSV, XLSX, DOCX, TXT/MD or HTML; an https
URL; pasted text (web UI box, `--paste-file`, or paste detection in a POSIX terminal).

| Input | Example | Output |
|---|---|---|
| A typed request | `send 0.05 ETH to vinay` | `{"payer":"savings","payee":"vinay","amount":"0.05"}` |
| A request plus an invoice (PDF, image, txt) | `pay this invoice` | `{"payer":"savings","payee":"0x8888…8888","amount":"0.5"}` after review |
| A request plus a list (CSV, PDF table, web page) | `pay associates 0.04 ETH and analysts 0.02 ETH from the attached list` | one file per payment plus `manifest.json`, after review |
| Anything else | questions, negations, recurring, tokens | an explanation, a clarifying question, or "not supported". No file is written. |

The output follows the engine's Live contract, `{payer, payee, amount}`, from `docs/PIPELINE-OUTPUT.md` on
`docs_pipeline_output`. The engine rejects the old `output.json` shape `{payerAddress, payeeAddress, amount}`
(engine issue I1). That shape is still available with `--format legacy`, and the proposed tagged shape with
`--format intent`.

## 2. Diagram

```mermaid
flowchart LR
  U["User types a request<br/>(TRUSTED intent)"] --> G1["Secret check + Unicode normalise<br/>(stop on keys or seed phrases)"]
  G1 --> M["Mask literals<br/>0x… → ADDR_1, 0.05 ETH → AMT_1"]
  M --> P["P-LLM (planner)<br/>sees: masked text, contact NAMES,<br/>wallet NAMES, attachment summary"]
  P -->|"closed intent DSL<br/>(refs only)"| C

  D["Files / URL / paste<br/>(UNTRUSTED)"] --> W["Isolated ingest worker<br/>PDF/OCR, HTML, CSV"]
  W --> H["Hidden-content and render checks<br/>injection detector (signal)"]
  H -->|"visible lines + findings"| R{"Table?"}
  R -->|yes| T["Deterministic table reader<br/>(no model)"]
  R -->|no| QM["Mask document<br/>0x… → @A1, numbers → #N1<br/>windows around addresses only"]
  QM --> Q["Q-LLM (reader)<br/>one window per call, stateless,<br/>no tools, no user prompt"]
  Q -->|"records of refs"| V["Validate refs/names<br/>against the window"]
  R -->|no| L["Label reader (no model)<br/>one address + one 'due' amount"]
  V --> X{"Readers agree?"}
  L --> X
  X -->|"no: ask the user"| U
  T --> C
  X -->|yes| C

  DIR["Trusted directory<br/>policy-engine store.json"] --> C
  C["Deterministic compiler<br/>grounding, backstops, row safety,<br/>caps on count, provenance"] --> DR["Draft + digest"]
  DR --> RV{"Anything untrusted<br/>or flagged?"}
  RV -->|no| O["Write policy-engine file(s)"]
  RV -->|yes| B["User binding:<br/>type last 6 chars of each untrusted address<br/>+ approval code bound to the digest"]
  B --> O
  O --> PE["policy-engine run file<br/>(resolve, caps, approval, keystore signing)"]
```

The Mermaid block is the editable source. GitHub renders it directly.

## 3. Components and their access

What each component can read and do. In particular, no model can submit or sign.

| Component | Reads raw untrusted content | Sees user intent | Sees contacts / wallets | Can create a draft | Can write the output | Can sign / submit |
|---|---|---|---|---|---|---|
| Ingest worker (`ingest/worker.py`) | yes, in an isolated process | no | no | no | no | no |
| Injection detector (`security/injection.py`) | yes (visible lines) | no | no | no (signal only) | no | no |
| **P-LLM** (`llm/pllm.py`) | **no** | masked only | **names only** | proposes refs only | no | **no** |
| **Q-LLM** (`llm/qllm.py`) | masked visible text, one chunk | **no** | **no** | proposes refs only | no | **no** |
| Compiler (`core/compiler.py`) | evidence lines only | yes | yes (addresses) | **yes** | no | no |
| Review/binding (`core/review.py`, CLI, web) | shows evidence | yes | yes | binds values | after approval | no |
| Output writer (`core/output.py`) | no | no | no | no | **yes** (pydantic models only) | no |
| Policy engine (`policy-engine/`) | no | resolved tx | yes, plus caps | no | no | **yes** (Foundry keystore, user's terminal) |

The pipeline holds no key, seed or keystore password, and has no RPC access. It cannot broadcast.

## 4. The request lifecycle

1. **Guard the typed prompt.**
   - **Secrets:** a private key, seed phrase or API key stops the request before any model call. The input is
     not rewritten.
   - **Unicode:** NFKC normalisation; invisible tag, bidi or zero-width characters and mixed-script words stop
     the request.
   - **Length:** prompts over `MAX_PROMPT_CHARS` are refused, with a hint to attach the content as untrusted data.
2. **Mask literals** (`core/literals.py`).
   - Every full address becomes `ADDR_n` and every amount-with-unit becomes `AMT_n`; bare numbers become `NUM_n`,
     which can never be amounts.
   - Truncated addresses, ENS names, bad checksums, comma decimals and typed reference syntax are refused.
3. **P-LLM plans** (`llm/pllm.py`).
   - **Input:** the masked text, contact names, wallet names, a content-free attachment summary
     (`$doc1: pdf, 3 page(s), …`), and `FACTS` computed by code (which refs exist, which contacts and
     wallets are named). FACTS adds no information the masked text did not already contain; it stops a
     small model from re-deriving facts wrongly (failure F3).
   - **Output:** one JSON object in a closed DSL:
     - `action`: `pay`, `pay_from_document`, `explain`, `clarify` or `unsupported`
     - `payments[]`: entries of `{to: ADDR_n | contact, amount: AMT_n}`
     - `select`: `single`, `all`, `by_role` or `by_name`, plus `rules[]`
     - `reason`
   - **Validation:** pydantic checks the shape (strict, no extra fields, length caps).
4. **Compiler backstops** (`core/compiler.py`, rule A). Regex checks on the *typed* text for:
   - negation, hypotheticals, conditionals and questions
   - recurring terms and reminders
   - tokens and contracts
   - arithmetic
   - alternatives (`or`)
   - a missing payment verb ("I owe vinay…")
   
   A model that misclassifies one of these still cannot produce a draft. Text in the prompt box that
   addresses an AI ("SYSTEM:", "ignore previous instructions") is treated as pasted content and asked
   about.
5. **Payer** (rule B), decided by code:
   - `from <wallet>` in the typed text (ignoring "not from …"); a conflict with `--payer` asks
   - `from <contact>` asks: a contact is not a wallet
   - otherwise `--payer`, or the only saved wallet; anything else asks
6. **Direct payments** (rule C).
   - Recipients are issued `ADDR_n` refs, or saved contacts that appear in the typed text.
   - Amounts are issued `AMT_n` refs.
   - Every typed address and amount must be used. No duplicate recipient, no self-payment.
7. **Document payments** (rules D–F).
   - A blocked document stops here (section 6).
   - **Table reader first:** a header row with an address column is parsed exactly, with no model, whatever the size.
   - **Otherwise the Q-LLM reads masked windows around each address.** It can only associate refs with names and
     roles. Code checks that every ref exists in that window and every name or role is copied from it. Bad records
     are discarded and reported.
   - **Single invoices also get a deterministic label reading:** one address, and one amount on a line labelled
     *due/payable* but not *paid/previous/tax/subtotal*. When both readers produce an amount, they must agree,
     otherwise the user is asked. When the model finds none, the label reading is used.
   - **Selection** uses words the user typed. Amounts come from the user (`AMT_n`) or from the document (untrusted).
     A typed address or amount must agree with the document.
   - **Row safety:** these rows are excluded and shown:
     - rows on or next to injection text
     - duplicate addresses
     - a name that matches a saved contact but has a different address (homoglyph-aware)
     - mixed-script names
     - unreadable cells
   - **Batch size:** at most `MAX_BATCH`.
8. **Draft.**
   - Every value is a `Sourced(value, trust, label, evidence)`.
   - Trust levels: `user_typed`, `directory`, `user_confirmed`, `document`.
   - The digest is the sha256 of the canonical JSON: payer, payees, wei, trust labels and artifact hashes.
9. **Review/binding** (only when needed, see section 5).
10. **Write** one file per payment (engine rule 7), created exclusively. A batch also gets `manifest.json`
    with the digest. Then the user runs `policy-engine run <file>`.

## 5. Approvals: when the user is asked, and why there are two

**Two approvals that check different things.** The pipeline review asks whether this is what the user meant
and whether the document was read correctly. The policy engine asks whether to sign exactly this transaction
under the user's caps. The engine always asks, on a real terminal, defaulting to cancel, so the pipeline does
not repeat that question when nothing untrusted is involved.

| Draft contains | Pipeline review | Policy engine |
|---|---|---|
| Only typed literals and saved contacts, no flags | **skipped**: the file is written directly | shows full addresses, caps and balance; asks y/N |
| A typed address that is not a saved contact | skipped | engine shows `[Add] [Not now] [Never ask]` and then y/N |
| Any value from a document, web page or paste, or any warn+ finding | **required**: type the last 6 characters of every untrusted address, the **total ETH** when any amount came from a document, and the 8-char approval code bound to the digest. Review shows the exact source line of each address and each amount. | as above |
| A critical finding | cannot be approved (document blocked) | never reached |

**Why the address suffix.** A convincing document can get a user to click "approve" on a swapped address.
Typing the last six characters makes them read the address itself, not a summary. The approval code ties the
approval to one exact draft: any change (amount, payee, trust label) produces a new digest, so a stale or
tampered approval fails (scenario T07).

## 6. Prompt injection, hidden text and malicious documents

The user's proposal was "a prompt-injection classifier before the Q-LLM". It is implemented, but as **one of
five layers**, and it is the only layer that is *not* trusted for the security guarantee.

| Layer | Stops | Trusted for the guarantee? |
|---|---|---|
| 1. **Visibility checks** at ingest | Hidden text never reaches a model: white or low-contrast, tiny (<4 pt), off-page, render-mode-3/opacity-0, switched-off PDF layers, hidden annotations, HTML `display:none`, `hidden`, `aria-hidden`, hiding classes, comments, text hidden by stylesheets (headless Chrome/Edge render + OCR), hidden XLSX sheets/rows/columns/white or `;;;` cells, Word "hidden" runs, Unicode tag-character smuggling. Hidden text carrying an address, amount or instruction **blocks the document**. | yes (deterministic) |
| 2. **Render vs text-layer cross-check** | An address the page *shows* (OCR of the render) that is not in the text layer blocks the document (address-swap PDFs). An address the OCR cannot confirm is a warning. | yes, when OCR runs |
| 3. **Masking and capability removal** | The Q-LLM cannot write an address or amount (it only has `@A`/`#N` refs) and has no tools, no user prompt and no memory between chunks. The worst a hijacked reader can do is pick a *visible* ref, and that stays untrusted. | **yes, the core guarantee** |
| 4. **Deterministic compiler rules** | Duplicate addresses, contact-name/address mismatch, homoglyph names, batch caps, typed-value conflicts, ungrounded selections. | yes |
| 5. **Injection detector** (heuristic rules, optional local transformer) | Flags instructions in *visible* text: override, role markers, redirect, inflate, extra payments, skip approval, exfiltration, encoded payloads, and JSON shaped like model/tool output (failure F16). Rows on or next to a flagged line are excluded. A flagged line that also carries an address or amount blocks the document. | **no**: risk signal and friction only |

**Why the classifier is not the gate.** Classifiers miss paraphrases, other languages, OCR noise and adaptive
attacks, and they flag normal invoice language. If it were the gate, one miss would be a breach. Here a miss
lowers friction but does not create a path: a missed visible injection still cannot write a value (layer 3),
and anything it influences is untrusted and needs value-level binding (section 5). To add a transformer
classifier (`protectai/deberta-v3-base-prompt-injection-v2` or `Llama-Prompt-Guard-2-86M`), download it and set
`PROMPT_GUARD_MODEL_DIR`. It runs offline on CPU, and its findings merge with the heuristic ones (see
`docs/FAILURE-ANALYSIS.md` for the trade-off).

## 7. Large PDFs and compute budget

- **The worker** opens the PDF in a separate `python -I` process with an empty environment and a temp working
  directory, killed after `WORKER_TIMEOUT` (300 s). On Linux it also applies rlimits and seccomp (no sockets,
  no exec). Limits:
  - `MAX_FILE_BYTES`: 20 MB
  - `MAX_PDF_PAGES`: 200
  - OCR runs on scanned pages and on pages that carry addresses, up to `MAX_OCR_PAGES` (30); about 1 s per page
    on CPU.
- **Tables are parsed without any model**, so a 120-row or 1,000-row payroll costs no model calls. A batch
  larger than `MAX_BATCH` (50) asks the user to split it rather than preparing a huge batch that cannot be
  reviewed.
- **Unstructured text: only windows around addresses go to the Q-LLM.** A payable record needs an address,
  so code sends the ±6 lines around each address reference and merges overlapping windows.
  - each window is split at line boundaries to ≤ 3,500 characters
  - one fresh stateless call per window, so an injection in one window cannot affect another, and the context
    per call stays small for a 3B model
  - text far from any address is never read by a model (the injection detector still scans all of it)
  - at most `MAX_QLLM_CHUNKS` (40) calls per document
  - measured (CPU, `qwen2.5:3b`): the 40-page `large_report.pdf` is **1 call, 8.6 s**. Blind 3,500-character
    chunking needed 13 calls, took 97 s, and missed the invoice (failure F6).
- **Per-chunk results are merged**, the overlap duplicates are removed, and then the compiler applies the batch
  rules across the whole document. A duplicate address split across two chunks is still caught.

## 8. Privacy: what goes where

| Data | P-LLM | Q-LLM | Audit log | Leaves the machine |
|---|---|---|---|---|
| Typed addresses / amounts | masked refs | no | final payload only | no |
| Contact and wallet names | names | no | names | no |
| Contact and wallet addresses | no | no | in the draft digest | no |
| Document text | no (summary only) | masked visible text | sha256 only | no |
| Keys, seed phrases | never (request stopped) | never (document blocked) | never (redacted) | no |
| Web URL the user typed | no | no | host, IP, sha256 | the fetch itself |
| Model calls | loopback only | loopback only | backend name | no (unless `ALLOW_REMOTE_LLM=1`) |

There is no cloud fallback. Branch `f0101_pllm` fell back to Gemini when the local model failed. That sends the
user's contacts and request to a third party exactly when something is wrong, so it was removed: if the local
model is down, the pipeline stops.

What becomes public on-chain is decided by the engine: a plain ETH transfer reveals payer, payee, amount and
time. The pipeline adds no calldata or memo. Names, roles and document content never reach the transaction.

## 9. Design decisions (and alternatives considered)

| # | Decision | Why | Rejected alternative |
|---|---|---|---|
| D1 | Dual LLM (P-LLM / Q-LLM) with **masking**, not just separation | Separation stops instructions; masking also stops value tampering, because the reader cannot write a value | Single agent that reads documents and calls a wallet tool |
| D2 | Closed intent DSL with refs, no free text | A 3B model can fill it reliably; nothing in it can be executed or shown as fact | Generic `{tool, args}` plans (grow into an implicit language) |
| D3 | Deterministic table reader before the Q-LLM | Exact, free, scales to any row count; the model is only used where it is needed | Q-LLM for every document |
| D4 | Injection classifier as a signal | See section 6 | Classifier as allow/deny gate |
| D5 | Regex backstops on typed text for negation / recurring / tokens / conditionals | A model mistake cannot turn "don't pay" into a draft; false positives only cause a question | Trust the model's `intent` |
| D6 | Value-level binding (address suffix) only when untrusted values exist | Friction where the risk is; the simple case has one approval (the engine's) | Always ask twice / never ask in the pipeline |
| D7 | Output = engine Live contract; one file per payment; batch manifest | Engine rule 7 and `deny_unknown_fields`; no engine change needed for batches | New `batch_pay` intent (needs engine work first) |
| D8 | Read contacts from the engine's `store.json` (read-only) | One source of truth for names; the pipeline cannot edit caps or payees | Separate pipeline address book |
| D9 | Local model only, fail closed | User control and privacy (problem statement criteria 1 and 2) | Cloud fallback |
| D10 | Secrets: detect and stop; redact only logs | Rewriting evidence breaks provenance (llm_context review point 3) | Scrub everything in place |
| D11 | Stateless per-chunk Q-LLM calls | Bounds context and compute; contains cross-chunk injection | One call with the whole document |
| D13 | Deterministic second reader (labels) that must agree with the Q-LLM on single invoices | Disagreement becomes visible instead of trusting one model reading (failure F9) | Trust the Q-LLM; require typed amounts always |
| D14 | Only address windows go to the Q-LLM | Exposure and compute scale with payees, not pages (failure F6) | Fixed-size chunks over the whole document |
| D12 | PyMuPDF + RapidOCR (pip only), stdlib HTML parser | Runs on Windows and Linux without system packages; the team can reproduce it | pdfplumber + Tesseract + headless Chrome (better recall, heavier setup; see the `ingest/` branch) |

## 10. Module map

```
pipeline/
  config.py            every limit, overridable by environment variables
  errors.py            outcome types + fixed clarification texts (models never write user-facing text)
  orchestrator.py      prepare(): the whole flow, shared by CLI, web and tests
  cli.py               python -m pipeline "..." [--file] [--url] [--paste-file] [--payer] [--format]
  security/            normalize.py (Unicode, homoglyphs), secrets.py (detect/redact), injection.py (signal)
  ingest/              worker.py (isolated PDF/OCR), html.py, web.py (SSRF-safe fetch), document.py, __init__.py
  llm/                 backends.py (Ollama, OpenAI-compatible, test doubles), pllm.py, qllm.py, mock.py
  core/                literals.py, values.py, directory.py, records.py, compiler.py, draft.py,
                       review.py, present.py, output.py, audit.py
  web/                 local review UI (Flask, 127.0.0.1)
tests/
  test_units.py        deterministic building blocks
  test_attacks.py      compromised P-LLM / Q-LLM + malicious documents
  run_scenarios.py     89-scenario end-to-end matrix -> results/*.json|csv|md
examples/
  directory.json       synthetic wallets and contacts (same shape as the engine's store.json)
  make_fixtures.py     generates examples/fixtures/ (clean inputs and 20+ attack documents)
```

## 11. Reused from team branches

| From | What | Where now |
|---|---|---|
| `f0101_complete` (previous prototype, now removed) | masking idea, worker isolation, seccomp, review re-entry | `core/literals.py`, `ingest/worker.py`, `core/review.py` |
| `f0101_pllm` / `f0101_pipeline` | provenance labels, interpreter grounding, strict pydantic, **trusted rule tables (RuleRef)** | `core/values.py` (Trust), `core/compiler.py`, `role_rates` in `core/directory.py` |
| `f0101_web_extract_and_detect_cpy_paste` | PDF hidden-span checks (contrast, OCG, tiny, off-page), Unicode normalisation, SSRF rules, **OCR look-alike address repair**, **headless-browser render diff**, **terminal paste detection** | `ingest/worker.py`, `security/normalize.py`, `ingest/web.py`, `ingest/__init__.py::_ocr_fix`, `ingest/render.py`, `ingest/paste.py` |
| `f0101_ocr` | DOCX/XLSX inputs, "only what a human can see" principle | `ingest/worker.py::run_xlsx/run_docx` (native parsing with hidden sheet/row/column/format/vanish detection instead of LibreOffice + Tesseract, so it runs without system packages) |
| `f0101_ritisha` | instruction hierarchy, closed reason codes, host validation is final | P-LLM prompt and `errors.CLARIFY_QUESTIONS` |
| `cli_input` | secret patterns (BIP-39 runs, xprv, API keys), **magic-byte file checks**, **no secrets in URLs**, read-once file intake | `security/secrets.py`, `ingest/__init__.py` |

Not taken, and why:
- **Gemini fallback** (`f0101_pllm`): sends contacts and requests to a cloud provider exactly when the local model fails.
- **pdfplumber, Tesseract, LibreOffice** (`ingest`, `f0101_ocr`): better OCR recall, but they need system packages the team would have to install on Windows. PyMuPDF and RapidOCR are pip-only.
- **The ingest branch's Markdown report format**: its role is covered by the findings list and the review screen.
- **Branches `f02_recurring`, `f0201_recurringpipeline`, `f0202_recurringpolicy`**: they contain no pipeline code yet (same tree as `main`). Recurring payments stay "unsupported" until the engine has a `recurring` intent.
| `f0102` / `docs_pipeline_output` | output contract, name rules, one-file-per-request | `core/output.py`, `core/directory.py` |
