# Web input: placeholder

Not built. Web input is out of scope for this branch, as agreed.

## What exists

| Where | What |
|---|---|
| `pipeline/readers/web/__init__.py` | `AVAILABLE = False`; `fetch_web()` raises `E_WEB_UNSUPPORTED` |
| `catalog/spec.py` | `TOOLS["fetch_web"]` with `available=False`; the P-LLM prompt says it can't be used |
| `interpreter/runtime.py` | a call to `fetch_web` stops the program with `E_WEB_UNSUPPORTED` |
| `core/errors.py` | `E_WEB_UNSUPPORTED`: "Reading web pages isn't supported yet. Paste the details or attach the document instead." |
| tests | `test_web_is_a_placeholder`, `flows::test_web_request_is_refused_by_the_interpreter`, `catalog::test_catalog_render_lists_every_intent_and_hides_web` |

## Plan for when it is built

1. A URL the user typed becomes a handle (`$web1`) at ingest, like a document; the P-LLM sees only the handle.
2. `fetch_web("$web1")` in the interpreter fetches and renders the page (start from `ingest/web.py`, `web_render.py`, `html_clean.py` on `f0101_web_extract_and_detect_cpy_paste`), turns it into lines with the same OCR-message shape (`core/doc_contract.py`), runs `injection/detect.py` and returns a `DocRef` of verified lines.
3. The Q-LLM reads it with a P-LLM schema, exactly as for documents; values are `untrusted`; meta `603` carries the host.
4. Set `available=True`, add the handle to `PlannerContext.documents`, add tests mirroring the document ones.
