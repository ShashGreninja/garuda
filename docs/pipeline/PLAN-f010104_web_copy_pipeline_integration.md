# Plan: f010104_web_copy_pipeline_integration

Branch from `f0101_pipeline_policy_engine`, owner Adarsh_Jha, 2026-11-15. Brings web extraction and paste detection from `f0101_web_extract_and_detect_cpy_paste` into the pipeline, through the same prompt-injection check and risk score as documents.

## Scope (agreed with the user, 2026-11-15)

| Item | Status |
|---|---|
| Copy, don't merge, the web-extract branch (D42) | done |
| Web addresses with or without https:// → `$webN`, fetched and checked when the message is sent (D44) | done |
| Browser check in Playwright's pinned Chromium, downloaded automatically (D43) | done |
| Hidden page text = `white_text`, exactly the document rules; hidden repeats of visible lines dropped (D41) | done |
| Link targets with payment data kept, line `unverified` (D47) | done |
| Look-alike letters flagged and folded for the classifier, web only, not in S (D47, I35) | done |
| Pastes > 160 characters → `$pasteN`, checked; own text isn't a paste (D45) | done |
| Q-LLM chunking and merging fixes F1-F4 (D46) | done |
| CLI only; extension not touched; FRONTEND-INTEGRATION.md for front-end builders | done |
| ISSUES rows for mentioned-site fetching (I33), homoglyphs in the formula and documents (I35) | done |
| Hidden menus, dialogs and short labels withheld but not counted (`hidden_ui`, D48) | done |
| No commits (the user's instruction) | — |

## Interfaces changed

- `Session.ingest(raw: str | list[Segment])`; `Session.documents` holds `$docN`, `$webN`, `$pasteN`; `Session.unusable`, `Session.sources`.
- Job JSON: `unusable` added. Interpreter result `docs[h]`: `kind`, `host` added.
- `GateInput.sources` (meta 105 shows typed web addresses); meta 603 set for web pages; 404 only for files.
- `fetch_web("$webN")` available; `E_WEB_UNSUPPORTED` replaced by `E_WEB_UNAVAILABLE`.
- `decide.report_text(d, name, label="Document")`; `prepare.prepare_message`, `prepare.run_reader`.
- No change to `policy-engine/` or the PIPELINE-OUTPUT contract (603 was already assigned).

## Open (ISSUES)

I33 mentioned sites fetched; I34 real sites block on medium/hard; I35 homoglyphs in S and documents; I36 403 from some sites; I37 extension wiring; I38 unused `langchain-text-splitters`; I39 classifier flags ordinary web text; I40 hidden content variants outside menus.
