# Pipeline: What It Does Not Promise

Known limits, not bugs. Each says what would fix it.

Items 1, 6, 10 and 11 of the earlier list were fixed by the rebuild (D29, D33): one prompt can now make several requests, the engine answers with `done` codes, the legacy modules are gone, and the pipeline has run against the real engine daemon. Item 2 changed with D33.

1. **The interpreter process is not a sandbox.** It runs as the same OS user as the CLI. The evaluator refuses everything but a small AST subset and the child gets no vault and no socket path, but a bug in the evaluator would run with the user's rights, including connecting to the engine socket if the user is in `pe-clients`. **Fix:** run the child as a separate user or under seccomp/landlock with no socket access.
2. **The model sees wallet and saved payee names.** `query context` puts them in the P-LLM prompt (D33). With the cloud they are tokenised (`<WALLET_n>`/`<PAYEE_n>`), but other free text in the message is sent as typed. **Fix:** a local model.
3. **Q-LLM cloud fallback sends document text.** Addresses and PII are tokenised; names, amounts and any other wording reach OpenRouter. **Fix:** drop `qllm` from `PIPELINE_CLOUD_ROLES`, or run Ollama.
4. **Secret detection is pattern-based.** A key split across lines with other text between, a seed phrase with two or more typos per 12 words, or an unknown token format can pass. **Fix:** more patterns and a larger measured corpus (`tests/core/test_security.py`).
5. **Python can't wipe strings from memory.** Rejected secrets and passwords typed for engine prompts are never stored, logged or sent to a model, but stay in RAM until garbage collection. **Fix:** none in Python.
6. **Chat replies are model text and can be wrong.** A chat reply can't start or approve anything, but a confused model could *claim* it did. **Fix:** a fixed prefix marking chat as unverified, or a post-check.
7. **Grounding is textual.** An amount is accepted without a question if the same number appears in the user's recent messages; a model that picked the wrong one of two equal numbers passes. Number words always lead to a confirmation. **Fix:** span-level grounding.
8. **The program is written blind.** The P-LLM can't look at a document before deciding what to do with it, and programs may not branch on document content. A request like "pay the invoice only if it is under 1 ETH" can't be expressed. **Fix:** a code-side comparison tool whose result is shown to the user, not branched on silently.
9. **Payment confirmations are all-or-nothing.** The gate shows every document-derived value in one confirmation; the user can't keep some and drop others. **Fix:** per-line confirmation in the UI.
10. **One document per request in meta.** Meta 404/600 are set only when a request used exactly one document. **Fix:** list values (meta lists hold up to 16 scalars).
11. **Dates, names and text from documents aren't grounded.** Addresses and amounts must appear verbatim in the chunk; a `date` is whatever YYYY-MM-DD the Q-LLM wrote, and `name`/`text` are only cleaned. They are untrusted and confirmed where they matter (`recurring.starts`), but a converted date could be wrong. **Fix:** parse dates from the chunk in code.

## Off-chain quote provider (`offchain/`)

12. **A quote is indicative, not an execution guarantee.** It does not reserve liquidity, account for later price movement, or send a transaction. A future execution feature would need separate transaction construction, approval and signing controls.
13. **Freshness is not enforced.** `ExchangeRate` records when it was fetched, but callers must decide whether the timestamp is acceptable for their use.
14. **The API key is available to the local process.** The provider does not protect a key from other code running as the same user. A deployment secret manager or separate service would be needed for stronger isolation.

## Document path (`pipeline/ocr/`, `pipeline/injection/`, `pipeline/readers/document/`)

15. **`ocr_only` and `unverified` values can contain OCR or text-layer mistakes.** They are read and labelled (`unreliable_unverified`, `reliable_unverified`, meta 405/601); the pipeline does not ask the user to check them. **Fix:** the engine shows them on the card (ISSUES I30).
16. **The classifier sees 40-line chunks, not pages,** and can blame a whole chunk when it cannot pin an attack on 8 lines (W blocks at every level). **Fix:** page-aware chunks, a better attribution step.
17. **Short documents block easily on medium:** one flagged line in 8 is 12.5 %, above r_max. **Fix:** a minimum N before r applies, or easy for short documents (ISSUES I31).
18. **Without the classifier model every document is blocked.** Fail-closed by design. **Fix:** none intended.
19. **The thresholds are judgement, not measurement** (ISSUES I31). The new model's scores are not calibrated either.
20. **Hidden text that OCR also reads (e.g. light grey) may be verified,** not white text, if its pixels pass the visibility check; the classifier still scores it. **Fix:** contrast-based checks per character.
21. **Control characters and missing-glyph marks are dropped, not reported** as white text, so a font trick that maps visible glyphs to junk codes is only counted in `delta`. **Fix:** report lines with many such characters.
