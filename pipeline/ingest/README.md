# pipeline/ingest/

Untrusted input (file, URL, paste) → `Document` of **visible** lines + security findings. No model runs here.

| File | What it does |
|---|---|
| `__init__.py` | `load_path`, `load_bytes`, `load_url`: size and magic-byte checks, routing by type, hidden-content findings (hidden payment data or instructions → **critical**, the document is blocked), OCR cross-check and look-alike repair, Unicode/homoglyph/injection/secret scans of every line |
| `worker.py` | runs as an **isolated subprocess** (`python -I`, empty env, temp dir, timeout; seccomp + rlimits on Linux). PDF: per-span visibility (tiny, off-page, invisible, no contrast, switched-off layer), annotations, JavaScript/attachments, OCR of scanned pages and of pages that carry addresses. XLSX: hidden sheets/rows/columns, white or `;;;` cells. DOCX: hidden (vanish), white or tiny runs. |
| `html.py` | stdlib HTML → visible lines (table rows as `a \| b \| c`); removes and reports script/style, `hidden`, `aria-hidden`, hiding inline styles and classes, comments |
| `render.py` | renders HTML in a locked-down headless Chrome/Edge (no JS, no network), OCRs it, and drops lines nobody can see (stylesheet-hidden text). Optional: skipped with a note if no browser is found or `RENDER_CHECK=0`. |
| `web.py` | https fetch for a URL the user typed: public IPs only, connection pinned to the checked IP, same-host redirects (max 3), size and time caps |
| `paste.py` | typed vs pasted text in a Linux/macOS terminal (bracketed paste, burst timing); pasted blocks become untrusted attachments |
| `document.py` | data types: `Document`, `Line`, `DocFinding` |

Sources: hidden-span checks, render diff, OCR repair and paste detection are adapted from branch
`f0101_web_extract_and_detect_cpy_paste`; XLSX/DOCX support follows the idea on `f0101_ocr`; magic bytes
come from `cli_input`.
