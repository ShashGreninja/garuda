"""Stage 1: untrusted input (file, URL, paste) -> Document of visible lines + findings.

No model runs here. Everything a model later reads comes out of this module, and
only as *visible* text. Hidden text is reported to the user and never forwarded.
"""
from __future__ import annotations

import csv
import hashlib
import io
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

from ..config import Settings
from ..core.values import ADDRESS_RE
from ..errors import Rejected
from ..security import injection, secrets
from ..security.normalize import NormReport, normalize_text
from .document import Document, Line
from .html import html_to_lines

WORKER = Path(__file__).with_name("worker.py")
_AMOUNTISH = re.compile(r"(?i)\b\d+(?:\.\d+)?\s*(?:eth|ether|gwei|wei)\b")

TEXT_EXT = {"txt", "md", "text"}
CSV_EXT = {"csv", "tsv"}
HTML_EXT = {"html", "htm"}
PDF_EXT = {"pdf"}
IMAGE_EXT = {"png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff"}
OFFICE_EXT = {"xlsx", "docx"}


def _decode(raw: bytes) -> str:
    for enc in ("utf-8-sig", "utf-16"):
        try:
            return raw.decode(enc)
        except UnicodeDecodeError:
            continue
    raise Rejected("Text file is not valid UTF-8/UTF-16.", code="bad_encoding")


def _run_worker(raw: bytes, kind: str, cfg: Settings) -> dict:
    with tempfile.TemporaryDirectory() as tmp:
        env = {"HOME": tmp, "TMPDIR": tmp, "TEMP": tmp, "TMP": tmp, "OMP_NUM_THREADS": "2",
               "OPENBLAS_NUM_THREADS": "1", "PYTHONDONTWRITEBYTECODE": "1", "PATH": os.defpath}
        if os.name == "nt":  # Windows needs these for the interpreter and DLL loading
            for k in ("SYSTEMROOT", "WINDIR", "PATH"):
                if k in os.environ:
                    env[k] = os.environ[k]
        try:
            proc = subprocess.run([sys.executable, "-I", str(WORKER), kind, str(cfg.max_pdf_pages), str(cfg.max_ocr_pages)],
                                  input=raw, capture_output=True, timeout=cfg.worker_timeout_s, cwd=tmp, env=env)
        except subprocess.TimeoutExpired as exc:
            raise Rejected(f"Document parsing exceeded {cfg.worker_timeout_s}s and was stopped. "
                           "Split the document or raise WORKER_TIMEOUT.", code="worker_timeout") from exc
    try:
        data = json.loads(proc.stdout or b"{}")
    except json.JSONDecodeError:
        data = {"error": "worker produced no output"}
    if proc.returncode != 0 or "error" in data:
        raise Rejected(f"Could not read the document: {data.get('error', 'worker failed')}.", code="worker_error")
    return data


# OCR look-alike repair, from branch f0101_web_extract_and_detect_cpy_paste (ingest/addresses.py).
# Only characters that are NOT hex digits are repaired (O/o->0, I/l/|->1, stray spaces), so a repair can
# never turn one valid hex digit into another. Case is never "fixed": a wrong case is what EIP-55 detects,
# and a mixed-case address with a bad checksum is dropped later (records.mask_document).
_OCR_CAND = re.compile(r"(?<![0-9A-Za-z])[0Oo][xX]((?:[0-9A-Fa-fOoIl|] ?){39}[0-9A-Fa-fOoIl|])(?![0-9A-Za-z])")
_LOOKALIKE = str.maketrans("OoIl|", "00111")
_TAG_RUN = re.compile("[󠀠-󠁾]{4,}")


def _ocr_fix(text: str, repairs: list[tuple[str, str]] | None = None) -> str:
    def fix(m: re.Match) -> str:
        fixed = "0x" + m.group(1).replace(" ", "").translate(_LOOKALIKE)
        if fixed != m.group(0) and repairs is not None:
            repairs.append((m.group(0), fixed))
        return fixed
    return _OCR_CAND.sub(fix, text)


# Magic bytes per declared type (idea from branch cli_input): a file must be what its name says.
_MAGIC = {
    "pdf": lambda b: b"%PDF-" in b[:1024],
    "png": lambda b: b.startswith(b"\x89PNG\r\n\x1a\n"),
    "jpg": lambda b: b.startswith(b"\xff\xd8\xff"),
    "jpeg": lambda b: b.startswith(b"\xff\xd8\xff"),
    "webp": lambda b: b[:4] == b"RIFF" and b[8:12] == b"WEBP",
    "bmp": lambda b: b.startswith(b"BM"),
    "tif": lambda b: b[:4] in (b"II*\x00", b"MM\x00*"),
    "tiff": lambda b: b[:4] in (b"II*\x00", b"MM\x00*"),
    "xlsx": lambda b: b.startswith(b"PK\x03\x04"),
    "docx": lambda b: b.startswith(b"PK\x03\x04"),
}
_TEXTUAL = TEXT_EXT | CSV_EXT | HTML_EXT | {"paste", "web", "text", "csv"}


def _payment_data(text: str) -> bool:
    return bool(ADDRESS_RE.search(text) or _AMOUNTISH.search(text))


def _hidden_finding(doc: Document, text: str, reason: str, page: int | None) -> None:
    norm = normalize_text(text)
    inj = injection.scan([norm])
    if _payment_data(norm) or inj:
        doc.add("hidden_payload", "critical",
                f"Hidden content carries {'payment data' if _payment_data(norm) else 'instructions'} ({reason}). "
                "The document is blocked: a genuine invoice does not hide addresses, amounts or instructions.",
                norm, page)
    else:
        doc.add("hidden_text", "warn", f"Hidden text removed before any model saw it ({reason}).", norm, page)


def _finish(doc: Document, raw_lines: list[tuple[str, int | None, str]]) -> Document:
    """Normalise, number and scan the visible lines."""
    rep = NormReport()
    for text, page, _ in raw_lines:
        # Unicode "tag" characters are invisible but map 1:1 to ASCII: decode them and treat as hidden text.
        for run in _TAG_RUN.findall(text):
            _hidden_finding(doc, "".join(chr(ord(c) - 0xE0000) for c in run), "invisible Unicode tag characters", page)
    for text, page, origin in raw_lines:
        norm = normalize_text(text, rep).strip()
        norm = re.sub(r"[ \t]+", " ", norm)
        if norm:
            doc.lines.append(Line(len(doc.lines), norm, page, origin))
    if rep.removed.get("tag characters") or rep.removed.get("bidi controls"):
        doc.add("invisible_unicode", "high", f"Invisible Unicode removed: {rep.removed}. Often used to smuggle instructions.")
    elif rep.removed:
        doc.add("unicode_cleanup", "info", f"Formatting characters removed: {rep.removed}.")
    for w in sorted(set(rep.mixed_script_words))[:10]:
        doc.add("homoglyph", "high", f"Word mixes Latin with look-alike characters from another script: {w!r}.", w)

    texts = [ln.text for ln in doc.lines]
    for f in injection.scan(texts):
        ln = doc.lines[f.line]
        doc.add(f"injection:{f.rule}", f.severity,
                "Text that reads like an instruction to the assistant/agent, not invoice data. "
                "Rows on or next to this line are excluded.", f.excerpt, ln.page, ln.index)

    full = "\n".join(texts)
    for hit in secrets.detect(full):
        if hit.kind == "seed phrase" or "private key" in hit.kind and "64-hex" not in hit.kind:
            doc.add("secret", "critical", f"The document appears to contain a {hit.kind}. It was not sent to any model. "
                    "Never share files that contain keys or seed phrases.")
        elif "64-hex" in hit.kind:
            doc.add("secret_like", "high", "A 64-hex value (a private key or a transaction hash) is in the document. "
                    "It is masked before the Q-LLM sees the text.")
        elif hit.kind in ("API key or token", "labelled secret"):
            doc.add("secret", "critical", f"The document appears to contain a {hit.kind}; not sent to any model.")
    return doc


def _cross_check_ocr(doc: Document, page: int, rows: list[str], ocr_rows: list[str]) -> None:
    text_addrs = {a.lower() for r in rows for a in ADDRESS_RE.findall(r)}
    ocr_blob = "\n".join(_ocr_fix(re.sub(r"\s+", "", r)) for r in ocr_rows)
    ocr_addrs = {a.lower() for a in ADDRESS_RE.findall(ocr_blob)}
    for a in sorted(text_addrs - ocr_addrs):
        doc.add("ocr_unconfirmed", "warn", f"Page {page}: the rendered page did not confirm address {a} by OCR "
                "(OCR misread or text not actually visible). Verify it against the original.", a, page)
    for a in sorted(ocr_addrs - text_addrs):
        doc.add("render_text_mismatch", "critical", f"Page {page}: the rendered page shows address {a}, which is not in the "
                "text layer. The visible and machine-readable content disagree (possible address swap).", a, page)


def load_bytes(raw: bytes, name: str, cfg: Settings, handle: str = "$doc1", kind_hint: str | None = None) -> Document:
    if not raw:
        raise Rejected("The attached file is empty.", code="empty_file")
    if len(raw) > cfg.max_file_bytes:
        raise Rejected(f"File is larger than {cfg.max_file_bytes} bytes.", code="file_too_large")
    ext = (kind_hint or Path(name).suffix.lower().lstrip("."))
    if ext in _MAGIC and not _MAGIC[ext](raw):
        raise Rejected(f"The file content does not match its .{ext} type; refused.", code="file_type_mismatch")
    if ext in _TEXTUAL and b"\x00" in raw[:8192] and not raw.startswith((b"\xff\xfe", b"\xfe\xff")):
        raise Rejected("A text/CSV/HTML file contains binary data; refused.", code="file_type_mismatch")
    doc = Document(handle=handle, name=Path(name).name if "://" not in name else name, kind=ext,
                   sha256=hashlib.sha256(raw).hexdigest())
    raw_lines: list[tuple[str, int | None, str]] = []
    if ext in TEXT_EXT or ext == "paste":
        doc.kind = "paste" if ext == "paste" else "text"
        text = _decode(raw)
        if re.search(r"<(table|div|span|p|tr)\b", text, re.I):
            lines, hidden = html_to_lines(text)
            for h, reason in hidden:
                _hidden_finding(doc, h, reason, None)
            raw_lines = [(ln, None, "html") for ln in lines]
        else:
            raw_lines = [(ln, None, "text") for ln in text.splitlines()]
    elif ext in CSV_EXT:
        doc.kind = "csv"
        text = _decode(raw)
        delim = "\t" if ext == "tsv" else ","
        for row in csv.reader(io.StringIO(text), delimiter=delim):
            if any(c.strip() for c in row):
                raw_lines.append((" | ".join(c.strip() for c in row), None, "table"))
    elif ext in HTML_EXT or ext == "web":
        doc.kind = "web" if ext == "web" else "html"
        html = _decode(raw)
        lines, hidden = html_to_lines(html)
        for h, reason in hidden:
            _hidden_finding(doc, h, reason, None)
        # CSS-hidden text the parser cannot see: render in a locked-down headless browser and OCR it
        # (branch f0101_web_extract_and_detect_cpy_paste, ingest/web_render.py). Optional: skipped
        # with a note when no Chrome/Edge is installed or RENDER_CHECK=0.
        from .render import render_check
        lines = render_check(doc, html, lines, cfg, lambda png: _run_worker(png, "png", cfg)["pages"][0]["rows"],
                             _hidden_finding)
        raw_lines = [(ln, None, "html") for ln in lines]
    elif ext in OFFICE_EXT:
        data = _run_worker(raw, ext, cfg)
        doc.kind = ext
        doc.isolation = data.get("isolation", "")
        doc.pages = len(data["pages"])
        for f in data.get("doc_findings", []):
            doc.add(f"office_{f['kind']}", "warn", f"{ext.upper()} contains {f['kind'].replace('_', ' ')} "
                    f"({f['text']}); never executed or extracted.")
        for p in data["pages"]:
            for h in p.get("hidden", []):
                _hidden_finding(doc, h["text"], h["reason"], p["page"])
            raw_lines.extend((r, p["page"], "table" if " | " in r else "text") for r in p["rows"])
    elif ext in PDF_EXT or ext in IMAGE_EXT:
        data = _run_worker(raw, "pdf" if ext in PDF_EXT else ext, cfg)
        doc.kind = "pdf" if ext in PDF_EXT else "image"
        doc.isolation = data.get("isolation", "")
        doc.pages = len(data["pages"])
        for f in data.get("doc_findings", []):
            sev = "high" if f["kind"] in ("javascript", "hidden_layer") else "warn"
            doc.add(f"pdf_{f['kind']}", sev, f"PDF contains {f['kind'].replace('_', ' ')} ({f['text']}); never executed or extracted.")
        for p in data["pages"]:
            no = p["page"]
            repairs: list[tuple[str, str]] = []
            if p.get("scanned"):
                doc.ocr_pages.append(no)
                doc.add("ocr_only", "warn", f"Page {no} has no text layer and was read by OCR. OCR can misread characters: "
                        "every address from this page must be checked against the original.", page=no)
            for h in p.get("hidden", []):
                _hidden_finding(doc, h["text"], h["reason"], no)
            for a in p.get("annotations", []):
                if a["hidden"]:
                    _hidden_finding(doc, a["text"], "hidden annotation", no)
                elif injection.scan([normalize_text(a["text"])]) or _payment_data(a["text"]):
                    doc.add("annotation_payload", "high", "A PDF comment/annotation carries instructions or payment data; "
                            "annotations are never used as payment data.", a["text"], no)
            if p.get("ocr_rows"):
                _cross_check_ocr(doc, no, p["rows"], p["ocr_rows"])
            if p.get("ocr_skipped"):
                doc.add("ocr_budget", "info", f"Page {no}: OCR cross-check skipped (MAX_OCR_PAGES reached).", page=no)
            raw_lines.extend((_ocr_fix(r, repairs) if p.get("scanned") else r, no, "ocr" if p.get("scanned") else "text")
                             for r in p["rows"])
            for before, after in repairs:
                doc.add("ocr_repaired", "high", f"Page {no}: OCR look-alikes repaired in an address ({before!r} -> "
                        f"{after}). Check every character against the original.", after, no)
    else:
        raise Rejected(f"Unsupported file type '.{ext}'. Use PDF, PNG/JPG, CSV, XLSX, DOCX, TXT, MD or HTML.",
                       code="file_type")
    return _finish(doc, raw_lines)


def load_path(path: str | Path, cfg: Settings, handle: str = "$doc1") -> Document:
    p = Path(path)
    if not p.is_file():
        raise Rejected(f"File not found: {p}", code="file_missing")
    with p.open("rb") as fh:
        raw = fh.read(cfg.max_file_bytes + 1)
    return load_bytes(raw, p.name, cfg, handle)


def load_url(url: str, cfg: Settings, handle: str = "$doc1") -> tuple[Document, dict]:
    from .web import fetch
    if secrets.detect(url):  # a key/token in a URL would be sent to that server (idea from branch cli_input)
        raise Rejected("The URL contains something that looks like a key or token; refused.", code="web_secret")
    got = fetch(url, max_bytes=cfg.web_max_bytes, timeout=cfg.web_timeout_s)
    kind = {"text/html": "web", "application/xhtml+xml": "web", "text/plain": "text", "text/csv": "csv",
            "application/pdf": "pdf"}.get(got.content_type)
    if not kind:
        raise Rejected(f"Unsupported content type {got.content_type!r} at that URL.", code="web_type")
    doc = load_bytes(got.body, got.url, cfg, handle, kind_hint=kind)
    egress = {"host": urlsplit_host(got.url), "ip": got.ip, "final_url": got.url, "bytes": len(got.body),
              "sha256": "h:" + got.sha256[:16], "redirects": got.redirects}
    return doc, egress


def urlsplit_host(url: str) -> str:
    from urllib.parse import urlsplit
    return urlsplit(url).hostname or ""
