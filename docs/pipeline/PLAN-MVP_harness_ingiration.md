# PLAN: external agent (harness) integration (`MVP_harness_ingiration`)

Base: `MVP` at `5c5f39c6`. Owner: huzaim. Status: **prototype built** (phases 1–3 for the terminal wallet; phase 4, the extension, not started).

> **The design changed after this plan was written; pipeline D71 and policy engine D145 are what is built.** The agent sends the user's own words (`user_text`) with its script, not a summary. The gate runs in its **normal mode** against those words (the same grounding and one check as a P-LLM program), so there is no gate agent mode, no "confirm every value" question and no intent allowlist. The MCP tool is `submit_script(script, user_text)`. Sections 3–6 below still describe the earlier design where they mention a summary, agent mode or `AGENT_INTENTS`; [docs/AGENT-INBOX.md](../AGENT-INBOX.md) and [new/MCP.md](new/MCP.md) describe the prototype.

An external agent (Claude Code, Codex, any MCP client) can propose wallet actions to the user's running wallet. It is an **added feature only**: off unless the user turns it on, in its own files, and with it off the wallet, the pipeline and the policy engine behave exactly as on `MVP`.

## 1. Goal and non-goals

| | |
|---|---|
| **Goal** | The user works in their agent ("pay alice 0.01 for the API bill"). The agent writes a program in the interpreter's language and submits it; the P-LLM is not used. The program runs on the interpreter and through the release gate exactly like a P-LLM program. The user gets **one check**, the gate's confirmation, as in the P-LLM pipeline, then the engine's approval card with their own password. The agent gets back only the outcome. |
| **Goal** | The same feature in both front ends: the terminal `wallet` and the browser extension's `wallet-host`. |
| **Non-goal** | No change to the P-LLM, the Q-LLM, the interpreter, the readers, OCR, the injection classifier or the catalog's existing intents. |
| **Non-goal** | No change to the policy engine daemon, `engine.sock`, Cedar policy or schema, or the shared `policy-engine/engine/src/{types.rs,lib.rs,main.rs}`. A later Cedar rule for agent plans (section 9) is a separate change, agreed with the other owners first. |
| **Non-goal** | The agent never gets documents, web pages, pastes, balances, history rows, addresses it didn't send, keys or passwords. |
| **Non-goal** | No agent-driven signing, no auto-approve, no "trust this agent" setting. Every plan is confirmed by the user, every transaction approved on the engine's card. |
| **Non-goal** | No extra accept card and no separate agent budget. Agent plans use the same check, caps, Cedar policy and approval card as the P-LLM pipeline. |

## 2. Where it sits

The agent takes the P-LLM's place **for its own plans only**. A typed message still goes to the P-LLM as today.

```
                                    ┌────────────── unchanged (MVP) ──────────────┐
 user types in wallet / extension ──► P-LLM ──┐
                                              ├──► interpreter child ──► release gate ──► front end act()
 external agent ─MCP─► pipeline.mcp ─inbox─► front end ─`agent`─┘          (agent mode)        │
   (new)               (new)        (new)    (P-LLM skipped)                                   ▼
                                                                      engine.sock ─► caps, Cedar, approval card
                                                                                    (unchanged)
 agent ◄── outcome + [{intent, code}] only ─── front end (new)
```

| Piece | Status on `MVP` | This branch |
|---|---|---|
| `pipeline/mcp/` (MCP server over stdio) | Not on `MVP` | New: `wallet_context`, `check_script`, `preview_plan`, `submit_plan` |
| Agent inbox (Unix socket) | Not on `MVP` | New: client in `pipeline/mcp/inbox.py`, listener in each front end behind a flag |
| `agent` message in PIPELINE-STDIO | Not on `MVP` | New message type; `pipeline/serve.py` gains one handler |
| Release gate agent mode | Not on `MVP` | One flag on `GateInput`, default off |
| `pipeline/orchestrator/agent.py` | Not on `MVP` | New: runs an agent's program without the P-LLM |
| Terminal `wallet --agent` | Not on `MVP` | New flag, new module; the check is the existing confirmation screen |
| Extension `wallet-host` agent inbox | Not on `MVP` | New, behind its own setting (phase 4) |
| Interpreter, P-LLM, Q-LLM, readers, engine, Cedar | On `MVP` | **Untouched** |

## 3. Trust model

The P-LLM is trusted because it only sees the user's masked typed text. The external agent is **not** trusted: it reads files, web pages and tool output, so a prompt injection can steer it. So:

1. **The agent's words are never the user's words.** Nothing it sends is grounded as typed text. Meta 102 is `agent`, never `typed`.
2. **One check, as in the P-LLM pipeline.** The release gate's confirmation, drawn by the wallet like any other `ui` confirm. No extra accept card. Because the user typed nothing, every request and every value is on it (it is asked even when there are no values), with the agent's summary labelled as the agent's. Then the engine's own approval card with the keystore password, as today.
2a. **Same limits as typed requests.** The same caps, Cedar policy and approval card. No separate agent budget.
3. **Narrow reach.** An agent may queue only `pay`, `recurring`, `request`, `status`, `history`, `activity` and `rate` (open question Q1 for `insight`). Never `directory` (saved payees), `settings`, `preferences`, `wallet`, `network`, `mandate`, `deposit`, `tx_control` or `swap`. This blocks the payee swap: save an attacker's address as "alice", then "pay alice".
4. **Hard checks stay.** The payer must be a wallet the engine lists. A raw `0x` in the program is refused. An address must be `<ADDR_n>` from the summary's own vault and is shown in full. A request number must be one the engine labels.
5. **Little comes back.** The agent gets an outcome word and `[{intent, code}]`, never engine data, the user's answers or error text the agent didn't write.
6. **Local only, same user.** The inbox is a Unix socket in a `0700` directory owned by the user; the listener checks the peer's uid; the client refuses an unsafe directory or socket. No TCP, no network.
7. **One at a time.** While a plan, a turn, a card or a prompt is open, a new plan gets `busy`.

## 4. "Added feature only": the guarantees and how each is checked

| # | Guarantee | How it is kept | Check |
|---|---|---|---|
| G1 | Off by default | The inbox exists only with `wallet --agent` (terminal) or the host's agent setting (extension). No flag, no socket, no thread. | Rust test: without the flag the socket path does not exist and no listener thread starts |
| G2 | The typed path is byte-for-byte the same | In existing files the new code is one branch on `agent=True` (gate) or one new message handler (`serve.py`). Nothing else in them changes. | Every existing test passes unchanged; a golden test runs the typed fixtures and compares the released requests with `MVP`'s |
| G3 | No new reach into the engine | The agent path ends in the same `reply` the front end already runs through `act()`; no new engine message, no new query. | `allowed_query` and the wallet's relay are unchanged (diff review); bridge test `only_grounding_reads_are_forwarded` still passes |
| G4 | Core components untouched | No edits under `pipeline/{interpreter,pllm,qllm,readers,ocr,injection,catalog}`, `policy-engine/engine/`, `policy-engine/policy/`, `policy-engine/proto/`. | A CI step (or `scripts/check-harness-scope.sh`) fails if this branch's diff against `MVP` touches those paths |
| G5 | A broken agent can't break the wallet | Inbox errors close that connection only; a bad plan is refused before it reaches the user; the pipeline child refuses unknown fields. | Tests: malformed lines, oversized lines, half-written lines, a client that never reads, a client that disconnects mid-card |
| G6 | The agent's plan never enters the P-LLM's memory | `on_agent` doesn't touch session memory or the up-arrow history; only the engine's codes go back through the existing `note`. | Test: after an agent plan, the next typed turn's P-LLM prompt contains no agent text |
| G7 | Nothing persistent changes | No new config file, no new store field, no new keystore access. The flag is per run. | Diff review; `store.json` schema unchanged |
| G8 | Removable | Deleting `pipeline/mcp/`, `pipeline/orchestrator/agent.py`, the wallet's agent module and the few marked lines restores `MVP`. | Section 7 lists every touched line |

## 5. Interfaces

### 5.1 MCP tools (`python -I -m pipeline.mcp`, JSON-RPC 2.0 over stdio, tools only, no SDK)

| Tool | Read-only | Does |
|---|---|---|
| `wallet_context` | yes | Language rules (from the P-LLM's prompt), catalog, wallet names, how to use the server |
| `check_script` | yes | Language check only |
| `preview_plan` | yes | Dry run: interpreter child plus the gate with a recording UI; sends nothing |
| `submit_plan(script, summary)` | **no**, `destructiveHint` | Secret scan, language check, then the inbox; waits for the user; returns `{ok, sent, outcome, results, message?}` |

Settings by environment: `PIPELINE_MCP_WALLETS`, `PIPELINE_AGENT_SOCKET`, `PIPELINE_AGENT_TIMEOUT` (default 600 s).

### 5.2 Agent inbox (new contract, `docs/AGENT-INBOX.md`)

- **Path:** `PIPELINE_AGENT_SOCKET` / `--agent-socket`, else `$XDG_RUNTIME_DIR/ef-wallet/agent.sock`, else `<tmp>/ef-wallet-<uid>/agent.sock`.
- **Framing:** JSON lines, at most 1 MiB, strict fields both ways.
- **Client → front end:** `plan{version: 1, script, summary}`. Nothing else.
- **Front end → client:** one `result{outcome, results?, message?}`, then close.
- **Outcomes:** `sent`, `denied`, `cancelled` (the user said no at the check or a card), `busy`, `error`.

### 5.3 PIPELINE-STDIO: one new message (`docs/PIPELINE-STDIO.md` section 3)

`agent{id, script ≤ 8000, summary ≤ 2000}` → the same `ui` / `query` / `reply` / `error` lines as a `turn`. A front end that never sends it sees no difference.

### 5.4 Output format (`docs/PIPELINE-OUTPUT.md`)

Meta 102 gains the value `agent`; 101 is `mcp:external-agent`; 105 is `[external agent] <summary>`. No new field. The engine stores meta as today.

## 6. Phases and tasks

Each phase ends green (`uv run pytest`; `cargo fmt --check && cargo clippy -D warnings && cargo test --workspace`) and can merge on its own. Nothing user-visible is on until phase 3.

### Phase 0: contract and scope guard (docs only)
- [ ] Write `docs/AGENT-INBOX.md` (5.2), the PIPELINE-STDIO `agent` row (5.3), the PIPELINE-OUTPUT meta 102 value (5.4).
- [ ] Pipeline DECISIONS D71 (MCP server, dry run) and D72 (agent plans through the front end); policy engine DECISIONS D145 (front ends host the agent inbox; engine unchanged).
- [ ] Add `scripts/check-harness-scope.sh` for G4.
- [ ] Review with the wallet owner and the extension owner before code (both front ends implement 5.2).

### Phase 1: MCP server, dry run (Python)
- [ ] `pipeline/mcp/{__init__,__main__,server,tools}.py`: `wallet_context`, `check_script`, `preview_plan`.
- [ ] Interpreter runs in its sandboxed child with no documents; gate with a recording UI.
- [ ] Flowtrace `watch(...)` for each tool (`docs/pipeline/new/FLOWTRACE.md`).
- [ ] Tests `pipeline/tests/mcp/`: protocol, every tool, secrets refused, no balance or document text in any answer, a real `python -I -m pipeline.mcp` process.
- [ ] Docs: `docs/pipeline/new/MCP.md`, ARCHITECTURE layout rows.
- Source: stash "MCP stage 1 dry-run tools"; renumber its D69 to D71 (MVP took D69 and D70).

### Phase 2: agent plans in the pipeline child (Python)
- [ ] `pipeline/gate/release.py`: `GateInput.agent = False`; `AGENT_INTENTS`; `_agent_intents`; `_check_agent_literal`; the always-asked confirmation; meta 102. Each addition behind `if g.agent`.
- [ ] `pipeline/orchestrator/agent.py`: summary checks, secret scan, `check_program`, own vault, engine context through the relay, interpreter child, gate in agent mode.
- [ ] `pipeline/serve.py`: `agent` in `FIELDS`/`CHECK`, `on_agent`, catch `Refused`.
- [ ] `pipeline/mcp/inbox.py` (client) and `submit_plan`.
- [ ] Tests: `tests/gate/test_agent.py`, serve tests for `agent`, inbox tests on a real socket, G2 golden test, G6 memory test.
- Source: stash "agent inbox stage 2 (D70)"; renumber D70 to D72; add `activity` to `AGENT_INTENTS`.

### Phase 3: terminal wallet `--agent` (Rust, `policy-engine/wallet/`)
- [ ] New module `wallet/src/agent.rs`: flag parsing (`--agent`, `--agent-socket`), directory `0700` check or create, stale-socket removal, bind, `chmod 0600`, peer uid check (`SO_PEERCRED` / `getpeereid`), remove on exit.
- [ ] Listener thread that only queues a plan for the UI loop; `busy` when anything is open.
- [ ] When the wallet is idle, send `agent{id, script, summary}` to the pipeline child; draw its `ui` lines as for a turn. The gate's confirmation is the one check; no new card.
- [ ] Run the `reply` through the existing `act()`; keep meta 102 `agent`.
- [ ] Send `result` after the last engine answer (where `note()` fires); `error`/`cancelled` on early ends.
- [ ] No history entry, no onboarding tick, no strike.
- [ ] Hooks in `main.rs`: flag parse, start the listener, one branch in the event loop. Nothing else in `main.rs`.
- [ ] Tests: G1 (no flag, no socket), wrong uid refused, `busy`, no at the check → `cancelled`, child `error` → `error`, a full plan against the fake pipeline.
- [ ] `scripts/demo.sh --agent` and `policy-engine/README.md` usage line.

### Phase 4: extension host agent inbox (Rust, `policy-engine/bridge/`, extension panel)
- [ ] Same listener as phase 3, shared code if the owners agree (a small module both crates use), behind the host's own opt-in.
- [ ] `wallet-host` sends `agent` to its `pipeline.serve` child (`camel.rs` gains a `start_agent` beside `start_turn`); the panel shows the gate's check with its existing confirmation popup.
- [ ] Reuse `released()` and `finish()` for the reply and the codes; `result` to the agent from `finish()`.
- [ ] `docs/policy-engine/EXTENSION-CAMEL.md` section; `extension/RED-TEAM.md` rows for the agent path.
- [ ] Owner: extension owner, or this branch with their review.

### Phase 5: end to end and hardening
- [ ] On anvil: Claude Code with `pipeline.mcp` configured → `wallet --agent` → the check → approval card → `sent`. Repeat for decline at each step.
- [ ] Red-team cases: the agent tries `directory`, a raw address, an address not in the summary, a payer not listed, a fake request number, a 1 MiB line, 50 parallel connections, a symlinked socket, another user's socket.
- [ ] `FLOWTRACE=1` run shows every hop.
- [ ] `docs/pipeline/new/RUN-E2E.md` section for the agent path.

## 7. Files touched

New files (removable in one go): `pipeline/mcp/*`, `pipeline/orchestrator/agent.py`, `pipeline/tests/mcp/*`, `pipeline/tests/gate/test_agent.py`, `policy-engine/wallet/src/agent.rs`, its tests, `docs/AGENT-INBOX.md`, `docs/pipeline/new/MCP.md`, `scripts/check-harness-scope.sh`.

Existing files, each change listed:

| File | Change |
|---|---|
| `pipeline/gate/release.py` | `agent` field (default off) and the branches in 6/phase 2 |
| `pipeline/serve.py` | `agent` message: two `CHECK` entries, one `FIELDS` row, `on_agent`, `Refused` in one `except` |
| `pipeline/devtools/flowtrace/hooks/builtin.py` | `watch(...)` lines |
| `policy-engine/wallet/src/main.rs` | flag parse, listener start, one event-loop branch |
| `policy-engine/wallet/src/pipeline.rs` | send `agent` (beside `turn`) |
| `policy-engine/bridge/src/camel.rs`, `bin/wallet-host.rs` | phase 4 only |
| `extension/panel.js` | phase 4 only: label an agent plan's messages in chat |
| Docs | PIPELINE-STDIO, PIPELINE-OUTPUT, both DECISIONS, ISSUES, INADEQUACIES, ARCHITECTURE, MCP.md, FLOWTRACE.md, `AGENTS.md` layout row |

Not touched: everything in G4.

## 8. Tests summary

| Layer | Tests |
|---|---|
| Gate | Every value confirmed; a no cancels; no-value plans still asked; disallowed intents refused; addresses only via the summary vault; payer listed; request number labelled |
| Serve | `agent` without a P-LLM call; decline → `E_CANCELLED`; refusals; unknown fields refused; G6 |
| MCP | Tool list and hints; each tool; secrets; no leak; real stdio process |
| Inbox client | Real socket; status skipped; malformed answers; `0755` directory; missing socket; path rule |
| Wallet | G1; peer uid; `busy`; each outcome; full plan with the fake pipeline |
| Regression | Whole suites unchanged (G2); scope check (G4) |
| End to end | Phase 5 |

## 9. Known limits (to go in INADEQUACIES)

1. **A user who confirms without reading pays what the agent planned.** The same caps, Cedar policy and approval card as typed requests are the last line. A separate, lower agent budget was considered and not chosen: agent plans use exactly the P-LLM pipeline's limits.
2. **`preview_plan` grounds against the agent's own `user_text`.** It proves the program matches that text, not that the user typed it. `submit_plan` doesn't rely on it.
3. **Previews don't see saved payees** (no engine in the MCP process). Submits do.
4. **No documents for agents.** "Read this invoice and pay it" stays a typed request.
5. **The MCP process trusts its environment** (`PIPELINE_AGENT_SOCKET`). The directory and owner checks limit where it can connect, not which wallet of the same user answers.

## 10. Open questions

| # | Question | Default if not answered |
|---|---|---|
| Q1 | Allow `insight` for agents? | No |
| Q2 | Allow `recurring` for agents, or only one-off `pay`? | Allow; it still needs the engine's card |
| Q3 | Phase 4 owner: this branch or the extension owner? | Extension owner, this branch reviews |
| Q4 | Check timeout | None; no or closing the wallet ends it, the client times out at 600 s |
| Q6 | Also offer simple MCP tools (`pay(payee, amount, payer)`, `status()`) that write the script on the server, besides `submit_plan` with a full script? | No; the agent writes the script |
| Q5 | Share the listener between `wallet` and `wallet-host` as a small crate? | Yes, if both owners agree in phase 0 |

## 11. Merge order

Phase 0 → 1 → 2 → 3 → 4 → 5, each its own PR into `MVP` from this branch or a child branch (`MVP_harness_ingiration01`, ...). Phases 0–2 change only the pipeline and docs; phase 3 only the terminal wallet; phase 4 only the extension host and panel.
