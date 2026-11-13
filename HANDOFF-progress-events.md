# Handoff: live progress events for the pipeline CLI

Context file for an LLM/agent taking over this conversation. Not committed; delete it once the work is done (or move the plan into `docs/pipeline/PLAN-f0101_base_pipeline.md` via the `updating-docs` skill).

- Repo: `/home/adarsh_jha/ethereum/repo` (read `AGENTS.md` first: it holds the git, safety and docs rules).
- Branch: `f0101_base_pipeline`, clean, HEAD `50e3779` ("changed code according to the new schema").
- Date of the conversation: 2026-11-11.
- Status: **analysis and plan only. No code has been written yet.** The last message offered to implement steps 1 to 4 (section 8); the user has not answered.

---

## 1. What the user asked

> When the user uses the CLI there is a blank screen until the agent responds. I want the user to see what the agent is doing / which phase it is in, "basically SSE". I may change the user-facing interface later (a UI, or keep the CLI). What needs to be done in the backend that is common to any path? For now, do it only on the existing CLI. Give the plan: what to change or introduce, how the architecture works with SSE, security concerns, and whether there are any requests between sending SSE events. Tell me the exact thing.

## 2. Key conclusions already given to the user

1. **SSE is not what the CLI needs.** SSE is an HTTP transport (`text/event-stream`). The CLI (`pipeline/__main__.py`) runs the graph in-process: `run_turn()` → `graph.invoke()`. There is no HTTP to put SSE on.
2. **The common backend work is a progress-event stream**: graph nodes, the model gateway, the document reader, the engine sink and the session emit typed events into a pluggable sink. Each interface adds only a renderer/adapter:
   - CLI (now): in-process callback that prints status lines to stderr.
   - WinSol Chrome extension (already designed, `docs/extension/PROTOCOL.md`): Unix socket, JSON lines, via `winsol-bridge`. Would need a new `pipeline.progress` message type. Not SSE.
   - Possible web UI (later): this is where real SSE lives.
3. **No token streaming.** Router/planner output is JSON that's untrusted until it's schema-validated; streaming it would show unvalidated LLM text. Phase progress only.
4. **No mid-stream requests needed.** The graph never waits for the user inside a turn: a question (`ask` → `END`) ends the turn and keeps the task in the checkpoint; the answer is the next turn. The only mid-turn interaction is the policy engine's own prompts during `execute` (add payee, cap-override password, approval), which in the CLI happen on the terminal and in a UI go over the engine channel (`engine.sock`: `choice.request`, `password.request`, `approval.request`), never over pipeline progress.

## 3. Why the screen is blank (verified in code)

Nothing prints until `run_turn` returns. The only mid-turn output is `session.emit(...)` in `prepare` (`pipeline/graph/build.py:308`). Slow steps:

| Step | Location | Why slow |
|---|---|---|
| route | `build.py:183` `route()` → `gateway.invoke_json("router", ...)` | LLM call; per backend 1 call + 1 repair attempt, then local→cloud fallback (up to 4 calls) |
| plan | `build.py:220` `plan()` → planner, once per utility | same |
| check | `build.py:244` → `handler.validate` → `Session.payee_saved` (`session.py:42`) → `policy-engine payee list` subprocess | subprocess |
| check / pick | `readers/document/reader.py:81` `extract()`, loop at `:89`: one reader call **per chunk** | N LLM calls |
| prepare | `build.py:289` | fast |
| execute | `build.py:311` → `sinks/policy_engine.py:136` `run()`, `self.runner(cmd, shell=False)` at `:154` | the engine **inherits the terminal** and shows its own approval screen |
| startup `--doc` | `session.py:93` `add_document_file` → `readers/document/ingest.py` `read_file` → OCR + injection classifier | seconds |

Other relevant code:
- `pipeline/core/models.py:99` `ModelGateway.invoke_json`, attempt loop `:122`, `llm.invoke(convo)` `:124`. Logs `model ok/invalid/failed` with role/backend/attempt.
- `pipeline/graph/session.py:37` `emit: Callable[[str], None] = print` (existing precedent for a session callback).
- `pipeline/graph/build.py:338` nodes registered in a loop (`entry, route, plan, check, prepare, execute`) — wrap them here.
- `pipeline/graph/build.py:343` `run_turn(graph, session, raw, thread_id="cli")`.
- `pipeline/__main__.py:25` `make_session` (gateway is built before the session), `:72` calls `run_turn`.
- `pipeline/core/security/logging.py`: `RedactingFilter` redacts secrets and addresses in logs.
- Schemas live in `schemas/<area>/` (`schemas/core/route.llm.json`, `manifest.schema.json`).
- Tests: `pipeline/tests/{core,graph,readers,sinks,utilities,attacks,ingest,live,fixtures}`; fake models, `FakeRunner`, `tests/fixtures/fake_engine.py`.

## 4. Target architecture (agreed in the plan)

```
                         ┌──────────────── backend (shared by every interface) ────────────────┐
user text ─► run_turn ──►│ graph nodes ─┐                                                      │
                         │ ModelGateway ├──► progress.emit(Event) ──► Session.progress (sink)  │
                         │ DocReader    │        (closed vocabulary, schema-checked,           │
                         │ Engine sink ─┘         no free text)                                │
                         └─────────────────────────────────────┬────────────────────────────────┘
                ┌──────────────────────────────┬───────────────┴───────────────┐
                ▼                              ▼                               ▼
        CliProgress (now)            SocketProgress (WinSol, later)     SseProgress (web, later)
        stderr; stops before the     {"type":"pipeline.progress"}       asyncio.Queue →
        engine takes the terminal    line on pipeline.sock              GET /turns/{id}/events
```

Design choice: **the sink is a callback on `Session`** (like `emit`), not LangGraph `stream_mode="custom"`/`get_stream_writer()`, because document ingest at startup runs outside the graph and one mechanism should cover everything. `graph.invoke()` stays.

### Event shape (`schemas/core/progress.schema.json`, mirrored by a dataclass)

```json
{ "v": 1, "turn": "t-3", "seq": 4, "phase": "model", "status": "repair",
  "detail": { "role": "router", "backend": "local", "attempt": 2 } }
```

| `phase` | `status` | `detail` (enums / integers only) |
|---|---|---|
| `turn` | `start`, `end` | `outcome` (`chat`/`asked`/`done`/`stopped`/`error`/`cancelled`/`rejected`), `ms` |
| `route`, `plan`, `check`, `prepare` | `start`, `end` | `utility` (registry name) for plan |
| `model` | `call`, `repair`, `fallback`, `ok`, `failed` | `role`, `backend` (`local`/`cloud`), `attempt` |
| `payee_lookup` | `start`, `end` | none — **never the name** |
| `document` | `ocr`, `scan`, `read` | `handle` (`$doc1`), `chunk`, `of` |
| `engine` | `handoff`, `returned` | `exit_code` |

## 5. Files to change / add

| File | Change |
|---|---|
| **new** `pipeline/core/progress.py` | `Event` dataclass, `Phase`/`Status` enums, `Progress = Callable[[Event], None]`, `NULL` no-op, `Tracker` (turn id, seq, timing), `validate()` against the schema. Exceptions inside a sink are caught and logged — a broken UI must never break a payment flow. |
| **new** `schemas/core/progress.schema.json` | strict, `additionalProperties: false`, enums everywhere |
| `pipeline/graph/session.py` | `progress: Progress = NULL` next to `emit`; emit in `payee_saved()` and `add_document_file()` |
| `pipeline/graph/build.py` | decorator around each node in the `g.add_node` loop → `start`/`end`; `run_turn` emits `turn start/end` |
| `pipeline/core/models.py` | `ModelGateway.progress` attribute (set in `make_session`); emit `call` before `llm.invoke`, `repair` on attempt 2, `fallback` on next backend, `ok`/`failed` |
| `pipeline/readers/document/reader.py` | `document read chunk=i of=n` in `extract()` |
| `pipeline/sinks/policy_engine.py` | `engine handoff` before `self.runner(cmd)`, `returned` after. CLI renderer must clear its line and stop any spinner on `handoff` |
| `pipeline/__main__.py` | `CliProgress` renderer on **stderr** (`· understanding your request…`, `· asking the cloud model (retry 1)…`, `· reading invoice.pdf (2/5)…`, `· handing over to the policy engine`); `--quiet` / `--verbose`; non-TTY → plain lines, no `\r`/spinner; optional spinner on a daemon thread, no new dependency |
| tests | `tests/core/test_progress.py` (tracker, schema, failing sink doesn't break a turn); `tests/graph/` event order for chat / act / ask / document pick / execute with fake models + `FakeRunner`; **leak test**: turns containing addresses, payee names and document text → assert no event JSON contains any of them |
| docs | `docs/pipeline/ARCHITECTURE.md` (events column in the flow table, "Progress events" section); `docs/pipeline/DECISIONS.md` new entry ("progress is a session callback with a closed vocabulary, not SSE, not token streaming"). Follow `.agents/skills/updating-docs/SKILL.md`; files under `docs/` are not humanized |

Out of scope now (needs the extension branch owner): `pipeline.progress` in `docs/extension/PROTOCOL.md`, the bridge allowlist in `extension/bridge/src/policy.rs` (otherwise `type_not_allowed`), `extension/src/shared/protocol.ts`.

## 6. Security points given to the user

1. **No free text in events**: codes, enums, counts, `$doc` handles, registry names only. Never model output, user text, addresses (even masked tokens), payee names, document content or exception messages. Matches PROTOCOL.md's "no free text from the engine"; each UI renders its own labels, so injected text can't reach the progress line.
2. `payee_lookup` carries no name (preserves the 2026-11-10 rule that the saved payee list is never exposed).
3. Showing `backend: cloud` is a useful privacy disclosure; keep the model name out.
4. Progress never appears on or near the approval screen; the CLI stops drawing at `engine handoff` so it can't interleave with the engine's prompts.
5. Sink failures are swallowed and logged; they never abort a turn.
6. Verbose logging of events still goes through `RedactingFilter`.
7. Future web SSE: bind `127.0.0.1`, bearer token (like the bridge's `<role>.token`), check `Origin` (DNS rebinding / CSRF), no `Access-Control-Allow-Origin: *`, unguessable turn ids.

## 7. Request flow per interface

- **CLI**: no requests at all; function calls in one process; callback prints synchronously.
- **Web SSE (later)**: `POST /turns {text}` → `{turn_id}`; `GET /turns/{id}/events` streams progress, then a final `reply` event, then closes; answers to questions are a new `POST /turns`. Client only reconnects with `Last-Event-ID` (keep a small per-turn buffer); server sends `: ping` heartbeats. A web server can't attach the engine to a terminal, so a web UI depends on the engine-socket path (not a pipeline change).

## 8. Next steps (proposed order)

1. `progress.py` + schema + tracker + unit tests.
2. Instrument gateway, nodes, reader, sink, session.
3. `CliProgress` renderer, terminal handoff, flags.
4. Leak tests and event-order tests.
5. Docs (ARCHITECTURE, DECISIONS).

Nothing here touches `policy-engine/` or the shared Rust files (`policy-engine/engine/src/{types.rs,lib.rs,main.rs}`).

## 9. Rules the next agent must follow (from AGENTS.md)

- Python only through `uv` (`uv run pytest`, `uv add`, then re-export `pipeline/requirements.txt`). Never call `python` directly.
- Pipeline work never edits `policy-engine/`.
- Never commit to `main`; commit/push only when asked, following `.agents/skills/commit-and-push/SKILL.md` (commit messages through the `humanizer` skill, **no AI attribution**: no `Co-Authored-By`, no "Generated with").
- PRs only when a merge is requested now (`create-pr` skill, `Merger: <login>` = rirzoo, ShashGreninja or Klaidoscope14).
- Never log/commit private keys, `.env`, `store.json`, keystores, RPC URLs with keys. Testnets only (Sepolia, anvil).
- Never put LLM text on the approval screen.
- Test commands: `uv run pytest` (offline); `PIPELINE_LIVE_TESTS=1 uv run pytest pipeline/tests/live` (live, OpenRouter).
