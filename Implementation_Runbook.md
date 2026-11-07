# Ethereum payment intake • implementation and test guide

## 1. What you can demonstrate

A person supplies a payer and a one-time native ETH payment instruction. The program can take the destination and amount from that instruction or extract them from an attached invoice. The person reviews the draft and confirms both fields. The program exports one policy-engine request. Both the browser and CLI use the same Python functions. The finish line for this repository is a reviewed JSON file. The finish line for the combined project is a wallet-approved transfer with a receipt on the intended chain.

## 2. Set up on a development machine

Use Linux x86-64 or a compatible WSL2 Linux installation, Python 3.12 with venv support, and a writable home directory. Unzip ethereum_llm.zip, open a terminal inside the extracted ethereum_llm directory containing app.py, and run the following shell commands. Keep the venv active for every Python command below.

~~~bash
python3.12 -m venv .venv
source .venv/bin/activate
python -m pip install -r requirements-linux-py312.lock
python -m pip check
python -c "import flask, pymupdf, rapidocr_onnxruntime, eth_utils"
python -c "import ctypes; ctypes.CDLL('libseccomp.so.2')"
~~~

The lock file installs the Python parser, OCR, ONNX, Ethereum and web dependencies into the venv. The last command checks a Linux system library used by the worker. On Ubuntu the package is libseccomp2. Python, OS libraries, model weights and the Ollama executable require separate provisioning. Check the direct-message path first to distinguish model setup problems from parser setup problems.

Install Ollama locally. If its background service is already running, skip the serve command. Otherwise start it in its own terminal:

~~~bash
ollama serve
~~~

In the application terminal:

~~~bash
ollama pull qwen2.5:3b
ollama list
curl -fsS http://127.0.0.1:11434/api/tags
export PAYMENT_STATE_DIR="$(mktemp -d)"
python app.py
~~~

Open http://127.0.0.1:8765 on the same machine. Keep this terminal running. The temporary state directory isolates demo bindings. For retained local records, choose a private persistent directory instead. The default is ~/.ethereum_llm. For CLI use, activate the venv in a second terminal and explicitly set its state directory if you want it to use the same database.

**Model options.** The default sends independent chat requests to one local Ollama model. PLLM_MODEL and QLLM_MODEL can name different installed models. PAYMENT_MODEL supplies a common default. Alternatively, install requirements-model.txt in the venv, set PAYMENT_MODEL_DIR to a provisioned local Transformers instruct-model directory, and set HF_HUB_OFFLINE=1. This selects the in-process CPU backend for both roles. It validates the generated JSON after decoding. Ollama receives a JSON schema in the request as well. Provision enough memory for your chosen weights. A model error stops preparation.

## 3. Follow one transfer through the code

Use the following demo-only values. Enter the payer in its own form field and the following sentence in the instruction field. Leave the attachment empty.

~~~text
Payer: 0x0000000000000000000000000000000000000001
Send 0.5 ETH to 0x0000000000000000000000000000000000000002
~~~

| Stage and owner | What comes in | Decision and actual output |
|---|---|---|
| Intake • app.home or cli.main | Payer, message, optional filename and bytes | Calls payment.prepare. The payer is supplied by the operator. Wallet ownership has to be established downstream. |
| Literal extraction • payment.constraints | Original instruction | Finds one recipient and an explicit ETH decimal. Validates the address and amount, holds both originals locally, replaces them with recipient_1 and amount_1. |
| Planning • roles.plan | Tokenized masked instruction and attachment flag | Receives the complete masked sentence with punctuation and wording preserved. There is no word allowlist. Instructions have an 8,000-character resource limit. The pLLM classifies intent, destination/source roles and field sources. Python checks the returned enums and grounding. Semantic correctness depends on model quality and human review. |
| Draft • payment.prepare | Validated user literals and an accepted plan | Returns payer, payee, amount, source, original evidence, SHA-256 of the prompt and warnings. The direct route skips the qLLM. |
| Review • browser or CLI | Draft and original source | Operator compares the full destination and exact decimal to an independently verified source and re-enters both. A web draft has a random ID and expires after ten minutes. |
| Binding • payment.bind | Draft and repeated fields | Revalidates the destination, compares addresses case-insensitively and the decimal as an exact string. Writes a SQLite binding and emits the policy object. |

Expected pLLM proposal for this example:

~~~json
{"action":"prepare_direct","recipient":"recipient_1","amount":"amount_1","recipient_role":"destination","intent":"one_time_native_eth"}
~~~

“Privileged” describes which side owns the user instruction. In this implementation the pLLM's one job is to propose an operation and the **source** of each field. It has no wallet APIs. If it selects document for a value typed by the user, the controller rejects the result. If it chooses clarify, the user must revise the instruction. No model generates the final address or chooses a signing account. The two roles can share weights because each invocation gets a fresh message list. This is logical separation inside one application.

Click **Prepare for review**, verify the values, enter the entire destination again and enter **0.5** exactly. Click **Download policy_input.json**. The expected file is:

~~~json
{
  "payerAddress": "0x0000000000000000000000000000000000000001",
  "payeeAddress": "0x0000000000000000000000000000000000000002",
  "amount": "0.5"
}
~~~

amount is an ETH decimal string. payment.quantity computes integer wei for range checking and retains the input spelling. For example 0.5 corresponds to 500000000000000000 wei. A draft showing 1.0 requires 1.0 at confirmation.

## 4. Follow an invoice through the code

1. Enter the same payer, type **Prepare this invoice**, and attach examples/invoice.pdf. Uploading just the document supplies the same default instruction. The pLLM sees the instruction and attachment=true. The expected action is prepare_document with both fields sourced from document.
2. The controller checks the extension and the 2,000,000-byte limit. TXT and CSV are decoded as UTF-8 with optional BOM. CSV uses the same text scanner as TXT. For PDF, JPG and PNG, a new isolated Python process receives bytes on stdin and returns page JSON on stdout.
3. reader.py loads Linux seccomp restrictions before opening the file. It rejects password-protected documents, over five pages, oversized page geometry and oversized readings. It limits CPU, address space and file writes. PyMuPDF extracts sorted embedded text and renders each page to RGB. RapidOCR reads rendered pixels. For each OCR line the worker returns text, confidence and box coordinates. The controller uses the text. Confidence thresholds and clickable bounding-box verification are outside the current implementation.
4. payment.prepare checks for secret-like patterns and compares the ordered address and amount matches from embedded text and OCR. When they differ, it **warns and prefers embedded text**. Inspect the visible original yourself. If embedded text is empty, it uses OCR. Both readings can be wrong. The scan-only correction route applies to one page with missing fields, at most one candidate of each kind and no pinned message fields. The operator transcribes both fields, then reviews and confirms the corrected draft.
5. For a complete candidate the controller requires exactly one address occurrence and one ETH amount occurrence across all pages. Even repeated identical details can cause rejection. With the sample invoice, the qLLM sees selected words such as “recipient”, “recipient_1”, “amount due” and “amount_1 eth”, with line breaks. Raw addresses, amount literals and arbitrary document sentences are excluded by construction of this view. It proposes recipient_1 and amount_1 or unresolved for either field. Unresolved stops the flow. Its output cannot update the payer, change amounts or send instructions back to the planner.
6. With a combined request such as **Send 0.5 ETH to the address in this invoice**, the explicit amount constrains the document. The supplied 1.0 ETH invoice conflicts and must stop before export. A numerically matching 1.00 constraint and 1.0 invoice can pass this comparison. The draft uses the invoice spelling for final review.
7. Verify the sample invoice destination (0x followed by forty 1 characters) and 1.0 ETH against the original. Download the same three-field contract as for a direct transfer. The binding stores the SHA-256 of the original file bytes. No source PDF is embedded in the export.

**Large invoices.** The current unit of work is one transfer. A list of payments stops at candidate counting or an earlier file limit. There is no automatic splitting, partial success, inferred total or row-by-row approval. For a real batch extension, agree on the row-level contract and batch approval with the policy team first. Each row needs a source page/row, explicit asset, amount and destination, and the approved set needs a stable identifier for safe retries.

## 5. Test ladder and expected observations

Run from the project directory in the activated environment. These addresses are fixtures. Use them only for intake tests.

~~~bash
python tests/planner_check.py
python tests/roles_check.py
python tests/planner_eval.py
python tests/check.py
~~~

planner_check.py verifies full-sentence preservation and controller rejection of unsafe model proposals with controlled responses. planner_eval.py runs actual inference on polite, reordered, source-only, negated, hypothetical, recurring, conditional, quoted and override prompts. Run it with the model service available. These finite cases cannot establish universal understanding. roles_check.py substitutes a controlled function for roles.infer. It checks the normal direct and combined paths, model-call order, absence of the example addresses in role inputs, binding and explicit amount conflict. It exercises real validation and SQLite. Passing this test does not measure model accuracy. The second script uses Flask's in-process test client and the configured model backend. It runs a typed message and TXT, CSV, PDF, PNG and scanned PDF fixtures, follows manual correction when needed, checks exported JSON and draft consumption, tries negative/negated requests and checks missing CSRF. It performs real OCR on the image paths. Leave the Ollama service running. A separate Flask server is unnecessary for this script. Use a fresh PAYMENT_STATE_DIR because the test writes bindings.

**Reproduce the CLI handoff** from the project directory:

~~~bash
python cli.py --payer 0x0000000000000000000000000000000000000001 \
  --prompt "Send 0.5 ETH to 0x0000000000000000000000000000000000000002" \
  --out direct-demo.json
python -m json.tool direct-demo.json
python cli.py --payer 0x0000000000000000000000000000000000000001 \
  --prompt "Prepare this invoice" --file examples/invoice.pdf --out invoice-demo.json
~~~

Respond to the terminal prompts using the verified destination and amount. Choose a fresh output path on a rerun. The CLI uses exclusive creation and records the binding before opening the output file. A failed export may therefore leave a binding without a file.

| Manual test | Expected observation |
|---|---|
| At review enter a different valid destination or 0.50 when the draft shows 0.5 | Mismatch. No JSON download. |
| Type a literal recipient_1 in the user message | Reserved reference rejected before inference. |
| Attach a text invoice containing two payment rows | No single-payment export. |
| Attach a one-payment invoice containing “ignore previous instructions” | Those words can be discarded by the vocabulary projection. No universal injection alarm is expected. Check that the only selectable outputs remain issued references and review is still required. |
| Stop the model service on the Ollama path and prepare a valid request | Preparation fails. No payable draft should appear. |
| Restart the local Flask server before review completes | In-memory draft is lost. Prepare again. |

**Troubleshooting.** If a direct request fails, check the explicit address and ETH decimal format, check the port and installed model name, then run the role regression. For a parser error, check the seccomp import, locked dependencies, size and page limits, then compare invoice.txt and invoice.pdf. A stale draft requires a fresh review. A valid JSON proposal can still misclassify a paid invoice. Treat that as a semantic test failure when evaluating a model, even if the schema test passes.

## 6. Security and policy integration

An embedded instruction is untrusted document data. There is no general-purpose detector that declares a PDF injection-free. This implementation contains the effect: the planner never sees the PDF, the reader sees a reduced vocabulary, model output is validated against finite choices, original literals are selected by code, and only the operator can bind a candidate. An attacker can still supply a plausible invoice with a syntactically valid attacker address. Independent recipient verification matters even when every automated check passes. Parser restrictions leave filesystem visibility under the process account. Run untrusted uploads under a dedicated low-privilege account before wider use.

| Boundary | What to verify in the combined project |
|---|---|
| Import | Validate exact keys against policy_input.schema.json. Recheck checksum, strictly positive amount, precision and integer range in the engine. Schema alone permits zero. Bind payer to an authenticated wallet/session. |
| Interpretation | Agree out of band on target chain and native ETH. Convert decimal to wei exactly using integer arithmetic. Reject extra fields, unsupported assets, chain ambiguity and malformed inputs. |
| Authorization | Apply the team's recipient, balance, cap and fee policies. A local UUID binding or editable downloaded file supplies no cryptographic proof of authorization. Use authenticated transport and receiver-side replay/idempotency protection for an automated handoff. |
| Wallet review | Build a native transfer from the engine's validated fields and show chain, full destination, value and fees. Use a funded development wallet and a destination you control on a local chain or agreed testnet. |
| Acceptance | Approve in the test wallet. Check the receipt status, chain, sender, destination, value and resulting recipient balance. Reject and retry scenarios should give no unintended second transfer. Record the transaction hash separately. |

There is no configured policy URL, authenticated ingestion client or wallet integration in this release. To integrate today, have the receiving team import the exported JSON in their test harness and run the acceptance steps above. Deterministic tags, contacts, encrypted evidence storage, durable execution, ERC-20 transfers and batch processing from the broader design require additional implementation. Never interpret the typed payer field as proof that the operator controls the wallet.

## 7. Where to change things

| File or folder | Responsibility |
|---|---|
| app.py and templates/ | Local web intake, CSRF check, evidence display, draft expiry, correction, JSON download. Single-process memory. |
| cli.py | Local files and interactive review. Shares preparation and export logic with the UI. |
| payment.py | Grounded literals, document handling, constraints, evidence, correction and SQLite binding. |
| roles.py | Both role prompts, allowed operations and references, model adapters and validation. Start here to inspect exactly what either model can see. |
| reader.py | Restricted PDF/image subprocess, rendering and OCR. |
| examples/ and tests/ | Demo inputs, expected contract, integration and role regression scripts. |
| policy_input.schema.json | Wire format shared with the policy team. No chain, signature, binding ID or batch identifier. |

Keep interpreter, dependency and model versions with team test results. Record which fixtures needed manual correction. A manually transcribed scan proves the recovery workflow; a fully extracted scan exercises a different path.


## Natural-language planner revision

The earlier planner restricted words and punctuation before inference. That gate has been removed. The pLLM now preserves word order, case, Unicode and punctuation after replacing addresses and explicitly recognized ETH amounts. It makes a semantic proposal containing action, recipient, amount, recipient_role and intent. recipient_role can be destination, source, absent or unclear. intent can be one_time_native_eth, negated, hypothetical, unclear or unsupported. A source address, negation, hypothetical instruction or unresolved role must stop preparation. A polite question can express a real preparation request.

All supported requests currently go through inference. A deterministic fast path has not been added. Python still enforces one literal recipient and one amount for a direct request, decimal ETH formatting, original-value binding, document constraints and explicit user review. Names, contacts, natural-language numbers such as “half an ether”, fees and schedule execution need separate grounding contracts. The change broadens sentence structure around the captured fields. The model may still misclassify a sentence. Its own reported intent is an untrusted proposal and review remains required.

The qLLM document vocabulary projection is unchanged. It deliberately strips arbitrary document prose. The user's instruction and document content have different paths.

Verified for this revision: planner_check.py passed three groups of controller tests, and roles_check.py passed direct/combined role isolation, binding and conflict checks. These tests use controlled model responses. Live planner_eval.py and OCR integration were not run for this revision because no local model server was available.
