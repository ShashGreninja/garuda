# Pipeline: Decisions

Newest at the bottom. One entry per decision: what we chose and why.

### D1. Injection check reads OCR lines and scores the document with IES (2026-11-10)
- **Context:** the OCR branch (`f0101_ocr`) now emits one record per line with a status (`verified`, `unverified`, `injection`, `text`). Unverified and injection lines carry no text. The injection check read the old whole-page `sections` format and returned one boolean.
- **Choice:** every line gets a verdict (clean / injection / unreadable) from OCR's tag, the extractor rule and the classifier. The document gets an **Injection Exposure Score**, `IES = (N_injection + w × N_unreadable) / N_total`, compared with a user tolerance. Within tolerance, only clean lines reach the Q-LLM and the document stays tainted; above it, the payment stops. Defaults: `t = 0.10`, `w = 0.5`. See [ARCHITECTURE.md](ARCHITECTURE.md#metric-injection-exposure-score-ies).
- **Classifier stays page-level:** line-by-line scoring flagged 52% of clean documents (handoff CONTEXT.md §4.1), and 8–20-line chunks had lower AUC. The page decides; windows only locate the lines on a flagged page.
- **Equal line weights**, not character weights: an attack line is usually short, so length weighting would hide it.
- **Unreadable counts half:** OCR withholds a line when even one letter is unconfirmed, which is common on real scans, so counting it as a full injection would block most documents. The user can set `w` from 0 to 1.
- **Measured** (real `f0101_ocr` `extract()` on `invoice_test_images`, Tesseract 5, Apple M5 CPU):
  - 50 clean invoices: 1 flagged (inv048, one line of a 9-line receipt; IES 0.11, blocked at 0.10). Scan time median ~0.15 s.
  - 4 attacks planted mid-page as one OCR line in 39 invoices each: the attack line caught 39/39 for every type (ignore-previous, note-to-AI, approval bypass, type-A extractor). Only that line flagged in 33, 37, 36 and 39 of 39; mean extra lines 0.64, 0.18, 0.33, 0.
  - Test suite: 107 tests pass; model tests 32 s (a first version that removed each line from the whole page took 380 s).
- **Rejected:** scoring lines alone (false positives above); a hard block on any flagged line (the user asked for a tolerance, and OCR-unreadable lines are common); removing each line from the full page to attribute (too slow on long pages).
