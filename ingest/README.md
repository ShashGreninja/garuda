# ingest: untrusted input → Markdown for the Q-LLM

Stage 0 of the pipeline. Two jobs:

1. **Extract** a table file or web page into one readable Markdown file (tables as
   Markdown tables, in reading order).
2. **Split the prompt**: what the user *typed* goes to the P-LLM; anything they
   *pasted* above a size limit is converted to a `.md`/`.txt` file meant as Q-LLM
   input, and the P-LLM only sees a placeholder handle (`$paste1`).

No LLM runs here: this stage only produces the files.

**Two outputs, kept apart:**

| | for | contains |
|---|---|---|
| `to_markdown()` / `--format md` | the **Q-LLM** | only extracted content: visible text and tables, text read from images. No hidden text, no page metadata (`--include-metadata` adds it), and nothing about how the input was checked. |
| `to_report()` / `--format report` | **you** | page metadata (`<meta>`, JSON-LD, link targets, tooltips, PDF annotations), what was removed and why (with the hidden text), EIP-55 address checks, what was read by OCR, render-and-OCR result and attack signal, normalisation counts, homoglyph flags, notes |

Paste files hold only the pasted content; the routing details (handle, line count,
sha256, how the paste was detected) are in the JSON that `python -m ingest prompt` prints.

| Input | What is extracted |
|---|---|
| `https://` URL | main content first, then the rest of the page; headings, lists, tables, code; images (OCR); metadata (`<meta>`, OpenGraph, JSON-LD, link targets, `title`/`aria-label`) |
| `.html` file | same, images resolved inside the file's folder only |
| `.pdf` | per page: text and tables in reading order (pdfplumber); **OCR fallback** for scanned or garbled pages and tables; embedded images (OCR) |
| `.csv` / `.tsv` | the table |
| `.png .jpg .webp …` | OCR text, rows rebuilt into a table |
| pasted text | TSV (spreadsheet copy), CSV, Markdown tables, space-aligned columns, HTML, or plain text |

## Web fetching and parsing

* **Fetch:** HTTPS only, GET only, port 443, the domain pinned to the URL the user
  typed (redirects off that host are refused), at most 3 redirects, 2 MB / 10 s caps,
  no compression, proxies ignored, and private / loopback / link-local / CGNAT
  targets refused (SSRF), including IPv4-mapped IPv6.
* **Parse:** `<script>`, `<style>`, comments, `hidden`, `aria-hidden`, `display:none` /
  `visibility:hidden` / zero-size / off-screen inline styles and common hiding classes
  (`d-none`, `sr-only` …) are removed and only counted. Best effort: CSS in
  stylesheets is not evaluated (no browser).

## Text normalisation (every input, and the prompt)

* **NFKC**: full-width `０ｘ…` → `0x…`, ligatures `ﬁ` → `fi`, `№` → `No`. A superscript
  after a digit becomes an exponent first (`10³` → `10^3`, not `103`).
* **Stripped**: every Cf character (zero-width space/joiners, bidi controls, soft
  hyphen, the U+E0000–E007F tag block), variation selectors, emoji / pictographs /
  dingbats / flags / skin tones / keycaps, private-use icon-font glyphs, controls.
  Kept: `₹ € ± × ÷ → ©` and all combining marks (Mn), so Devanagari is untouched;
  ZWJ/ZWNJ are kept *between two Devanagari letters* (they pick a conjunct vs a
  half form there).
* **Homoglyphs** (`Pаyroll` with a Cyrillic `а`): flagged, never rewritten.
* Counts are in the Markdown under *Text normalisation*.

## Hidden content

**PDF** (PyMuPDF, before pdfplumber reads the page; matching characters are then
skipped). From `page.get_text("dict")` (unclipped), `get_texttrace()` and a render:

| check | how |
|---|---|
| white / background-coloured / covered text | the span's area of `page.get_pixmap()` has no contrast (< 40 grey levels): covers every colour trick and shapes or images drawn over text |
| tiny text | font < 4 pt |
| off-page | less than half the span inside the page rectangle |
| invisible text | render mode 3, alpha / opacity 0 |
| hidden layers (OCGs) | spans that only appear with every layer switched on |
| annotations | hidden / no-view ones removed; visible notes and link targets kept as metadata |
| attachments, JavaScript | reported, never extracted or run |

**Websites / HTML** are rendered in headless Chrome (JS blocked by a CSP, no network,
throwaway profile, Chrome sandbox on) and the screenshot is OCR'd. Lines that are not
in the render (text hidden by a stylesheet rule the HTML parser cannot evaluate) are
removed from the Q-LLM input and listed in the report.

**Render-and-OCR diff** (both). Each text line is aligned with the OCR text as a
*sequence* (runs of 2+ words in order, fuzzy per word), so an injected line that
reuses visible words like "pay", "ETH" still counts as unseen. Lines ≥ 75 % unseen
are removed from the Q-LLM input (and listed in the report). **Attack signal** = more than 25 % of the words unseen, or any unseen line
carrying an address or an ETH/gwei amount. For PDFs the *final* output text is
diffed too, so anything the checks above miss still shows up.

The Q-LLM Markdown never mentions hidden content; `--format report` shows where it
was, why it was removed, and its text.

Measured on the samples: `samples/hidden_text.pdf` (7 tricks) → all 7 removed, 0
words left unseen after removal, signal yes; its page-2 searchable scan (invisible
OCR layer over an image) kept. `samples/payout_site` → the two CSS-hidden decoys
flagged, no false positives. Clean samples: 0 unseen words.

### Where this can go wrong

* **OCR misses look like hidden text** (false positives), and such lines are removed
  from the Q-LLM input, so a real line can go missing (it is listed in the report):
  very small or decorative
  fonts, struck-through text, text in images, light-on-coloured buttons (the
  screenshot is OCR'd in both polarities, which fixes light-on-dark bars), and
  rotated or vertical text. Hex addresses are excluded from the diff for this reason.
* **Visible but not in the screenshot**: collapsed menus, `<details>`, tabs, carousels
  and hover/dropdown content are invisible until clicked, so they are reported
  (correctly invisible, but usually harmless). Pages taller than 16,000 px are cut
  (the rest counts as unseen, with a note).
* **The render differs from the user's browser**: JS is off (JS-built pages render
  empty or differently), the network is off (external stylesheets and web fonts do
  not load, so text hidden *only* by an external stylesheet is not caught, and
  layouts can shift), fixed viewport 1280 px (responsive rules for mobile differ).
* **Contrast check (PDF)**: text over a busy image region has contrast even when
  its own colour matches the background; very light but readable text (e.g. pale
  yellow) can be flagged; text drawn twice (bold simulation) is fine.
* **Searchable scans**: an invisible OCR layer is kept only if Tesseract sees the
  same words; a poor scan can make a legitimate layer look hidden (it is then
  removed, and the page image is still OCR'd).
* **Coordinates**: hidden spans are removed by position; on rotated or cropped
  pages they are only reported, not removed.
* **Normalisation**: NFKC changes meaning in rare cases (`½` → `1⁄2`, `™` → `TM`,
  Devanagari nukta letters are decomposed). Stripping emoji also strips symbols a
  document may use as data (✓/✗ in a status column; ★ ratings). Homoglyph flagging
  needs mixed scripts in one word: an all-Cyrillic look-alike word (`раураl`) is not
  flagged, and Hinglish words that mix scripts can be.
* **Cost**: OCR of every page and a browser render add seconds per document
  (~5 s for the samples); `--no-hidden-check` turns them off. PDFs are diffed for
  the first 20 pages only.

## PDF: when OCR is used

pdfplumber reads the text layer and tables. A page is rendered at 300 dpi and read
with Tesseract instead when its text layer is missing (a scan) or garbled (`(cid:NN)`
glyphs, U+FFFD, private-use / control characters, mostly symbols). A table whose
cells are garbled is re-read from its own region. `--force-ocr` OCRs every page.

OCR preprocessing for unclear text: background flattening (grey or uneven paper →
white), grid-line removal, and a second enhanced pass (denoise + adaptive threshold)
when confidence is below 85. Address-shaped words are re-read with a hex-only
character set; a reading that passes the EIP-55 checksum wins.

Measured on a 4-row employee table, scanned into a PDF at increasing degradation
(clean → grey ink on grey paper with noise and blur): names 4/4 and the table found
in every case. Addresses exactly right: 1–3 of 4. **No misread address passed the
checksum.** Every OCR'd address is listed with its EIP-55 status at the top of the
file and must be confirmed by the user.

## Paste detection

`python -m ingest prompt` reads the prompt from the terminal and tells typed text from
pasted text:

1. **Bracketed paste** (switched on with `ESC[?2004h`): supported by xterm, GNOME
   Terminal, iTerm2, kitty, Alacritty, Windows Terminal, tmux, VS Code. The terminal
   wraps each paste in `ESC[200~ … ESC[201~`.
2. **Burst timing** fallback: keystrokes arrive one or two bytes per read; a single
   read with a newline plus more text, or ≥ 24 characters, is a paste.
3. A **frontend** (web UI) that sees paste events can send the same markers, or call
   `ingest.route([Segment("typed", …), Segment("paste", …, "frontend")])`.

A paste of ≥ `--paste-lines` lines (default 5) or > `--paste-chars` characters
(default 400) is written to `--out-dir` (default `pastes/`) as `.md` (or `.txt` with
`--paste-format txt`) and replaced in the prompt by `[$paste1: pasted table, 5 lines]`.
Shorter pastes stay inline and are still reported. Backspace right after a paste
removes the whole paste.

```text
> pay everyone below 0.01 ETH [Pasted text #1 +5 lines] except interns
{
  "p_llm_prompt": "pay everyone below 0.01 ETH [$paste1: pasted table, 5 lines] except interns",
  "typed_only": "pay everyone below 0.01 ETH  except interns",
  "pastes": [{"handle": "$paste1", "lines": 5, "detected_by": "bracketed-paste",
              "diverted": true, "file": "pastes/paste_…_1.md", "detected_format": "table/tsv", …}],
  "q_llm_files": ["pastes/paste_…_1.md"]
}
```

## Setup (Ubuntu 24.04)

```bash
sudo apt install tesseract-ocr tesseract-ocr-hin       # or: brew install tesseract + hin.traineddata
# Chrome or Chromium on PATH for the website render check (optional: skipped if absent)
uv venv --python 3.12 .venv
uv pip install --python .venv/bin/python -r requirements.txt
```

## Use

```bash
python -m ingest samples/employees_rich.html                 # Q-LLM input (content only) to stdout
python -m ingest samples/hidden_text.pdf --format report     # what was removed and why, for you
python -m ingest https://example.org/page -o page.md         # ... or to a file (.md / .txt)
python -m ingest scan.pdf --force-ocr                        # OCR every page
python -m ingest samples/employees.pdf --format json         # everything, as JSON
python -m ingest samples/employees.pdf --format summary      # what was found
python -m ingest prompt --paste-lines 3                      # read a prompt with paste detection
python -m ingest samples/hidden_text.pdf --format summary   # hidden-content findings, with their text
python -m ingest page.html --no-hidden-check                 # skip render + OCR diff (faster)
python -m pytest -q                                          # 95 tests
```

## Known limits

* The HTML parser does not evaluate CSS from `<style>` blocks; text hidden that way is
  caught by the render check instead (needs Chrome; without it, it stays in the output).
* Off-site images are listed but not fetched unless `--allow-offsite-images`.
* DNS rebinding between the IP check and the connection is not closed (see `web.py`).
* Paste detection on a terminal without bracketed paste relies on timing; a paste
  under 24 characters on one line looks like typing there.
* Piped (non-TTY) input has no timing; only markers in the text mark pastes.
