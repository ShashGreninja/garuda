# Building a front end on the pipeline: documents, web pages, pastes

For whoever builds the face of the system. There are two front ends: the `wallet` TUI (`policy-engine/wallet/`) and the browser extension's native host `wallet-host` (`policy-engine/bridge/`, [EXTENSION-CAMEL.md](../../policy-engine/EXTENSION-CAMEL.md)). Both start the pipeline as their child through the same launcher and speak [PIPELINE-STDIO.md](../../PIPELINE-STDIO.md) to it (D49, D55, D81). `pipeline/serve.py` is the pipeline's side; everything below is what it does with each message, so any front end speaks the same protocol. Where a table says "wallet", read either front end; the extension doesn't yet mark pastes (`pasted: true`) or answer `choose`.

## 1. The one rule

Untrusted content (an attached file, a web page, pasted text) is **checked when it comes in** and **read by the Q-LLM only when the P-LLM's program asks for it**. The P-LLM never sees it: only a handle (`$doc1`, `$web1`, `$paste1`). A front end must keep that split: never put file text, page text, page addresses or long pastes into the typed text it sends.

## 2. Running it

```sh
uv sync --extra cpu                       # installs `pipeline` and CPU-only PyTorch into .venv (editable)
.venv/bin/python -I -m pipeline.serve     # from any directory; JSON lines on stdin/stdout, logs on stderr
```

At start the child makes itself non-dumpable (`prctl(PR_SET_DUMPABLE, 0)`), points fd 1 at stderr (only protocol lines reach stdout; children and libraries can't write into it) and fd 0 at `/dev/null`, and sets `PYTHONNOUSERSITE`, `PYTHONSAFEPATH`, `PYTHONDONTWRITEBYTECODE` and, when `TMPDIR` is set, `XDG_CACHE_HOME`/`XDG_CONFIG_HOME` under it, for every process it starts.

## 3. Messages and what they call

| Wallet sends | `serve.py` calls (Python, `pipeline.orchestrator`) | Answers |
|---|---|---|
| `hello{config, ready}` | `settings_from(config)`, `make_session(settings, RelayUI, engine=RelayEngine)`, `graph.build(session)` | `hello{documents, web}` |
| `turn{segments, hint}` | `graph.run_turn(graph, session, [Segment(kind, text)], hint=hint)` | `ui`/`query` lines, then `reply` or `error` |
| `attach{path, name}` | `session.attach(path, name)` (path must be inside `TMPDIR`) | `ui` lines, then `attached{handle, band}` or `error` |
| `safety{level}` | `session.set_level(level)` | `ok` |
| `config{config}` | new settings and gateway on the same session (memory, handles and vault kept) | `ok` |
| `ping{role, which}` | `gateway.ping(role, which)` (MVP03) | `pong` |
| `note{results}` | `session.notes` → the next turn's memory as `[engine answered: intent: code]` | nothing |

`hint` (an onboarding question the wallet wrote) is added to the P-LLM's CONTEXT block as `the wallet asked the user: …`, never as the user's words. Strict parsing: an unknown `type` or field, a missing field or a bad `id` is answered `error{code: "bad_message"}`; a line over 1 MiB or stdin EOF ends the child. While a `ui` question or a `query` waits, only its `answer`/`done` (and `ready`) is read; anything else is refused with `bad_message`.

## 4. What happens inside a turn before any model

1. Pastes: text the user already typed (this or an earlier message) and pastes ≤ 160 characters stay inline as typed text; longer pastes become `$pasteN` (PASTE.md).
2. Web addresses in the typed text, with or without `https://`, become `$webN` (WEB.md). The same address twice → one handle.
3. Each new `$pasteN` and `$webN` is checked in its own process. The first web page of a session makes sure Playwright's Chromium is installed.
4. The rest is masked (addresses → `<ADDR_n>`) and goes to the P-LLM.

## 5. The UI moments the wallet draws

The pipeline talks to the user only through the `UI` protocol (`pipeline/ui.py`); `RelayUI` turns each call into a `ui` line. `secret` is never called: passwords belong to the engine's prompts, which the wallet handles itself.

| Moment | `ui` line | Wallet shows |
|---|---|---|
| a model call starts | `say` "Understanding your request…" / "Running the plan…" | a progress line |
| a page is being read | `say` "Reading acme.org as $web1 …" (a look-alike host adds "(its real address is xn--…)") | a progress line |
| a paste is being checked | `say` "Checking the pasted text (12 lines) as $paste1 …" | a progress line |
| band report / ask / block | `show{title: "<Document \| Web page \| Pasted text> safety report", text}` | the text verbatim (it is code-written; it quotes the withheld lines) |
| band ask | `confirm{question: "This … shows signs of prompt injection or hidden text. … Still proceed …?", lines: []}` | yes / no → `answer` |
| a page can't be used | `say` "I couldn't read acme.org: <reason>. Nothing from it was used." | an error line; the turn goes on |
| values read from a source | `confirm{question, lines: ["payees[0] = 0x… (read from acme.org, line 8, verified)", …]}` | the lines, then yes / no |
| several records, one needed | `choose{question, options}` | a picker → index or `null` |
| the primary model failed (`on_fail: ask`) | `fallback{role, failed, error, fallback}` | once / always / never |

Bands (DOCUMENT-SAFETY.md): proceed (nothing shown), report (shown, used), ask (shown, yes keeps the rest, no drops it), block (shown, not used). Easy never asks. For a **paste** or a **document**, block or "no" stops the request; for a **web page** the request goes on without it.

## 6. Running the readers on their own

Each reader is a child process with one JSON line in and out:

```sh
echo '{"path": "/abs/invoice.pdf", "level": "medium"}' | .venv/bin/python -I -m pipeline.readers.document
echo '{"url": "https://acme.org/payouts", "level": "medium"}' | .venv/bin/python -I -m pipeline.readers.web
echo '{"text": "…", "level": "medium", "handle": "$paste1"}' | .venv/bin/python -I -m pipeline.readers.paste
```

`{"ok": true, …}` is the prepared JSON (`kind`, `file`, `host`, `url`, `band`, `signals`, `report_text`, `read`, `suspects`, `homoglyphs`); `{"ok": false, "code", "message", "memory"}` is a refusal whose `message` may be shown and whose `memory` is the only text that may go back into the conversation.

## 7. Checklist for a front end

1. Detect pastes (bracketed paste in a terminal, paste events in a browser) and send `paste` segments, not one string.
2. Don't parse URLs yourself: send the text; the pipeline finds them.
3. Copy attached files into the session dir (`TMPDIR`) and send `attach` with the copy's path and the original name; keep `handle → file` from `attached` and add the bytes to the requests `reply.attach` names.
4. Draw every `ui` line; show `show` text verbatim; answer every `confirm`, `choose` and `fallback`.
5. Install once: `uv sync --extra cpu` (or `uv sync --extra cuda` for CUDA PyTorch), `uv run python -m pipeline.injection.download` (classifier model), Tesseract; `hello` says whether documents and web pages can be checked.
6. Tests to copy: `pipeline/tests/serve/test_serve.py` drives the protocol with `tests/fixtures/fake_wallet.py`; `pipeline/tests/flows/test_web_and_paste.py` drives every UI moment with `ScriptedUI`.
