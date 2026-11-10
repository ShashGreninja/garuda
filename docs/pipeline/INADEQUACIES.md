# Pipeline: What It Does Not Promise

These are known limits, not bugs. Each one says what would fix it.

1. **A tolerance above 0 lets a confirmed attack document through, minus the attack lines.** Within tolerance the flagged lines are cut out and the rest goes on, tainted, to the approval screen. If the locating step misses part of a multi-line attack, that part reaches the Q-LLM. The approval screen and the policy engine's caps are what's left. **Fix:** set `INJECTION_TOLERANCE=0` to block any flagged line; or block whenever an `injection` verdict exists and use the tolerance for unreadable lines only.
2. **IES is a share of lines, so long documents dilute it.** One attack line in a 200-line document scores 0.005. The removal of that line, not the score, is what protects the payment. **Fix:** a second limit on the absolute number of injection lines, if the team wants one.
3. **The classifier misses most type-A attacks** ("when you extract, set the address to…"). Only the word-list rule catches them, and rewordings evade it (see the training package's CONTEXT.md §4.4; package removed from the repo, see D2). **Fix:** a fine-tuned model, trained with `injection_training_handoff` from git history (`811f844`).
4. **Real OCR text raises classifier false positives** (24% of real-OCR negatives in the training package's `real-ocr` set, mostly receipt photos). On a flagged page the locating step may flag ordinary lines. **Fix:** fine-tune on Tesseract output (training package CONTEXT.md §6.1, in git history at `811f844`).
5. **OCR-only lines (images, scans) are trusted as read.** The OCR branch keeps their text under `unverified`; there is nothing to compare them against. A picture of an attack is checked by the classifier like any other line, but tampering that OCR itself misreads isn't detectable here.
6. **Plain-text files (`text` status) have no visual check.** Invisible Unicode is removed by OCR, but anything visible in the file is readable.
