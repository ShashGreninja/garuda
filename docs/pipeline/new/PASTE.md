# Pasted text

Branch `f010104_web_copy_pipeline_integration`, 2026-11-15. The terminal paste reader and the table detection come from branch `f0101_web_extract_and_detect_cpy_paste` (`ingest/paste.py`), copied into `pipeline/readers/paste/`. Decisions D41, D45.

## Telling pasted from typed text

The `wallet` TUI switches on bracketed paste (crossterm `EnableBracketedPaste`) and sends each paste as a `paste` segment of the `turn` ([PIPELINE-STDIO](../../PIPELINE-STDIO.md) section 3); what was typed goes as `typed` segments. Terminals that support it (xterm, GNOME Terminal, iTerm2, kitty, Alacritty, Windows Terminal, tmux, VS Code) wrap every paste in `ESC[200~ … ESC[201~`.

`readers/paste/terminal.py` keeps `Segment` and `parse_markers` (the markers in a string → segments, used by tests). Its `read_prompt` (bracketed paste plus burst timing, `[Pasted text #1 +5 lines]`) was the removed CLI's reader (D55) and has no caller now. Nothing is written to disk.

## Routing (`orchestrator/intake.py`)

| Paste | Becomes | Classified |
|---|---|---|
| text already typed in this message, or in an earlier message of this conversation (whitespace and case ignored) | typed text | no |
| ≤ 160 characters (`PASTE_INLINE_MAX`) | typed text, inline (a pasted address or amount still works; it is masked like typed text) | no |
| > 160 characters | `$pasteN`; the message gets `[$paste1: pasted text, 12 lines]` | yes |

Every paste is secret-scanned first (`E_SENSITIVE_INPUT`, as for typed text). Web addresses inside a `$pasteN` are never fetched; inside an inline paste they count as typed.

## Lines and the decision (`readers/paste/prepare.py`)

In its own process (`python -m pipeline.readers.paste`, `{"text", "handle"}` on stdin; it returns the lines, D105):

| Line | Tag |
|---|---|
| a line of the paste | `verified` (plain text, as a `.txt` attachment) |
| a line with invisible characters (zero-width, bidi controls, tag characters) | `white_text`, hidden part made readable (tag characters decoded), as for `.txt` |
| a table paste (TSV from a spreadsheet, CSV, Markdown table, columns aligned with spaces) | Markdown rows with a header and `| --- |` |

Then, in the session (`finish_paste`, D105): the web model's worker scores the lines (look-alike letters folded, as the model was trained), and `prepare_message` (the document path) runs with that verdict: `decide` with the session's level, sanitise, secret scan. `Session` shows "Pasted text safety report", asks on `ask`, and stops the message on `block` or "no" (unlike a web page, the user pasted it on purpose for this request). The P-LLM reads it with `parse_document("$paste1")`; the gate says "read from pasted text $paste1, line 3". Meta 105 keeps the placeholder: pasted text never appears there (PIPELINE-OUTPUT).
