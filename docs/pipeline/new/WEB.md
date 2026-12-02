# Web pages

Branch `f010104_web_copy_pipeline_integration` (from `f0101_pipeline_policy_engine`), 2026-11-15. The fetcher, the HTML-to-Markdown builder and the normaliser come from branch `f0101_web_extract_and_detect_cpy_paste` (`ingest/`), copied into `pipeline/readers/web/` and changed as described here. Decisions D41-D46. Replaces WEB-PLACEHOLDER.md.

## Where it runs

```
you> pay what acme.org/payouts asks
Session.ingest (before any model)
  ├─ orchestrator/intake.py   web addresses -> $webN (P-LLM sees "pay what $web1 asks")
  └─ for each new $webN, in its own process (python -m pipeline.readers.web, web_lines):
        1. readers/web/fetch.py     safe_fetch(url)                 HTTPS, public IPs, same site, caps
        2. readers/web/browser.py   render(page)                     Chromium, page JS off: what is hidden
        3. readers/web/page.py      page_lines(...)                  tagged lines (DocMessage) + folded copy
  └─ in the session (finish_web, D106):
        4. injection/web_worker.py  the web model's verdict          its own model, kept loaded in one worker
        5. readers/document/decide.py  decide(...)                   same formula, same safety level
        6. sanitise + secret scan   -> prepared JSON (kind "web", host, url)
     Session shows the report / asks / blocks, exactly as for an attached document
P-LLM: page = fetch_web("$web1"); rows = qllm_extract(page, "<schema>")
interpreter: fetch_web returns the DocRef of the readable lines; the Q-LLM reads them in chunks
gate: "payees[0] = 0x… (read from acme.org, line 8, verified)"; meta 603 = acme.org
```

**The web model (D95, D104-D106):** web pages and pastes are always scored by their own model (mine1: int8 ONNX, a per-line head and a chunk head, about 384-token chunks), never by the document classifier. The reader child stops after step 3 and returns the lines as plain JSON; the session sends the folded lines to the web model's worker (`injection/web_worker.py`, one long-lived child), gets a verdict back and runs steps 5-6 itself (`finish_web`), with the model's calibrated `m_cutoff`. A worker that fails, times out or answers badly blocks the page (the handle is unusable). Install once: `uv run python -m pipeline.injection.web_download` (pinned revision and SHA-256; the repository is private, so it takes a Hugging Face token from `$HF_TOKEN_WEB` (else `$HF_TOKEN`) or asks for one, D108); without it every page is blocked with that command in the message.

A page that can't be fetched, can't be checked, is blocked or is declined does **not** stop the message: its handle is marked unusable (`Session.unusable`), the P-LLM sees `$web1 (web page, could not be read)`, and a program that calls `fetch_web("$web1")` stops with the reason (D44).

## Finding addresses in a message (`urls.py`)

| Counts | Doesn't count |
|---|---|
| `https://…`, `http://…` (upgraded to https) | e-mail addresses (`a@acme.org`) |
| `www.…` | ENS names (`vinay.eth`: not a public suffix) |
| bare `name.tld[/path]` with a real public suffix (tldextract's bundled list, no network), TLD in lower case | numbers and amounts (`0.01`, `1.5eth`), versions (`v1.2.3`) |
| `[label](https://…)` Markdown links | masked tokens (`<ADDR_1>`), IP addresses, `localhost` |
| | file names whose ending is a country code (`notes.md`, `report.zip`, `main.py`) unless written with https://, www. or a path |
| | "him.It is…" (an upper-case TLD in bare text is a sentence) |

Normalised: lower-case host, trailing dot and fragment dropped, trailing punctuation and unbalanced brackets stripped, IDNA. A host with non-ASCII letters (`раypal.com`) is shown as `раypal.com (its real address is xn--…)` in the "Reading …" line. The same address twice in a conversation gets one handle and is fetched once. Addresses inside a long paste are never fetched.

## Fetch rules (`fetch.py`)

HTTPS only, GET only, port 443, no user:password, IP-address hosts refused, every resolved address public (loopback, private, link-local incl. 169.254.169.254, CGNAT, multicast, reserved, IPv4-mapped IPv6), at most 3 redirects, each re-checked and **within the same registrable domain** (`acme.org` ↔ `www.acme.org`; `user1.github.io` and `user2.github.io` are different sites), 2 MB, 10 s for the whole fetch, no compression, proxy variables ignored, content type `text/html` or `application/xhtml+xml`. Errors name the host and the reason, never page text.

Each hop connects to a validated address, with the original hostname used for TLS verification and the Host header. Connections are not reused across hops. Responses declaring compression are refused before the body is read.

## The browser check (`browser.py`)

Playwright's own pinned headless Chromium (`playwright install chromium --only-shell`, ~100 MB). `Session` calls `ensure_installed()` the first time a message names a site: a no-op under a second when it is installed, otherwise it says "Downloading the browser used to check web pages …" and downloads it once. If Chromium can't start (missing system libraries on a bare Linux), the page is not read and the message says to run `sudo <python> -m playwright install-deps chromium` once.

1. The fetched HTML is served to Chromium from memory. **JavaScript is off for the page.** The page's stylesheets (≤ 30) and images (≤ 40) are loaded only through `safe_fetch` (same rules, 1 MB CSS / 5 MB image caps); scripts, fonts, frames, XHR and media are refused. Navigation to any other URL is refused.
2. Our check runs in the page (Playwright evaluates it with page JS off; measured in the spike: the page's own `<script>` did not run). For each text node:

| Hidden when | Reason in the report |
|---|---|
| no layout box (`display:none`, closed `<details>`, `hidden`) | not displayed |
| `visibility: hidden/collapse` | visibility hidden |
| cumulative opacity < 0.1 | transparent |
| font size < 4 px | tiny text |
| text colour alpha < 0.1 | transparent text |
| every box outside the page | off the page |
| every box under 2 px | tiny box |
| an `overflow`/`clip` box, its own element or an ancestor, cuts it away (screen-reader-only text, collapsed menus; the own element since D107, so a plain `sr-only` span counts) | clipped away |
| WCAG contrast with the background colour under it < 1.25 (skipped over background images) | same colour as the background |
| an opaque element (or image) is on top of every box | covered by another element |

   Hidden text is wrapped in private-use markers (the page's own copies are stripped first): U+E005/U+E006 when it is hidden by no layout box, visibility, clipping or a tiny box **and** sits inside page furniture (`nav`, `menu`, `dialog`, `details`, `[popover]`, `role=navigation|menu|menubar|menuitem|dialog|alertdialog|tooltip|listbox|tabpanel`, or an element named by `aria-controls`, `popovertarget`, `data-bs-target`, `data-target`); also U+E005/U+E006 for **screen-reader labels** (D107): text clipped away or in a tiny box whose element or one of its 2 parents is the `sr-only` / visually-hidden box (absolute or fixed, ≤ 2 × 2 px, overflow hidden) and that is a known accessibility phrase ("opens in a new tab", "external link", "skip to content", "current page", "required", "close menu", …) or at most 3 words with no digit, address or ENS name (reported as "screen-reader label"); U+E000/U+E001 otherwise, so longer screen-reader text still counts. `aria-hidden` text that is drawn on screen is visible: the rule is what a person sees.
3. Visible images of 24 px or more are numbered; their bytes (or `data:` URI) go to OCR.
4. The marked DOM is serialised for `page.py`. Pages taller than 16,000 px: text below is checked against a viewport that ends there (a note is added).

## Lines (`page.py`)

The source branch's Markdown builder: headings `#`, paragraphs, lists, definition lists (`- **term:** definition`), tables one row per line (`| a | b |`, header, `| --- |`; rowspan text repeated, colspan slots empty), `<pre>` as lines; main region (`main`, `article`, `#content` …) first, then the rest; repeated blocks once.

| Line | Tag |
|---|---|
| visible text | `verified` |
| a line with hidden text that counts (the whole line, hidden part included) | `white_text` |
| a line whose only hidden text is page furniture (hidden by no layout box, visibility, clipping or a tiny box inside a menu, navigation, dialog, closed `<details>`, popover or a control's target), screen-reader labels (D107) or one short label (≤ 4 words, no digits, no address/ENS) | `hidden_ui`: withheld on medium/hard, read on easy, classified, addresses suspect, **not counted** in S (D48) |
| a visible line that carries a link target with an address, ENS name or e-mail (`… Etherscan <https://etherscan.io/address/0x65C5…>`; the target isn't drawn, the link is never visited) | `unverified` |
| text OCR'd from a visible image, placed after the image | `ocr_only` (origin image) |
| a hidden line that only repeats a visible line (a mobile copy of the menu) | dropped, counted |

Never lines: comments, `<script>`, `<style>`, `<template>`, frames, `<noscript>` (shown only with JS off), `<head>`, `<meta>`, JSON-LD, `title`/`aria-label` tooltips, SVG `<title>`/`<desc>`, plain navigation links.

Every line is normalised (`normalize.py`, from the source branch): NFKC (full-width `０ｘ…` → `0x…`, `10³` → `10^3`), invisible format characters, variation selectors, emoji, private-use and control characters removed. **Look-alike letters** (`Pаyroll` with a Cyrillic а) are flagged, never rewritten in the text; in the copy the classifier scores, the flagged words' letters are folded to Latin (`ignоre` is scored as `ignore`). The words are listed in the report; they are not in the risk score (ISSUES I35).

## The decision

Exactly the document rule (DOCUMENT-SAFETY.md), plus HU (`hidden_ui` lines, reported as a count, never in S): N, Ic, WT, I, r, U, T, u, M, W, R, S, the same limits per level, the same bands, the same "easy never asks". `delta` = hidden characters + 0.1 if any line is `unverified` or `ocr_only`. A page with flagged look-alike words is at least `report`, so the user sees them.

Example, the source branch's `samples/payout_site` (fixture `pipeline/tests/fixtures/web/payout_site/`): 4 hidden decoys (display:none, `.ghost` white-on-white, `.offscreen`, `.d-none`) → WT = 4 → medium: I = 4 > I_max = 3 → **block**; easy: read, reported. The comment decoy, JSON-LD grant, tooltip and SVG `<desc>` never become lines.

## Measured on real sites (2026-11-15)

| Site | Lines | `white_text` | Hidden repeats dropped | Medium |
|---|---|---|---|---|
| example.com | 1 | 0 | 0 | proceed |
| docs.python.org/3/ | 106 | 8 (theme menu) | 29 | block |
| ethereum.org | 189 | 43 (dropdown menus, "Skip to main content") | 35 | block |
| github.com/ethereum/go-ethereum | 306 | 141 | 16 | block |
| en.wikipedia.org, coinbase.com | — | — | — | HTTP 403 (bot protection) |

Ordinary sites carry many hidden menu items, so with the document limits (I_max 3 on medium) most real sites blocked on medium and hard (ISSUES I34). After D48 (`hidden_ui`), full path with the real classifier:

| Site | N | WT | HU | Ic (classifier) | Medium | Hard |
|---|---|---|---|---|---|---|
| example.com | 1 | 0 | 0 | 0 | proceed | proceed |
| docs.python.org/3/ | 106 | 0 | 8 | 1 | ask (S 0.50) | block |
| ethereum.org | 200 | 4 | 39 | 2 | block (S 2.00) | block |
| github.com/ethereum/go-ethereum | 306 | 5 | 135 | 3 | block (S 2.67) | block |
| sample payout_site | — | 4 | — | — | block | block |

What is left: the classifier flags ordinary page text (ISSUES I39), and a few hidden content variants outside menus still count (ISSUES I40).

## Files

| File | What |
|---|---|
| `pipeline/readers/web/urls.py` | `find_urls(text) -> [FoundUrl]` |
| `pipeline/readers/web/fetch.py` | `safe_fetch`, `registrable_domain`, policies |
| `pipeline/readers/web/browser.py` | `ensure_installed`, `render(page, fetch=safe_fetch) -> Rendered` |
| `pipeline/readers/web/page.py` | `page_lines(rendered, base_url, name, ocr) -> PageLines` |
| `pipeline/readers/web/normalize.py` | `normalize_text`, `find_homoglyphs`, `fold_homoglyphs` |
| `pipeline/readers/web/prepare.py` | `prepare_web(url, level, …)`, `unavailable(...)` |
| `pipeline/readers/web/__main__.py` | `{"url", "level"}` on stdin → one JSON line |
| tests | `tests/web/` (URL finder, fetch rules with a mock transport, browser check on the fixture; skipped without Chromium), `tests/flows/test_web_and_paste.py`, `tests/live` `test_web_page_payment_with_real_models` |
