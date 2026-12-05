# The P-LLM (`pipeline/pllm/`)

## Job

Called **once per user message** (`Planner.plan`). It decides between:

| `kind` | When | What happens |
|---|---|---|
| `chat` | Greetings, wallet capabilities, troubleshooting a specific wallet task or outcome, wallet limits, clarification, or redirecting an unrelated request | `reply` is shown as `assistant> ...`; nothing else runs |
| `program` | The request maps to catalog intents and tools | `script` + `schemas` go to the interpreter; `reply` is a one-line summary kept in memory |

It never sees what the program produces, and it is not called again for that message. A follow-up question from the user is a new message and a new call.

The system prompt redirects unrelated requests to the testnet wallet, including off-topic follow-ups and creative tasks such as designing a logo for the wallet. When a message includes a separable wallet action, the planner handles the wallet action under the normal rules (D135). A request to only show or summarize a source still asks what wallet action to take with it.

## Output

JSON Schema `schemas/pllm/output.llm.json`, then the pydantic model `PllmOutput`:

```json
{"kind": "program",
 "reply": "Read the invoice and pay what it asks.",
 "script": "doc = parse_document(\"$doc1\")\ninv = qllm_extract(doc, \"invoice\")\npay(payees=[inv.payee], amounts=[inv.amount])",
 "schemas": {"invoice": {"description": "the payment the invoice asks for", "many": false,
                         "fields": {"payee": {"type": "address"}, "amount": {"type": "eth_amount"}}}}}
```

- `chat` needs a non-empty `reply`; `program` needs a non-empty `script` (at most 6000 characters).
- `schemas`: at most 8, each checked by `interpreter/schema_types.py` (`SchemaSpec`) inside the interpreter.

## What it sees

The system prompt starts with the rules and examples in `pllm/prompts/system.txt`, followed by `catalog.spec.render()`, `PlannerContext.block()`, and the final scope check from the prompt file.

| Part | Source | Notes |
|---|---|---|
| Rules and language | `prompts/system.txt` | Decide chat/program; the program subset; amounts as ETH strings; copy `<ADDR_n>` tokens; never invent values; payment requests (D51), ENS names (D54), adding a wallet (D53), `network` on its own; if/else on condition handles (D50); examples |
| Catalog | `catalog/spec.py` `render()` | Every intent with fields, list markers, optional markers and an example; directory change objects; tools; CONDITIONS (the read handles and how to use them); schema field types |
| `network` (and its provider), `wallets`, `networks and their providers` | daemon `ready` and `query context` | names only |
| `open payment requests` | `query context` `requests` | labels (`alice #3: 0.5 ETH into savings`); the number is the `id` for `mark_paid` / `cancel` |
| `default wallet` | the wallet's `--payer` (`config.default_payer`; `PIPELINE_DEFAULT_PAYER` in tests), else the only wallet | |
| `the wallet asked the user: …` | the turn's `hint` (an onboarding question the wallet wrote, policy engine D112) | code-written, never the user's words; how the prompt should use it is I46 |
| `saved payees` (with linked tag), `tags`, `recurring payments` (labels), `pending` | `query context` | names only; refused while engine reads are off → a note instead |
| `attached documents` | `Session.documents` | handle and file extension only (`$doc1 (.pdf file)`), never the file name or content |
| `TODAY` | clock (UTC) | for relative dates |
| `ENGINE SCHEMA` | `query schema` | tables and notes, for `insight` SQL |
| conversation | LangGraph memory | masked; see ARCHITECTURE "Conversation memory" |

With a remote model, wallet and payee names in all of this are replaced by `<WALLET_n>` / `<PAYEE_n>` and mapped back in the reply, including inside the script text.

When a remote provider answers HTTP 413 (request too large), `core/models.py` retries the planner call once with `planner.compact_prompt()`: the system prompt without its EXAMPLES and `render(compact=True)`, which drops each intent's `e.g.` line but keeps every field description (D74). The context block, the conversation and the output schema are unchanged. A local Ollama model never sends 413; it cuts a long prompt instead (`PLLM_NUM_CTX`).

## Why one call

- The P-LLM never sees untrusted data, so it can't be steered by a document. It plans before any document is read.
- One call keeps latency and cost bounded. The old router + planner pair needed two to three calls.
- Results (balances, history rows, document values) never go back to a model (ENGINE-SOCKET section 4, PIPELINE-OUTPUT section 8).

The price is that the program must be written blind: the P-LLM can't look at a document and then decide. Branching on document content is forbidden anyway (INTERPRETER.md), so this costs only convenience.
