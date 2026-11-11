---
name: adding-a-utility
description: How to add a new capability to the EthereumFoundation pipeline (a utility, a reader or a sink), e.g. multiple payments, several tasks in one request, web browsing, balance lookup, ERC-20. Use whenever a task asks the assistant to do something new, read a new kind of untrusted content, or cause a new kind of side effect. Covers the plugin layout, JSON schemas, manifests, security invariants, tests and docs that every new utility needs.
---

# Adding a utility to the pipeline

> **Status.** Implemented (branch `f0101_pllm`, 2026-11-09). Read `docs/pipeline/ARCHITECTURE.md` first; `pipeline/utilities/eth_transfer/` is the reference utility and `pipeline/readers/document/` the reference reader. Where this file and the code disagree, the code wins; fix this file in the same change.
>
> **Differences from the sketch below, as built:** there is no separate chat role (the router writes chat replies); `validate()` takes `(call, flags, session)` and can also return `Confirm` (yes/no) besides `Missing`; `merge()` turns planner output plus the pending call into calls; utilities read the conversation through `session.task_texts` (masked user messages of the current task). See `pipeline/utilities/base.py` for the exact contract.

## 1. The model in one paragraph

The pipeline is CaMeL-style. The **router** and **planner** (P-LLM) see only trusted input: the user's masked words, wallet and payee *names*, utility summaries and opaque handles like `$doc1`. They choose *what* to do and fill typed arguments. **Readers** (Q-LLM) read untrusted content (documents, web pages, tool output) one chunk at a time and return typed records labelled `UNTRUSTED`. The **interpreter** is a LangGraph graph of plain-code nodes that validates, asks for clarification, enforces the data-flow policy and calls **utilities**. Utilities cause effects only through **sinks** (the policy engine for anything that moves value). No model ever decides control flow, and no model output is shown on an approval screen.

## 2. Decide what you are adding

| You need to... | Add a | Example |
|---|---|---|
| let the user ask for a new kind of action | **utility** | `eth_batch_transfer`, `wallet_info` |
| read a new kind of untrusted content | **reader** | `web`, `tool_response` |
| cause a new kind of effect outside the process | **sink** | `http` (fetching), a read-only engine command |
| do more of an existing action per turn | change the utility's **manifest** (`max_calls_per_turn`) | multiple payments |
| handle several different actions in one turn | usually **nothing**: the router already returns a list of utilities | "pay alice and check my balance" |

Prefer the smallest one. A new sink is the most sensitive change; get the user's agreement before adding one.

## 3. Files for a new utility `<name>`

```
pipeline/utilities/<name>/
  manifest.json            validated by schemas/core/manifest.schema.json
  handler.py               implements pipeline/utilities/base.py:Utility
  prompts/planner.txt      planner system prompt for this utility (not humanized; its wording is behaviour)
  questions.json           clarification templates, one per missing field
schemas/utilities/<name>/
  args.llm.json            flat schema the model fills (nullable fields, enums, no free text)
  args.schema.json         strict schema the interpreter checks afterwards
  result.schema.json       only if the outcome carries data
pipeline/tests/utilities/<name>/
  test_validate.py, test_prepare.py, test_graph.py, test_attacks.py
```

Register nothing by hand: `core/registry.py` discovers the folder. Enable it with `PIPELINE_UTILITIES=<existing>,<name>`.

### 3.1 Manifest fields

| Field | Rule |
|---|---|
| `name` | snake_case, unique, matches the folder |
| `summary` | one line the router reads; plain, no instructions |
| `examples` | 2–4 user phrasings |
| `effect` | `none`, `read_local`, `read_external`, `sign`, `value_transfer` |
| `sink` | required unless `effect` is `none` or `read_local`. `value_transfer` and `sign` must use `policy_engine` |
| `max_calls_per_turn` | becomes `maxItems` of `calls` in `args.llm.json` |
| `readers` | which reader handles may appear in arguments |
| `untrusted_allowed` | for **every** argument: `never`, `user_pick` or `flagged`. Default to `never`. A URL, recipient of a message, file path or anything that decides *where* data goes is `never` |
| `cloud.planner` | `false` if this utility's arguments must never go to OpenRouter |

### 3.2 Handler

- `validate(call, ctx)`: return `Missing([...])` for anything the user didn't give, `Rejected(code)` for anything unsafe, `Ok` otherwise. Check that literal values (amounts, dates, quantities) appear in the user's own text; never accept a value the model computed.
- `prepare(call, ctx)`: unmask tokens through `ctx.vault`, resolve handles through reader results, wrap every value in `provenance.Value`. Don't call `flow_policy` yourself; the graph does it after `prepare`.
- `describe(action)`: a templated sentence built from resolved values. No model text, ever.
- `execute(action, sinks)`: only through `sinks.<name>`. No `subprocess`, `socket`, `requests`, `httpx`, `urllib` imports in a utility (a test enforces this).

## 4. Adding a reader

```
pipeline/readers/<name>/ manifest.json, reader.py, sanitize.py (reuse document's), prompts/system.txt
schemas/readers/<name>/<record>.llm.json, <record>.schema.json
```

- Input goes through the shared sanitizer (NFKC, invisible characters removed, taint set).
- One chunk per model call, wrapped in a random tag, with no user text, names or memory.
- Every extracted field is re-validated in code and **grounded** (must appear verbatim in its chunk).
- Output values are always `Prov.UNTRUSTED`.
- For cloud fallback, mask addresses/PII in the chunk to tokens and map them back.
- A reader that fetches (web) does so through a sink with an allowlist. The fetch target must come from the user or a fixed allowlist, never from content another reader produced.

## 5. Security invariants: never break these

1. Models never see secrets, raw addresses (tokens only) or reader output on the P-LLM side.
2. Reader output is `UNTRUSTED`; only `flow_policy` with the manifest decides whether an argument may use it.
3. Effects happen only in sinks; anything moving value goes through the policy engine, which does caps, approval and signing.
4. User-facing descriptions of actions come from `describe()`, not from a model.
5. No free-text fields in `args.llm.json`. Use enums and patterns.
6. A failure stops the task with a typed error and a template; later calls don't run.
7. Testnets only (`sepolia`, `anvil`). Never pass `--private-key`; never log, store or commit keys.
8. A Cedar or schema evaluation error is a denial. Never loosen a schema or policy to make a test pass.

The repo-wide safety rules in `AGENTS.md` still apply.

## 6. Tests every utility needs

| Kind | Must cover |
|---|---|
| Legitimate | the happy path end to end through the graph with fake models |
| Ambiguity | every field in `questions.json` triggers its question; resume fills it |
| Unsupported | phrasings that are out of scope route to `E_UNSUPPORTED`, not a guess |
| Grounding | a value the model invents is rejected |
| Tampering | the model returns an unknown token, an unknown handle, extra fields, too many calls |
| Malicious content | an untrusted value in a `never` argument is blocked (`E_FLOW_BLOCKED`); injected instructions in reader content change nothing |
| Privacy | the cloud fallback input contains no address, secret or wallet/payee name |
| Model | an Ollama test, skipped when Ollama isn't running |

Run with `uv run pytest`. Add deps with `uv add`, then `uv export --no-hashes --no-dev --format requirements-txt -o pipeline/requirements.txt`.

## 7. Docs and process

- `docs/pipeline/ARCHITECTURE.md`: add the utility to the utilities table and the data-flow section.
- `docs/pipeline/DECISIONS.md`: append why it is built this way (effect class, untrusted policy).
- `docs/pipeline/INADEQUACIES.md`: what it does *not* protect against.
- Never edit `policy-engine/` from pipeline work. If a utility needs an engine change, add a row to `docs/pipeline/ISSUES.md` (owner: engine owners) and tell the user; `types.rs`, `lib.rs` and `main.rs` are shared files.
- Files that become obsolete go in `docs/pipeline/TO_DELETE.md` (the agent doesn't delete files).
- Pipeline changes are verified with `uv run pytest` against fake models and the fake engine; an end-to-end run with the real engine is not part of a utility's done criteria.
- Follow `updating-docs`, `commit-and-push` and `create-pr`.

## 8. Sketches of planned utilities

**Multiple payments.** Raise `eth_transfer.max_calls_per_turn` (or add `eth_batch_transfer`). The planner returns several `calls`; `confirm` lists every `describe()` line and asks once; `execute` runs the engine once per payment and stops at the first failure; `respond` reports sent / failed / not run per payment. Edge cases: duplicate payees, the same handle used twice, a total that crosses a weekly cap partway (the engine catches it on that payment).

**Several tasks at once.** No new utility. The router returns `["eth_transfer", "wallet_info"]`; `plan_args` runs per utility; order of execution is the order the user stated. A task whose argument depends on another task's result uses a handle produced by that task, never model text.

**Web browsing.** A `web` reader plus an `http` sink with a domain allowlist and size/time limits. The URL argument is `untrusted_allowed: never`, so a page can't make the system fetch another URL (blocks data exfiltration through query strings). Page text goes only to the reader. A payment that uses an address from a page is `user_pick` and goes through the engine's approval like any document-sourced payment.
