# Building a front end on the pipeline: documents, web pages, pastes

For whoever builds the face of the system (the WinSol extension in `extension/`, a web UI, a mobile app). The CLI (`pipeline/__main__.py`) is the reference implementation; everything below is what it does, so a front end can reuse it or reproduce it.

## 1. The one rule

Untrusted content (an attached file, a web page, pasted text) is **checked when it comes in** and **read by the Q-LLM only when the P-LLM's program asks for it**. The P-LLM never sees it: only a handle (`$doc1`, `$web1`, `$paste1`). A front end must keep that split: never put file text, page text, page addresses or long pastes into the message text it sends.

## 2. Entry points

| Need | Call (Python, `pipeline.orchestrator`) | Notes |
|---|---|---|
| a session | `session.make_session(settings, ui, engine=...)` | one per conversation; holds the vault, handles, level |
| a turn | `graph.run_turn(graph, session, raw)` with `graph = graph.build(session)` | `raw` is a string (all typed) or a list of `Segment` |
| attach a file | `session.attach(path) -> "$docN"` | raises `PipelineError` when blocked or declined |
| safety level | `session.set_level("easy" \| "medium" \| "hard")` | applies to content arriving from then on |
| commands typed by the user | `commands.handle(session, text)` | `attach …`, `safety …`; only for typed text |

`Segment` is `pipeline.readers.paste.terminal.Segment(kind, text, how)`: `kind` is `"typed"` or `"paste"`, `how` is free text (`"frontend"`). Example: the user typed "pay everyone in ", pasted a table, typed " 0.01 each":

```python
run_turn(graph, session, [Segment("typed", "pay everyone in "), Segment("paste", table, "frontend"),
                          Segment("typed", " 0.01 each")])
```

A front end that can only send one string can wrap pastes in the bracketed-paste markers `\x1b[200~ … \x1b[201~` and call `parse_markers(text)`.

## 3. What happens inside `run_turn` before any model

1. Pastes: text the user already typed (this or an earlier message) and pastes ≤ 160 characters stay inline as typed text; longer pastes become `$pasteN` (PASTE.md).
2. Web addresses in the typed text, with or without `https://`, become `$webN` (WEB.md). The same address twice → one handle.
3. Each new `$pasteN` and `$webN` is checked in its own process. The first web page of a session makes sure Playwright's Chromium is installed (downloads ~100 MB once).
4. The rest is masked (addresses → `<ADDR_n>`) and goes to the P-LLM.

## 4. The UI moments a front end must provide

The pipeline talks to the user only through the `UI` protocol (`pipeline/ui.py`: `say`, `show`, `confirm`, `choose`, `secret`). `TerminalUI` is the CLI's; `ScriptedUI` is the tests'. A front end implements the same five methods.

| Moment | Call | Front end shows |
|---|---|---|
| a page is being read | `say("Reading acme.org as $web1 …")` (a look-alike host adds "(its real address is xn--…)") | a progress line |
| a paste is being checked | `say("Checking the pasted text (12 lines) as $paste1 …")` | a progress line |
| first page: browser download | `say("Downloading the browser used to check web pages …")` | a progress line |
| band report / ask / block | `show("<Document \| Web page \| Pasted text> safety report", report_text)` | the report text as is (it is code-written; it quotes the withheld lines) |
| band ask | `confirm("This <document \| web page \| pasted text> shows signs of prompt injection or hidden text. … Still proceed …?", [])` | yes / no |
| a page can't be used | `say("I couldn't read acme.org: <reason>. Nothing from it was used.")` or the blocked message | an error line; the conversation goes on |
| values read from a source | `confirm(question, ["payees[0] = 0x… (read from acme.org, line 8, verified)", …])` | the lines, then yes / no |
| several records, one needed | `choose(question, options)` | a picker |
| engine prompts (password, approval card) | `secret`, `confirm` from `engine/client.py` | as the engine asks |

Bands (DOCUMENT-SAFETY.md): proceed (nothing shown), report (shown, used), ask (shown, yes keeps the rest, no drops it), block (shown, not used). Easy never asks. For a **paste** or a **document**, block or "no" stops the request; for a **web page** the request goes on without it (the user may only have mentioned the site).

## 5. Data a front end can read

- `session.documents[handle]`: the prepared JSON (`kind`: `document` / `web` / `paste`, `file` (name or host), `host`, `url`, `band`, `signals` (N, Ic, WT, I, r, U, T, u, M, W, R, S), `report_text`, `read` (the readable lines with numbers and tags), `suspects`, `homoglyphs`). Never send it to a model.
- `session.unusable[handle]`: `{code, name, detail}` for web pages that couldn't be used.
- `session.doc_types()`: exactly what the P-LLM is told about each handle.

## 6. Running the readers on their own

Each reader is a child process with one JSON line in and out, so a front end in another language can call it directly:

```sh
echo '{"path": "/abs/invoice.pdf", "level": "medium"}' | uv run python -m pipeline.readers.document
echo '{"url": "https://acme.org/payouts", "level": "medium"}' | uv run python -m pipeline.readers.web
echo '{"text": "…", "level": "medium", "handle": "$paste1"}' | uv run python -m pipeline.readers.paste
```

`{"ok": true, …}` is the prepared JSON above; `{"ok": false, "code", "message", "memory"}` is a refusal whose `message` may be shown and whose `memory` is the only text that may go back into the conversation.

## 7. Reproducing the CLI behaviour (checklist)

1. Detect pastes (paste events in a browser, bracketed paste in a terminal) and send segments, not one string.
2. Don't parse URLs yourself: send the text; the pipeline finds them.
3. Implement the five `UI` methods; show `report_text` verbatim; ask exactly the questions the pipeline asks.
4. Install once: `uv sync`, `uv run python -m pipeline.injection.download` (classifier model), Tesseract; Chromium downloads itself on first use (Linux may need `sudo $(uv run which python) -m playwright install-deps chromium`).
5. Tests to copy: `pipeline/tests/flows/test_web_and_paste.py` drives every moment above with `ScriptedUI`.

The extension's own protocol (`docs/extension/PROTOCOL.md`: `chat.send`, `chat.url`, `chat.attach`) is not wired to this yet (ISSUES I37).
