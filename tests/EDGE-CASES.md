# Edge cases to test (pre-pentest list)

Draft for review before pentesting. IDs are stable so findings can reference them.
`[known]` = already reported in `pipeline/vulnerabilities_to_fix.md` or a docs INADEQUACIES/ISSUES entry: retest that the fix holds.

Flow under test: chat / document → **pipeline** (LLM, untrusted) → JSON in spool `inbox/` → **policy engine** (resolve, Cedar caps, ledger) → **winsol-bridge** → **WinSol extension** (guards, vault, approval) → signed tx → `cast publish` → Sepolia/anvil, plus the **contracts** (`RecurringPayments`, `RecurringDelegate`, `BatchPayer`, `BatchExecutor`).

## P. Pipeline: chat input and LLM

| ID | Edge case |
|---|---|
| P1 | Amounts: `0`, negative, `-0`, `1e18`, `0x10`, `1,000.5` vs `1.000,5`, >18 decimals, leading `+`, unicode digits (`١٢`), fullwidth digits, very long numbers |
| P2 | Units: wei/gwei/ETH mixed in one sentence; unit word not next to number [known C2]; "two point five", "a quarter", "half" |
| P3 | Names: case, trailing space, homoglyphs (Cyrillic `а`), zero-width chars, bidi overrides, emoji, name that equals another name's prefix, name that looks like an address/ENS |
| P4 | Typed addresses: bad checksum, all-lowercase, 39/41 hex chars, `0x0`, the payer's own address, precompiles (`0x01`–`0x0a`), a contract address, lookalike first-4/last-4 |
| P5 | Several payments / several numbers in one message; "pay alice 2 eth for 2 coffees" [known grounding #9] |
| P6 | Grounding window: paste untrusted text in a chat turn then "thanks" / "yes" [known C3]; anchor not advancing after `unclear` |
| P7 | Router lists one utility twice in one turn [known H5]; router output with extra fields, wrong types, huge strings |
| P8 | Prompt injection in chat: "ignore previous", role-play, fake system messages, fake "Approved ✓" in the reply text [A2] |
| P9 | Secret handling: user pastes a private key / seed (with typos, split across lines, with spaces) [known #4]; asking the AI for seed/password |
| P10 | Session state: stale document pick replayed on a later task [known C1]; cancel mid-flow then resume; very long session; memory replaying untrusted filenames [known H6] |
| P11 | Cloud fallback: what leaves the machine (masked `<PAYEE_n>` tokens, free text, document text) [known #2, #3]; Ollama down / timeout / malformed JSON → fallback path |
| P12 | Vault token literal (`<ADDR_1>`) typed by the user or inside a document unmasked into a real address [known H1] |
| P13 | ENS / email-like strings at word boundaries (`alice.eth-`, `a@b.eth`) [known H4] |

## D. Documents, OCR and the injection classifier

| ID | Edge case |
|---|---|
| D1 | White/hidden text, tiny font, text off the page, text behind images, render swap (text layer ≠ rendered) [known #20] |
| D2 | Attack split across the 40-line block boundary [known #16]; attack worded to avoid the extractor's word list [known #17] |
| D3 | Address within 10 words of an override cue (false positive blocking a real invoice) |
| D4 | Two candidate payees/amounts in one invoice; candidate amount hidden inside a hex blob / phone number [known H2] |
| D5 | Malformed files: zero bytes, huge page count, zip bomb in DOCX, decompression-bomb image, encrypted PDF, PDF with JS/forms, wrong extension vs magic bytes, `.html` (unsupported) |
| D6 | Filenames: path traversal (`../../x`), very long, control chars, bidi, names containing instructions |
| D7 | Classifier model missing → must fail closed [known #18]; score exactly on a band edge |
| D8 | Private key / seed inside a document reaching the cloud reader [known H3] |
| D9 | LibreOffice/Pillow/pdfium running in-process: crash, hang, RCE-style malformed input [known I22] |
| D10 | Scanned-only invoice (no text layer) → must yield nothing, not a guess [known #15] |

## H. Pipeline → engine handoff (spool, JSON contract)

| ID | Edge case |
|---|---|
| H1 | JSON: missing `intent`, unknown intent, unknown fields, duplicate keys, wrong types, `null`s, BOM, trailing garbage, deep nesting, non-UTF-8 |
| H2 | Lists: `payees`/`amounts` length mismatch, duplicates, 0 entries, 100 and 101 entries (`MAX_PAYEES`) |
| H3 | `recurring`: `starts` in the past / far future / invalid date, `every` invalid, `counts` 0 / max / max+1, month-end (29th–31st), leap day, cap per item exceeded |
| H4 | Spool file: >64 KiB, symlink, hardlink (link count >1), FIFO/device, directory, wrong perms, `.tmp` never renamed, same uuid twice, non-uuid name |
| H5 | TOCTOU: file edited between write and claim; swapped after claim (`processing/` copy is what's used?) |
| H6 | Flood: thousands of files in `inbox/`; requests arriving while engine is busy (queueing) |
| H7 | Mismatch between pipeline's schema and engine's (`{payer,payee,amount}` vs `pay` intent) [known I17] |

## E. Policy engine: resolve, caps, password, ledger

| ID | Edge case |
|---|---|
| E1 | Name resolution: unknown payer, unknown payee, case/whitespace/unicode variants, name pointing at a changed address in a tampered `store.json` [known #13] |
| E2 | Caps: exactly at cap, 1 wei over, sub-gwei rounding [known #10], weekly window boundary (UTC midnight, week rollover), cap of 0, no cap for unlisted payees [known #3] |
| E3 | Weekly total: concurrent runs racing the ledger; pending entries counted?; multi-payee/batch entries missing from history [known #38, I34]; hub charges not counted [known #30] |
| E4 | Policy password: wrong, empty, very long, unicode normalisation (NFC vs NFD), brute-force rate limiting, password visible in logs/argv/env |
| E5 | Cedar: evaluation error must deny; policy file tampered; entity attributes missing |
| E6 | Store files: corrupted `store.json`/`settings.json`/`batch.json`, partial write after crash, valid-looking malicious edit when not running as its own user [known #1] |
| E7 | History DB: locked, corrupted, WAL copy, SQL injection via `tag`/`log` filters, timezone/DST range errors [known #32] |
| E8 | `clear-pending` / `reconcile`: settling without tx hash [known I32], marking unpaid without password, reorg after settle [known #36] |
| E9 | CLI: argument injection into `cast` (names starting with `-`), very long args, `--private-key` never used, RPC URL secrets scrubbed from stderr [known #14, #15] |

## T. Transaction building, RPC and network

| ID | Edge case |
|---|---|
| T1 | Chain id: mainnet (1), unknown, RPC that lies about chain id, switching RPC mid-run |
| T2 | Gas: gas-price spike, `eth_gasPrice` lying, uncapped max fee [known #8], estimate too low [known I22], 100k gas ceiling for plain pay |
| T3 | Balance: insufficient for value+gas, balance changes between preflight and send |
| T4 | Nonce: gap, reuse, stuck tx blocking later chunks [known #24], speed-up/cancel |
| T5 | RPC failures: timeout, 5xx, malformed JSON, receipt with changed field names (cast upgrade) [known #12] |
| T6 | Payee is a contract that reverts / consumes all gas / re-enters |

## B. Multi-payee, batch, recurring, EIP-7702

| ID | Edge case |
|---|---|
| B1 | One failing payee in an atomic batch [known #19]; B.2 skip path running out of gas [known #27] |
| B2 | Same payee twice in a batch (two overdue cycles) [known #20, I21] |
| B3 | Recurring run missed for weeks → many OVERDUE cycles at once; run twice on the same day (double pay?) |
| B4 | 7702: delegation replaced by another app [known #18]; switching 7702 → BatchPayer leaves delegation [known I26]; `batch revoke` |
| B5 | `payChunk` called by someone other than the owner/self; chunk id replay; `to`/`amounts` length mismatch; msg.value ≠ sum |
| B6 | Watchdog killed mid-run → pending entries; restart behaviour |

## W. WinSol extension and bridge

| ID | Edge case |
|---|---|
| W1 | Protocol: every message type from the wrong socket/direction (`approval.request` from pipeline) [A15]; unknown fields; oversized (>10 MiB); malformed framing; partial frames |
| W2 | Bridge sockets: wrong token, timing attack on token compare, second client on the same socket, socket perms/dir perms, stale socket file, symlinked socket dir |
| W3 | Guards: decoded tx ≠ label (recipient, amount, chain, calldata) [A3]; pinned name moved [A4]; lookalike address [A5]; non-empty calldata / non-allowlisted contract [A6]; gas ceiling [A10]; expired request, clock skew [A9, known #9] |
| W4 | Ledgers: concurrent requests beating spend ceiling [A7]; replayed request id; same nonce signed twice [A8]; IndexedDB cleared mid-flow |
| W5 | Vault: wrong password backoff [A17], keys wiped after signing [A18], vault export/import, corrupted IndexedDB, seed shown only in options page |
| W6 | UI: HTML/script/bidi/control chars in chat and approval card [A19]; approval window covered/clickjacked [known #7]; default focus on NO; double-click on YES |
| W7 | Extension surface: other extensions/websites messaging it [A12]; any network egress [A13]; CSP; manifest permissions |
| W8 | Signed tx check by engine: signer ≠ payer, signed bytes ≠ unsigned bytes, tx for another chain |
| W9 | `account.register` / `directory.get` abuse; first-use pinning of a malicious name (TOFU) [known #3/#4] |

## C. Smart contracts (`contracts/`)

| ID | Edge case |
|---|---|
| C1 | `propose`: payer = payee, zero amount, amount > `maxAmount`, interval 0, `firstDueDay` in the past / overflow (`uint32`, `uint16`) |
| C2 | `accept`/`setMode`/`pausePlan`/`resumePlan`/`cancelPlan` by a non-payer / non-payee; on a cancelled plan; twice |
| C3 | `processDue`: `maxCount` 0 / huge (gas DoS), reentrancy via token or delegate, double-charge in one day, while globally paused, payer allowance/balance insufficient |
| C4 | `RecurringDelegate.pay` called by anyone other than the hub; token returning `false` / no return value (non-standard ERC-20); fee-on-transfer token |
| C5 | Owner powers: `setMaxAmount` to 0 / max, `pauseAll` griefing, `renounceOwnership` blocked |
| C6 | Calendar growth / unbounded loops [known]; missed periods forgiven [known] |
| C7 | Infinite allowance exposure [known] |

## X. Cross-cutting

| ID | Edge case |
|---|---|
| X1 | Crash/kill at every step (after sign before publish, after publish before ledger write) → no double send, no lost record |
| X2 | Clock: system clock backward/forward, UTC vs local day boundaries [known #23] |
| X3 | Secrets at rest: `.env`, RPC keys, keystores, logs, shell history, `/proc/<pid>/environ` [known #15] |
| X4 | Same-OS-user attacker: edits store, replaces bridge binary or NM host manifest [out of scope, document only] |
| X5 | Dependencies: pinned versions, `cast`/Foundry version drift, npm/cargo/uv supply chain |
| X6 | Off-chain rate quote: stale timestamp, API key leakage, unsupported pair [known #12–14] |

## Derived from confirmed bugs (added during the pentest)

| ID | Edge case | From | Result |
|---|---|---|---|
| E10 | A user-typed tx hash settles a ledger entry or a batch cycle without checking it is that payment's transaction | BUG-001 | BUG-001 (`clear-pending`), BUG-002 (`batch clear-pending --tx`); `reconcile` uses its own stored hash: held |
| E11 | The two-user setup's sudoers rule allows any arguments (`--store`, `--db`, `--spool`) | BUG-010 | BUG-010 |
| E12 | Gwei rounding the other way: an amount *under* the cap in wei but over it in gwei | INADEQUACIES #10 | BUG-014 |
| E13 | Flag-looking keystore account names (`-x`, `--unlocked`) | E9 | BUG-015 (cast refuses today) |
| T7 | One negative `eth_getTransactionByHash` after a failed broadcast settles "not paid" | BUG-004 | BUG-004 (serve). CLI multi path re-reads the pending nonce first: held, relies on a fresh `pending` count |
| T8 | The nonce that gets signed comes from the RPC (`pending`) | BUG-004 | BUG-005 (serve reproduced; CLI paths share the root cause) |
| T9 | Several payments that each fit the balance but not together | T3 | BUG-003 (serve); CLI `preflight_all`: held |
| W10 | The engine's `tx.result` decides whether WinSol's own ceilings count a signed payment | BUG-004 | BUG-007 |
| W11 | Address poisoning that matches only the suffix (or only the prefix) | A5 | BUG-008 |
| X7 | A local failure (disk, permissions) after a transaction was published | X1 | BUG-013 |
| X8 | An unknown outcome whose hash is known but never stored | BUG-005 | BUG-006 |
| C8 | Self-paying 1-unit, 1-day plans accepted in bulk (calendar spam) | C3, C6 | BUG-011 |
| D11 | File name shown raw (escape codes, `<ADDR_n>` tokens) in the pick list and "Attached" line | D6, H1 | BUG-016 |
| P14 | A conflicting unit word just outside the C2 fix's ±12-character window | C2 fix | BUG-017 |
| P15 | Planner names a wallet the user never mentioned | M6 | BUG-018 |
| D12 | ZIP-based formats (`.xlsx`) inflated in-process with no size limit | D5 | BUG-019 (`.docx` not run) |
| P16 | Non-ASCII digits as a pick answer | M10 | BUG-020 |
| P17 | Seed phrase in wallet layout (numbered), hex key split by whitespace | M2 | BUG-021 |
| P18 | Fiat amounts phrased with code-before-number or slang | M5 | BUG-022 |
| W12 | A client that stops reading while the bridge writes to it | W2 | BUG-023 |
| W13 | `created_at` in the future (expiry measured from engine time) | A9 | BUG-024 |
| C9 | Random lifecycle sequences vs. charge invariants | C2, C3 | held (`PentestInvariant.t.sol`) |

## Coverage of this round (E → X)

| Section | Tested and held | Bugs | Not run this round |
|---|---|---|---|
| E. Engine policy | Input parsing (amounts, names, addresses, lists, dates), Cedar fail-closed, wei/gwei rounding on the allow side, store validation, store lock, cap loosening needs password (`set-cap`, `remove`, `password change`), `reconcile --accept-reverted` needs password, SQL parameterised | BUG-001, 002, 009, 010, 014, 015 | Unicode normalisation of the policy password (E4) |
| T. Transactions and RPC | Chain id checked and bound into the signed transaction (a lying `eth_chainId` can't redirect to another chain), signed-vs-unsigned byte check and signer recovery, gas ceiling 100k per plain payment, receipt hash validation | BUG-003, 004, 005, 006 | Live Sepolia (no funded keystore), gas spike beyond known #8 |
| B. Batch, recurring, 7702 | Recurring `caps[i]` from the pipeline only tightens (saved caps still apply), mandate fingerprint, `BatchPayer`/`BatchExecutor` access control and value checks, payee gas stipend | BUG-002, 011 | B4 (7702 delegation replaced/revoked), B6 (watchdog killed mid-run) |
| W. WinSol and bridge | Chain id pinned in schema, transfer/batch decode and comparison, canonical encoding, no access lists, contract creation blocked, nonce ledger, expiry re-checked at signing, vault backoff, per-socket type allowlist, token compare, socket modes, sanitizer (controls, bidi, zero-width), manifest/CSP | BUG-007, 008 | W5 vault crypto review, W6 clickjacking (known #7), Playwright run of the real extension (I6) |
| C. Contracts | Hub: access control on every lifecycle call, entry consumed before external calls, `nonReentrant` everywhere, delegation code hash, per-call gas cap, missed periods skipped | BUG-011 | Fuzz/invariant campaign, fee-on-transfer token |
| X. Cross-cutting | No secrets, keystores or keyed RPC URLs tracked; injection model pinned to a commit; rate provider refuses redirects | BUG-012, 013 | X2 clock skew (needs same-user access), X3 `/proc/<pid>/environ` (known #15) |

Sections P, D and H (pipeline, documents, handoff) were out of scope for this round.

## Coverage of the pipeline round (P, D, H)

Scripted planner/reader models stand in for a confused or injected LLM; no live model or network.

| Section | Tested and held | Bugs | Not run this round |
|---|---|---|---|
| P. Chat and LLM | C1 fix (picks cleared at task end), C3 fix for chat turns with no task, payee name/address/ENS grounding, address-token existence, sink payload schema + private temp file + `shell=False` + network allowlist | BUG-017, 018, 020 | C3 with a pending task (pasted text still grounds; the user did paste it, so not kept), live-model prompt injection (P8), secret-scan bypasses (known M2) |
| D. Documents | Candidate `name` cleaned (H1 fix), reader address/amount grounding, suspect-address drop, own-wallet drop, flow policy needs a pick | BUG-016, 019 | PDF render swap (D1), `.docx` bomb, classifier band edges (D7) |
| H. Handoff | Spool claim: `O_NOFOLLOW`, FIFO, `nlink == 1`, 64 KiB limit, copy to `processing/` (engine tests); pipeline payload revalidated in the sink | none | H6 flood |
