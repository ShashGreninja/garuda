# Pasted text

Branch `f010104_web_copy_pipeline_integration`, 2026-11-15. The terminal paste reader and the table detection come from branch `f0101_web_extract_and_detect_cpy_paste` (`ingest/paste.py`), copied into `pipeline/readers/paste/`. Decisions D41, D45.

## Telling pasted from typed text (`readers/paste/terminal.py`)

The CLI reads the prompt with `read_prompt("you> ")` when stdin is a terminal (piped input keeps `input()` and has no paste detection).

1. **Bracketed paste**: the reader switches it on (`ESC[?2004h`); xterm, GNOME Terminal, iTerm2, kitty, Alacritty, Windows Terminal, tmux and VS Code wrap every paste in `ESC[200~ … ESC[201~`.
2. **Burst timing** where that isn't supported: one read holding a newline plus more text, or 24+ characters, is a paste.
3. A frontend passes the markers in the text (`parse_markers`) or builds `Segment("paste", text, "frontend")` itself (FRONTEND-INTEGRATION.md).

The prompt shows `[Pasted text #1 +5 lines]`; Backspace right after a paste removes it; Enter submits; a line ending in `\` continues. Nothing is written to disk (the source branch wrote `pastes/*.md`).

## Routing (`orchestrator/intake.py`)

| Paste | Becomes | Classified |
|---|---|---|
| text already typed in this message, or in an earlier message of this conversation (whitespace and case ignored) | typed text | no |
| ≤ 160 characters (`PASTE_INLINE_MAX`) | typed text, inline (a pasted address or amount still works; it is masked like typed text) | no |
| > 160 characters | `$pasteN`; the message gets `[$paste1: pasted text, 12 lines]` | yes |

Every paste is secret-scanned first (`E_SENSITIVE_INPUT`, as for typed text). Web addresses inside a `$pasteN` are never fetched; inside an inline paste they count as typed.

## Lines and the decision (`readers/paste/prepare.py`)

In its own process (`python -m pipeline.readers.paste`, `{"text", "level", "handle"}` on stdin):

| Line | Tag |
|---|---|
| a line of the paste | `verified` (plain text, as a `.txt` attachment) |
| a line with invisible characters (zero-width, bidi controls, tag characters) | `white_text`, hidden part made readable (tag characters decoded), as for `.txt` |
| a table paste (TSV from a spreadsheet, CSV, Markdown table, columns aligned with spaces) | Markdown rows with a header and `| --- |` |

Then `prepare_message` (the document path): classifier, `decide` with the session's level, sanitise, secret scan. `Session` shows "Pasted text safety report", asks on `ask`, and stops the message on `block` or "no" (unlike a web page, the user pasted it on purpose for this request). The P-LLM reads it with `parse_document("$paste1")`; the gate says "read from pasted text $paste1, line 3". Meta 105 keeps the placeholder: pasted text never appears there (PIPELINE-OUTPUT).
