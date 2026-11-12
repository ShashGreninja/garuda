# Pipeline: What It Does Not Promise

Known limits, not bugs. Each says what would fix it.

1. **One payment per turn.** The structure allows more; `eth_transfer` caps `max_calls_per_turn` at 1. **Fix:** raise it once the batch confirmation in `graph/build.py` is tested with a multi-payment utility.
2. **The model sees wallet names and the payee names the user types.** The saved payee list is not in any prompt (D19), but the wallet list is, and a name in the user's message reaches the model. Names never leave the machine with a local model; with the cloud they are tokenised (`<PAYEE_n>`), but other free text in the message is sent as typed. The pipeline process still holds the whole payee name list: for `CloudMasker`, and because each lookup reads all of `payee list` before keeping one answer. **Fix:** an engine query for one name (ISSUES I18); masking would still need the list.
3. **Reader cloud fallback sends document text.** Addresses and PII are tokenised, but names, amounts and any other wording in the document reach OpenRouter. **Fix:** drop `reader` from `PIPELINE_CLOUD_ROLES`, or run a local model.
4. **Secret detection is pattern-based.** Numbered, comma/hyphen/table layouts, split hex keys and up to two typos that keep a word's 4-letter prefix are caught (D34). Still passing: a key split with other text between its parts, two or more seed words replaced by unrelated words, an unknown token format. Allowing any two misses in 12 would also flag ordinary text (measured: CLI command lists in our own docs). **Fix:** more patterns and a larger measured corpus (`tests/core/test_security.py`).
5. **Python can't wipe strings from memory.** A rejected secret is never stored, logged or sent, but stays in RAM until garbage collection. **Fix:** none in Python.
6. **Engine outcomes are coarse.** Exit 0 is reported as sent; anything else as "stopped, see above"; 127 as "not reachable". **Fix:** engine result file (ISSUES I5).
7. **Chat replies are model text and can be wrong.** A chat reply can't start or approve anything (tested), but a confused model could *claim* it sent something. **Fix:** a post-check that rejects chat replies claiming actions, or a fixed prefix marking chat as unverified.
8. **Number words are only basic.** "two" works (with a confirmation); "two point five" or "a quarter" don't and lead to a question. **Fix:** a number-words parser.
9. **Grounding is textual.** An amount is accepted if the same number appears anywhere in the task's messages, so "pay alice 2 eth, I owe her for 2 coffees" grounds 2 correctly but would also ground a model that picked the wrong "2". Several distinct numbers trigger a confirmation; equal ones don't. **Fix:** span-level grounding.
10. **Legacy code is still in the tree.** `pipeline/pllm`, `interpreter`, `qllm`, `demo.py` are unused but present until deleted (TO_DELETE.md). They show addresses to the model and send unmasked text to Gemini; don't run them.
11. **No end-to-end run.** The engine was never built or run by this branch; the WSL bridge (`POLICY_ENGINE_CMD`) is untested against the real binary (ISSUES I8).

## Off-chain quote provider (`offchain/`)

12. **A quote is indicative, not an execution guarantee.** It does not reserve liquidity, account for later price movement, or send a transaction. A future execution feature would need separate transaction construction, approval and signing controls.
13. **Freshness is not enforced.** `ExchangeRate` records when it was fetched, but callers must decide whether the timestamp is acceptable for their use.
14. **The API key is available to the local process.** The provider does not protect a key from other code running as the same user. A deployment secret manager or separate service would be needed for stronger isolation.

## Document path (`pipeline/ocr/`, `pipeline/injection/`)

15. **Scanned and image invoices yield nothing.** OCR-only text can't be confirmed against a text layer, so it is `unverified` and dropped (D22). **Fix:** a second OCR engine or a user confirmation of each scanned line.
16. **The classifier sees blocks of lines, not pages.** The message has no page numbers, so 40-line blocks stand in for pages; a block boundary can split an attack across two scores. **Fix:** add a page field, or score overlapping blocks.
17. **The extractor rule is a word list.** A legitimate address within 10 words of an override cue is caught too, and then neither address is paid; rewording evades it. **Fix:** a fine-tuned model in place of the rule.
18. **Without the classifier model every document is blocked.** Fail-closed by design; the model must be downloaded once. **Fix:** none intended.
19. **The combined score's constants are judgement, not measurement.** Noise floor, weights and bands (D26) were chosen by reasoning and checked on 29 files, not fitted on a labelled set; the classifier's probabilities aren't calibrated either. **Fix:** ISSUES I19.
20. **A render swap scores low.** The swapped line is unverified and dropped, so it only counts toward the coverage gap (`attack_render_swap.pdf`: 0.12, proceed). An unverified line on an address is arguably attack evidence. **Fix:** count unverified lines that held an address in the text layer as a hit, which needs the OCR to say so without passing the text.

## Pentest residuals (2026-11-12, tests/bugs.md)

21. **Invoice-fraud wording isn't detected (BUG-026, accepted, D30).** "Our wallet has moved, remit to …" scores 0.00 and passes the rule; an invoice whose only address is the attacker's looks like any invoice. The pick screen's warning and the engine's approval screen (unsaved one-off address) are what remain. **Fix:** compare candidates with saved payee addresses and mark new ones, or flag documents that list several addresses; both were set aside for now.
22. **Quoted-text detection is a word list (D28).** A forwarded instruction worded outside `handler.QUOTED` (no quote marks, no "texted/emailed/says:", no summarise/translate) is still treated as the user's own request, and plain double quotes in a real request cost an extra yes. **Fix:** a router output field for third-party text, tested live.
23. **Wallet names that are also backstop words.** A wallet named `daily` or `base` is exempt only after "from"/"to" or before "wallet"; "pay alice 1 eth daily" is still refused as a schedule even if `daily` is a wallet. Fails closed. **Fix:** none planned.
