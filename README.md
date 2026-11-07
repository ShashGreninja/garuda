# Native ETH intake with two language model roles

The planner accepts natural phrasing and punctuation. It interprets intent and address roles using the full masked instruction. See Implementation_Runbook.md for the current implementation and tests. The bundled Workflow.docx describes the earlier planner version.

## Run the web demo
Use Linux or WSL2, Python 3.12 and libseccomp.so.2. In this directory:
~~~bash
python3.12 -m venv .venv
source .venv/bin/activate
pip install -r requirements-linux-py312.lock
ollama pull qwen2.5:3b
python app.py
~~~
Install Ollama separately and start its local service before launching the app. Open http://127.0.0.1:8765. Both roles use independent stateless requests to localhost. PLLM_MODEL and QLLM_MODEL optionally select different installed weights. For an in-venv alternative install requirements-model.txt, set PAYMENT_MODEL_DIR to a local Transformers instruct-model directory and set HF_HUB_OFFLINE=1. Weights must be provisioned separately. Model unavailability stops the workflow.

## Direct request
Enter the payer separately. Type “Send 1.0 ETH to 0x1111111111111111111111111111111111111111”. constraints() validates one address and amount, retains exact original values and masks them. The pLLM sees “send amount_1 eth to recipient_1” and attachment=false. It proposes prepare_direct, prepare_document, clarify or unsupported, identifies the recipient role, classifies intent and assigns recipient and amount sources. Deterministic code requires those selections to agree with available user fields. A successful plan produces a reviewable draft. No model can supply a replacement literal.

## Instruction with invoice
Upload examples/invoice.pdf and type “Prepare this invoice”. The pLLM sees attachment=true and the instruction. Its expected proposal is {"action":"prepare_document","recipient":"document","amount":"document"}. If you type “Send 1.0 ETH to the address in this invoice”, the expected amount source becomes amount_1. Code saves that explicit amount as a constraint. An upload without a message uses “Prepare this invoice” as a preparation request. The attached file has no approval authority.

## Document reader and handoff
TXT/CSV are decoded locally. PDF/images run through a subprocess with seccomp, memory, time and file limits. PyMuPDF renders pages and RapidOCR reads visible text. The worker also extracts embedded PDF text. The controller compares candidate details from the two readings and flags discrepancies. It keeps source evidence for review. Multiple recipients/amounts stop this single-payment path. A single unreadable scanned field can enter manual transcription when no explicit message fields would be discarded.

For a complete document candidate, the controller replaces literals with references and projects lines onto a small invoice vocabulary (e.g. “amount due”, “previous”, “paid”, “recipient_1”). The qLLM independently reads these masked lines and classifies the recipient and amount as payable or unresolved. It has no tools, wallet credentials, policy access or shared chat history. Its schema admits only issued references or unresolved. Raw qLLM output never re-enters the planner. The model can still misclassify an invoice; masking and grammar reduce exposure but cannot establish vendor identity. Explicit user constraints are compared to the extracted fields before the reader result can advance. Unsupported wording or conflicting values requires the operator to clarify and resubmit.

The operator checks the original evidence and re-enters the independently verified payee and exact ETH amount. bind() writes a new UUID binding and original artifact hash into local SQLite, then returns exactly payerAddress, payeeAddress and amount. This binding records a local user's choice. The separate policy engine authenticates the payer, chooses the chain, evaluates limits, constructs and simulates the transaction and requests wallet approval. The intake has no signing capability. The file schema cannot express ERC-20 assets, chain selection, batches or approval signatures.

## Demo sequence
Run the direct request, then the combined example, then try “Send 0.5 ETH to the address in this invoice” with the same 1.0 ETH invoice. The third request must stop for an amount conflict. Compare the exported document path and direct path JSON. CLI supports --payer, --prompt and --file together. Use --out for a new output filename. Run python tests/check.py against a running local model for the web paths. A model may return clarify; inspect any failure before demonstrating.

## Components and authority
| Component | Input | State access | Output |
|---|---|---|---|
| Intake/controller | User message, payer, file | Current draft and evidence | Masked role inputs |
| pLLM | Masked user instruction, attachment flag | No contacts or policy | Operation and field sources |
| Parser/OCR | Raw scoped document | Restricted subprocess, OS user filesystem visibility | Page text, OCR lines and coordinates |
| qLLM | Masked invoice labels and references | No contacts or policy | Untrusted field selections |
| Review/compiler | Original values, user confirmation | Local binding database | Three-field policy request |
| Downstream policy/wallet | Reviewed candidate and authenticated session | Policy and wallet state | Signed transaction and receipt |

## Implementation boundaries
Local single-user intake for one native ETH payment. The broader specification also describes encrypted evidence retention, a trusted contact directory, URL fetching with SSRF controls, batch digests, token contracts and durable execution recovery. Those features are not implemented in this package. Evidence is transient; the local binding database contains cleartext payment metadata. A downloaded JSON is not authenticated. Use a trusted integration channel for deployment. OCR-only corrections are explicitly user-transcribed. The worker is not a complete hostile-file filesystem sandbox. Use a dedicated unprivileged OS account/container. The optional UI session is local, not multi-user authentication.
