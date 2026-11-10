# Pipeline: Open Issues

| # | Issue | Owner | Status |
|---|---|---|---|
| I1 | Pick the default tolerance with real data: IES of clean and attacked documents through the real OCR, PDFs included (only JPG scans measured so far, which never produce `unverified`-without-text or `injection` lines). | f0101_injection | Open |
| I2 | Where the user sets the tolerance: env var today. Decide whether it belongs in the policy engine's password-protected store, next to the payment caps, so an agent can't raise it. | f0101_injection + policy engine owners | Decision needed |
| I3 | `f0101_pipeline` has no `Document`, `ingest.py` or `injection_score` yet. Merging needs `Document.injection_score` and `document_from_ocr(..., policy=)` there. | f0101_pipeline | Open |
| I4 | The OCR branch's extractor is not in this repo branch; `extract_hybrid.py` at the root is an older copy that differs from `f0101_ocr:extract.py`. Decide which branch owns it and remove the stale copy. | f0101_ocr | Resolved in <commit hash>: stale copy and its root `requirements.txt` removed; the extractor stays on f0101_ocr |
