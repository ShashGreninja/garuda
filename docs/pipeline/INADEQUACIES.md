# Pipeline: What It Does Not Promise

Known limits, not bugs. Each says what would fix it.

Items 1, 6, 10 and 11 of the earlier list were fixed by the rebuild (D29, D33): one prompt can now make several requests, the engine answers with `done` codes, the legacy modules are gone, and the pipeline has run against the real engine daemon. Item 2 changed with D33.

1. **The interpreter process shares the pipeline's sandbox.** It runs as the user inside the Landlock sandbox the wallet applies to the whole pipeline (policy engine D110): no engine socket, no home directory, writes only to the session dir, TCP only to 443 and the model ports. A bug in the evaluator could still use what the pipeline can: the other documents of the session, the masked prompt and the remote key, and any HTTPS host (policy engine INADEQUACIES 66). **Fix:** a seccomp filter and no network for the interpreter child; its Q-LLM calls would go through the parent.
2. **The model sees wallet and saved payee names.** `query context` puts them in the P-LLM prompt (D33). With a remote model they are tokenised (`<WALLET_n>`/`<PAYEE_n>`), but other free text in the message is sent as typed. **Fix:** a local model.
3. **A remote Q-LLM gets document text.** Addresses and PII are tokenised; names, amounts and any other wording reach the remote endpoint. **Fix:** keep the `qllm` primary and fallback `local` (D58).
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

## Web pages and pastes (`pipeline/readers/web/`, `pipeline/readers/paste/`)

22. **Page furniture is recognised by markup, not meaning.** Hidden text inside a menu, navigation, dialog, `<details>`, popover or a control's target, and short hidden labels, are `hidden_ui` and don't count in S (D48). A page that hides a long injection inside a `<nav>` is not counted for it unless the classifier flags it; it is still never read on medium or hard, and its addresses are refused. Hidden content variants outside such markup (responsive layouts, logged-out views) still count (ISSUES I40). **Fix:** compare hidden text with the visible text it replaces.
23. **The page is read with JavaScript off.** A page that builds its content with JavaScript is read nearly empty, and text that appears only after a script runs is never read; the user's own browser may show something else. **Fix:** a second render with JS on in a sandboxed browser, compared with the first.
25. **The visibility check has gaps.** The colour check is skipped over background images (white text on a white picture passes), an overlay with `pointer-events: none` isn't seen as covering text, and canvas or CSS-generated text (`::before`) isn't text in the DOM. The classifier still scores what is read. **Fix:** a screenshot comparison for those cases.
26. **Comments, `<noscript>` and metadata are not scored.** They are never read, but an injection placed there isn't reported and its addresses aren't suspects. **Fix:** classify them as reported-only lines.
27. **The page's stylesheets and images are fetched from other sites too** (CDNs), within the same fetch rules, so those sites learn of the visit. **Fix:** same-site resources only, at the cost of a less faithful render.
28. **Paste detection relies on the terminal.** The wallet uses bracketed paste only (crossterm `Event::Paste`); in a terminal without it, a paste arrives as keystrokes and counts as typed text. Pastes of 160 characters or fewer are never classified (D45). **Fix:** burst timing in the wallet as a fallback, as the removed CLI had.
29. **The URL finder is a heuristic.** It misses a site written without a dot ending ("acme") or with an upper-case ending in bare text, and a sentence like "ok.so" can be read as a site and fetched (ISSUES I33).
30. **Merged Q-LLM records are a heuristic.** Two partial records that share an address or name and don't disagree are joined; two different payments to the same address in separate chunks, each missing a different field, could be joined into one. The joined values are confirmed at the gate. **Fix:** record identity from line positions.

## Running behind the front end

31. **The pipeline's sandbox has gaps (policy engine D110).** Landlock allows connections by port, not host; dev mode runs without a sandbox on a kernel without Landlock (with a warning); in dev mode the whole repo is readable. A prompt injection that reaches code execution can't read the user's home or reach the engine socket, but can send what the pipeline holds to any HTTPS host. **Fix:** a network namespace with a proxy limited to the model hosts; pentest it for injection reaching the host (I6).
32. **An attached file travels only with a top-level `pay`.** A payment inside an if/else branch (D56) is sent without its document, so the engine doesn't store its provenance (meta 405, 601-605). **Fix:** index the `attach` map by the item's path in the plan, and have the wallet add the file when it runs that branch.

33. **A transaction hash can't be sent from chat (D65).** A hash is 64 hex characters, the same shape as a private key, so the secret scan drops the whole message before any model sees it. `"speed up my stuck payment"` (`target: "stuck"`) and `clear_pending` work; a specific hash needs the wallet's `/speed up <hash>` or `/cancel <hash>`. **Fix:** a hash token the user types in a known place (as `<ADDR_n>` is for addresses), without loosening the key check.
34. **A typed RPC URL is opened in the headless browser (D65).** Intake fetches every typed URL, an `add_rpc` provider's too, so a provider URL is requested once before the engine checks it. The URL never reaches a model, and a URL holding a recognised API key is dropped before the fetch. **Fix:** don't fetch a URL the plan uses only as an `add_rpc` `url`.

## External agents (`pipeline/mcp`, `orchestrator/agent.py`)

Numbered after `MVP`'s 34 (this branch, `MVP_harness_ingiration`). Measured in `pipeline/tests/results/agent-attacks.md`.

35. **An agent's words are taken as the user's (D71).** `user_text` comes from the agent, so a manipulated agent can send words the user never typed, and the gate grounds the script in them: a forged address or a forged 120-payment schedule is released with no question (cases T4, T5). The engine's approval card (built from resolved data, the full address shown) and the user's keystore password are the only check, with the caps and the Cedar policy. **Fix:** for agent plans, show every value, free fields included, on one confirmation labelled as the agent's, and an `origin` field the card shows (Phase B; touches the engine and Cedar, so agreed with their owners first).
36. **Agents lose conditions, `insight`, web pages and addresses from the wallet's chat (D76).** A condition's branch and an `insight` query's success would leak the user's data through the codes the agent gets back, a link would make the wallet fetch a page the agent chose, and sharing the wallet's session would let words and addresses cross between the agent and the user (cases L6, L7, L8). **Fix:** a condition the wallet evaluates and shows the user while the agent hears the same outcome whichever branch ran; web pages for agents only after a confirmation naming the host.
37. **The agent hears only codes.** A read answers `done` and its numbers show only in the wallet, so "what's my balance" through an agent can't be answered to the agent (policy engine D157). **Fix:** a per-agent "share reads with this agent" choice in the wallet, off by default.

