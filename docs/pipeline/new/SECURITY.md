# Security

Path by path (typed, documents, web pages, pastes, external agents, remote models, scheduled payments, telemetry), with what breaks each one's mix of untrusted input, private data and outside action: [SECURITY-FLOWS.md](../../SECURITY-FLOWS.md).

## Trust boundaries

| Component | Trusted? | Sees | Can cause |
|---|---|---|---|
| User's typed text | trusted intent, untrusted format | — | everything, after the engine's approval |
| Ingest (code) | yes | raw text | rejection; masking |
| P-LLM | output untrusted (an LLM), input trusted | masked text, names, handles | a program, nothing else |
| Interpreter (code, child process) | yes | program, documents | requests queued in JSON |
| Q-LLM | no | one chunk of verified document text | typed values marked untrusted |
| Document, web page, pasted text | no | — | nothing directly (checked when it comes in: WEB.md, PASTE.md) |
| Gate (code) | yes | interpreter JSON, vault | final payloads, user confirmations |
| Engine | yes (separate user, own checks) | final payloads | signing and sending, after its own card |

## Properties and where they are enforced

| Property | Where | Test |
|---|---|---|
| Secrets in the message never reach a model, memory or log | `Session.ingest` → `secrets.scan` | `flows/test_turns.py::test_secret_input_is_dropped_before_any_model`, `core/test_security.py` |
| A secret inside a document blocks it | `readers/document/prepare.py` | `ingest/test_documents.py::test_prepare_withholds_injected_lines_and_blocks_a_secret` |
| User-typed addresses never reach a model or the interpreter | vault tokens; child gets no vault | `test_typed_address_never_reaches_a_model`, `test_subprocess.py` |
| The P-LLM never sees document content or file names | handles + extension only | `test_invoice_document_flow` |
| The Q-LLM never sees the request | extractor builds its own message | `test_invoice_document_flow` |
| The program can't run arbitrary code | AST subset, our own evaluator | `interpreter/test_runtime.py::test_rejected_constructs` |
| Document content can't choose which requests are made | no branching / filtering / indexing on untrusted | `test_branching_on_document_content_is_refused`, `test_filtering_...` |
| Document values never land in sensitive fields | `never` policy, e.g. every field of `directory`, `settings`, `preferences`, `mandate`, `deposit` and `tx_control` (D65) | `gate/test_release.py::test_document_value_cant_become_a_saved_payee_address` |
| Document values for payees/amounts need the user's yes | `confirm` policy | `test_document_values_need_the_users_yes`, `flows::test_injected_document_values_still_need_a_yes` |
| Fields of different records never mix | pick groups | `test_pick_one_record_when_the_document_states_several` |
| The P-LLM can't invent payees, addresses, wallets, hashes | literal grounding | `gate/test_release.py` (`test_invented_raw_address_is_refused`, …) |
| An injected document is blocked, or its flagged lines withheld, before any model reads it | risk score S per safety level, at attach time | `ingest/test_documents.py::test_level_table`, `flows::test_blocked_document_is_refused_at_attach` |
| Injection lines never reach the Q-LLM, at any level; white text only at easy | `decide.py` | `test_injection_lines_are_never_read…`, `test_white_text_counts_on_medium_and_hard…`, `flows::test_attach_yes_proceeds_without_the_flagged_line` |
| The user decides on suspicious documents (medium, hard) | `Session.attach` | `flows::test_attach_asks_on_medium_and_no_discards_the_document` |
| Read results never go back to a model | memory keeps codes only | `flows::test_memory_keeps_replies_not_results`, `serve/test_serve.py::test_note_goes_into_the_next_turns_memory` |
| Document, page or paste text never goes back into the planner's memory | `orchestrator/taint.py` `safe_memory` at every memory write (D128) | `flows/test_memory_taint.py` |
| No program the planner can write gets a document value released unseen, and a document's record count changes nothing unseen | interpreter taint + gate `confirm` (D118) | `redteam/test_structural_fuzz.py` (7776 programs, D129) |
| An external agent can't change rules, payees, settings or wallets | `AGENT_INTENTS` in the pipeline and in the engine (D130, policy engine D221) | `serve/test_agent_message.py::test_an_agent_cant_change_the_rules_or_the_wallet`, `engine/tests/daemon.rs::agent_origin` |
| Every value of an agent's plan that acts is shown in one question first | `GateInput.confirm_all` (D131) | `serve/test_agent_message.py::test_a_grounded_script_is_released_without_the_pllm_after_one_question` |
| A file leaves the machine for a remote reader only with the user's yes for that file | `Session.attach`, `real_deps` local reader (D132) | `flows/test_local_documents.py` |
| Engine prompts are answered only by the user | the pipeline has no socket; the wallet answers prompts (PIPELINE-STDIO) | `serve/test_serve.py::test_the_pipeline_never_asks_for_a_secret` |
| Payloads match the real engine's parser | pydantic models + real daemon | `catalog/test_contract.py`, `engine/test_real_engine.py` |
| Testnets only | `network` intent pinned; engine pins chain ids | `test_network_is_pinned_to_testnets` |
| A crashing interpreter leaks nothing | `run_job` catches all; parent reads one JSON line | `test_crash_is_contained` |

## Not protected (see ../INADEQUACIES.md)

- The interpreter child runs as the same OS user as the parent: it is a process boundary for memory and inputs, not a sandbox. A bug in our evaluator plus a malicious program could reach the engine socket if the user is in `pe-clients`.
- With the cloud backend, P-LLM prompts (masked) and document chunks (addresses masked, other text not) go to OpenRouter.
- Grounding is textual; a confirmation the user approves without reading lets a wrong value through to the engine card, which is the final check.
- `openrouter/free` routes to different models per call; quality and data handling vary.
