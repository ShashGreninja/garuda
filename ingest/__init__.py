"""Untrusted-content ingestion: turn a table file, web page or pasted text into Markdown for the Q-LLM.

    from ingest import extract, split_prompt

    ex = extract("employees.pdf")              # .pdf / .csv / .html / image, or an https:// URL
    q_llm_input = ex.to_markdown()             # or ex.to_dict() for JSON

    split = split_prompt(raw_prompt)           # typed text -> P-LLM; big pastes -> .md files for the Q-LLM
"""
from __future__ import annotations

from pathlib import Path

from .bundle import Extraction, ImageItem, MetaItem, Table, md_table
from .html_clean import clean_html, page_host
from .images import IMAGE_SUFFIXES, extract_image, ocr_images
from .normalize import NormReport, normalize_extraction, normalize_text
from .paste import Paste, PromptSplit, Segment, parse_markers, read_prompt, route, split_prompt
from .tables import extract_csv, extract_pdf, ocr_pdf_images
from .web import FetchBlocked, FetchError, FetchPolicy, FetchedPage, safe_fetch
from .web_render import render_check


def extract(target: str, policy: FetchPolicy = FetchPolicy(), *, ocr: bool = True, force_ocr: bool = False,
            allow_offsite_images: bool = False, check_hidden: bool = True, normalize: bool = True) -> Extraction:
    """Auto-detect the input (URL, PDF, CSV, HTML, image) and extract all of its content.

    ``check_hidden``: PDFs get the PyMuPDF hidden-content analysis, web pages and
    HTML files a headless-browser render; both are diffed against OCR.
    ``normalize``: NFKC + strip invisible characters / emoji, flag homoglyphs.
    """
    ex, render = _extract(target, policy, ocr=ocr, force_ocr=force_ocr, allow_offsite_images=allow_offsite_images,
                          check_hidden=check_hidden)
    if normalize:
        normalize_extraction(ex)
    if check_hidden and render is not None:  # after normalisation: compare the text we actually output
        render_check(ex, **render)
    return ex


def _extract(target, policy, *, ocr, force_ocr, allow_offsite_images, check_hidden) -> tuple[Extraction, dict | None]:
    """The extraction, plus what to render for the browser check (HTML inputs only)."""
    if "://" in target:
        page = safe_fetch(target, policy)  # refuses anything but https:// itself
        ex = clean_html(page.html, source=page.final_url, kind="web", base_url=page.final_url)
        if page.redirects:
            ex.notes.append(f"redirected: {target} -> {page.final_url}")
        if ocr:
            ex.notes += ocr_images(ex.images, page_host=page_host(page.final_url),
                                   allow_offsite=allow_offsite_images)
        return ex, {"html": page.html}

    path = Path(target)
    suffix = path.suffix.lower()
    if suffix == ".pdf":
        ex = extract_pdf(path, ocr=ocr, force_ocr=force_ocr, check_hidden=check_hidden, verify_ocr=ocr)
        if ocr:
            ocr_pdf_images(path, ex)
        return ex, None
    if suffix in (".csv", ".tsv"):
        return extract_csv(path), None
    if suffix in (".html", ".htm"):
        ex = clean_html(path.read_text(encoding="utf-8", errors="replace"), source=path.name)
        if ocr:
            ex.notes += ocr_images(ex.images, page_host=None, local_dir=path.parent)
        return ex, {"html_path": path}
    if suffix in IMAGE_SUFFIXES:
        return extract_image(path), None
    raise ValueError(f"unsupported input {path.name!r}: expected .pdf, .csv, .html, an image or an https:// URL")


__all__ = [
    "Extraction", "FetchBlocked", "FetchError", "FetchPolicy", "FetchedPage", "ImageItem", "MetaItem", "Paste",
    "PromptSplit", "Segment", "Table", "clean_html", "extract", "extract_csv", "extract_image", "extract_pdf",
    "md_table", "normalize_extraction", "normalize_text", "parse_markers", "read_prompt", "route", "safe_fetch", "split_prompt",
]
