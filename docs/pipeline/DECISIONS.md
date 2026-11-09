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
