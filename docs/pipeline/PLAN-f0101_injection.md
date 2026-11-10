# Plan: f0101_injection

**Scope:** decide whether a document's text may reach the Q-LLM, and how much of it.

## Interfaces
- **In:** the OCR branch's `extract()` result (line format; see [ARCHITECTURE.md](ARCHITECTURE.md#ocr-input-from-f0101_ocr)). The old `sections` format is still accepted.
- **Out:** `scan_document(ocr, classifier=None, threshold=0.3, use_rule=None, policy=None) -> InjectionScan` with `flagged`, `reasons`, `override_addresses`, `exposure` (IES and counts), `lines` (one `LineVerdict` each), `page_scores`, `clean_pages`.
- **Out, to the interpreter:** `document_from_ocr(ocr, classifier=None, policy=None) -> Document` (clean lines only, `tainted`, `taint_reasons`, `suspect_addresses`, `injection_score`), or `PlanRejected`.

## Tasks
- [x] Read the OCR line format; per-line verdicts from OCR, rule and classifier.
- [x] Injection Exposure Score and user tolerance; block or continue with clean lines.
- [x] Tests for format, metric, ingest; real-model line test; end-to-end on real OCR.
- [ ] Measure IES on PDFs with white text and unverified lines (ISSUES I1).
- [ ] Integrate the fine-tuned classifier when the handoff run returns.
- [ ] Settle where the tolerance lives (ISSUES I2).
