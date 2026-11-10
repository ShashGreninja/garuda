# Pipeline: What It Does Not Promise

Known limits, not bugs. Each says what would fix it.

1. **One payment per turn.** The structure allows more; `eth_transfer` caps `max_calls_per_turn` at 1. **Fix:** raise it once the batch confirmation in `graph/build.py` is tested with a multi-payment utility.
2. **The model sees wallet names and the payee names the user types.** The saved payee list is not in any prompt (D19), but the wallet list is, and a name in the user's message reaches the model. Names never leave the machine with a local model; with the cloud they are tokenised (`<PAYEE_n>`), but other free text in the message is sent as typed. The pipeline process still holds the whole payee name list: for `CloudMasker`, and because each lookup reads all of `payee list` before keeping one answer. **Fix:** an engine query for one name (ISSUES I18); masking would still need the list.
3. **Reader cloud fallback sends document text.** Addresses and PII are tokenised, but names, amounts and any other wording in the document reach OpenRouter. **Fix:** drop `reader` from `PIPELINE_CLOUD_ROLES`, or run a local model.
4. **Secret detection is pattern-based.** A key split across lines with other text between, a seed phrase with two or more typos per 12 words, or an unknown token format can pass. **Fix:** more patterns and a larger measured corpus (`tests/core/test_security.py`).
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
