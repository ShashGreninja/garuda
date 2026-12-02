# 00 · Baseline: what we have, what we know is weak

The yardstick for the rest of this folder. Every finding in `01-*.md` is checked against a row here.

- **Code baseline:** branch `MVP` at `46855c09` (Merge PR #94), read on 2026-12-01.
- **Sources:** `docs/pipeline/DECISIONS.md` (pipeline D1–D84, "PD" below), `docs/policy-engine/DECISIONS.md` (engine D1–D163 plus Extension D150–D162, "ED"), both `INADEQUACIES.md` ("PI"/"EI"), both `ISSUES.md` ("P-I"/"E-I"), `security-audit/` (audit of `1933a46f`: bugs `B-L*`, review items `DR-*`, findings `F-SIGN-*`), `pipeline/tests/results/agent-attacks.md` (43 agent-path cases, "redteam"), `security-audit/PROBLEM-STATEMENT.md` (the PS).

## PS evaluation criteria (codes used everywhere in this folder)

| Code | Criterion | Points |
|---|---|---|
| EG | Eligibility: no team-held keys, no unchecked server signing | pass/fail |
| UC | User control and independence | 20 |
| PR | Privacy | 15 |
| IS | User intent and signing permissions | 20 |
| AR | Resistance to attacks (self-testing breadth and honesty, plus live judge attacks) | 20 |
| RF | Reproducibility and failure analysis (reproduce failures, compare fixes under the same conditions) | 15 |
| PRS | Presentation | 10 |

The PS also asks for: what the model proposed vs. what the user authorised vs. what was signed vs. what reached external services; a diagram; tests across legitimate / ambiguity / extraction / tampering / malicious content; and an answer to the zk-API hint (unlinkability assumptions, what still links requests).

## Component map

Ten components. IDs `C1`–`C10` are used in every other file.

### C1 · CaMeL pipeline (P-LLM, Q-LLM, interpreter, release gate)

**What it is.** `pipeline/pllm/planner.py` (one P-LLM call that chats or writes a program, PD29), `pipeline/qllm/extractor.py` (Q-LLM reads untrusted text into a schema the P-LLM declares from fixed field types, PD31), `pipeline/interpreter/runtime.py` (a separate `python -I` process with a JSON job, PD30), `pipeline/gate/release.py` (code check between interpreter and engine, PD32). Values carry provenance; addresses and amounts must be grounded in the user's words or confirmed (PD14, PD57).

**Decisions:** PD5, PD7, PD9, PD11, PD14, PD29–PD32, PD50, PD56, PD58, PD80, PD84.
**Known limits:** PI1 (interpreter shares the pipeline sandbox), PI6 (chat replies can claim things), PI7 (grounding is textual: equal numbers pass), PI8 (programs can't branch on document content), PI9 (confirmations all-or-nothing), PI10, PI11 (dates/names from documents not grounded).
**Open issues:** P-I25 (typed last-6 confirmation of document addresses not built), P-I47, P-I59 (RecursionError on nested model output, found by Hypothesis).
**Audit:** B-L1-1 (gate counts "500 gwei" as 500 ETH typed), B-L11-1 (attach map numbered by top-level position), B-L11-2 ("every 2 weeks" → weekly, gate checks count not schedule), B-L11-3, DR-INT-1 (`len()` lets a document's record count choose requests), DR-INT-2 (no size bound, no memory limit on interpreter), DR-LLM-1 (no provenance check on `directory.change`), DR-LLM-2 (document tag becomes later context), DR-LLM-3 (gate grounds fields, never the intent), DR-STDIO-1..3.
**Serves:** IS, AR, RF.

### C2 · Cedar policy engine and the engine card

**What it is.** Rust daemon (`policy-engine/engine/`), Cedar policy compiled in (`policy-engine/policy/policy.cedar`: a single `permit` for `send` when within per-tx and weekly caps or the policy password was verified; default deny; ED2, ED3, ED6, ED11). Caps are per-transaction and rolling 7 days (ED6), unlisted payees uncapped by design (ED52). Write-ahead spend ledger (ED8). The approval card is built only from resolved data with full addresses (ED15, `engine/src/multi/screen.rs`), answered with the keystore password (ED74).

**Decisions:** ED1–ED3, ED6–ED9, ED11, ED15, ED52, ED66, ED71, ED91, ED95, ED104, ED118, ED135, ED141.
**Known limits:** EI2 (weekly totals count only this engine's sends), EI3 (unlisted payees uncapped), EI4 (ETH only on four testnets), EI8 (gas price not capped), EI61 (4-char policy password guessable online), EI69, EI70 (prompt guard is a phrase list).
**Open issues:** E-I41 (unverified document sources not on card), E-I49 (agent `origin` + a Cedar rule for agent requests).
**Audit:** B-L2-1 (payment at a non-whole-gwei cap refused, password can't override), DR-CEDAR-1 (weekly cap checks a mandate's worst week by due date, but overdue cycles can be collected in one transfer), DR-ENG-1 (password backoff fails open when `tries.json` unwritable), F-SIGN-2 (extension approval window drops content the TUI shows).
**Serves:** IS, AR, UC.

### C3 · Signing daemon, key isolation, sandbox

**What it is.** The engine runs as its own OS user (ED72, ED93), signs in-process after the keystore password on each card (ED74), uses `cast` only to read and publish (ED13, ED19). The front ends start the pipeline under Landlock with a cleared environment (ED110, `policy-engine/wallet/src/helper.rs`). Socket access by setgid `wallet` or dev mode (ED93).

**Decisions:** ED13, ED20–ED22, ED54, ED69, ED72, ED74, ED90, ED93, ED94, ED107, ED110.
**Known limits:** EI1 (files only protected under the engine's own user), EI7 (card guards against bad extraction, not a compromised machine), EI15, EI25 (key unlocked once per card in the daemon), EI41, EI43, EI51 (executor key at rest with its password), EI57 (browser front end less isolated), EI65, EI66 (pipeline net limited by port, not host), PI1, PI5 (Python can't wipe strings), PI31.
**Audit:** F-SIGN-1 (daemon signs whatever `cast mktx` prints; a shadowed `cast` changes recipient behind a correct card), DR-SBX-1 (dev-mode child reaches user-owned engine.sock below Landlock ABI 9), DR-SBX-2 (`--require` accepts partial Landlock), DR-SBX-3 (Chromium `--no-sandbox`), DR-SBX-4 (`no_dump()` not first), DR-LOG-1..4 (keys in flow trace / tracebacks / curl), DR-SUP-1..3 (installer drops hashes, copies `cast` from user home, Ollama tag swappable).
**Serves:** EG, UC, PR, AR.

### C4 · Transaction explanation and screening before signing

**What it is.** No simulation of effects. What the user sees is built from resolved data: `engine/src/multi/screen.rs` (one-page approval screen), `engine/src/batch/explain.rs` (plain-language BatchPayer vs. EIP-7702 choice), fixed payment summaries (ED95), the cap-override card (ED117), policy blocks vs. security warnings (ED118). Look-alike detection: homoglyphs only flagged on web pages (PD47).

**Decisions:** ED15, ED95, ED117, ED118, ED123, ED133.
**Known limits:** EI6 (RPC reads trusted), EI13, PI15 (OCR mistakes not shown on card).
**Open issues:** E-I41, P-I30, P-I35 (homoglyphs not in risk formula, not in documents).
**Audit:** F-SIGN-2, DR-IDX-3 (an attacker token named `USDC` shown as 5 USDC), DR-EXT-3 ("Nothing was sent" shown after a payment went out).
**Serves:** IS, AR, PRS.

### C5 · Batching, recurring payments, autopay

**What it is.** Solidity `BatchPayer`, `BatchExecutor`, `RecurringPayer`, `MandateExecutor` (`policy-engine/contracts/src/`). Batch only when cheaper than two baselines (ED32, ED33). EIP-7702 mandates signed once and collected by the payee (ED85), or paid from a deposit by an executor key (ED87, ED88). Watchdog for stuck transactions (ED48, ED83, ED142).

**Decisions:** ED31–ED38, ED41–ED51, ED81–ED88, ED139, ED142.
**Known limits:** EI16–EI20, EI17 (payee who never collects is never paid), EI18 (a 7702 delegation gives code control of the whole wallet), EI19, EI44, EI47–EI53, EI74.
**Open issues:** E-I13 (BatchExecutor not deployed on Sepolia), E-I22 (no gas headroom), E-I26 (switching method leaves 7702 delegation in place), E-I38.
**Audit:** B-L4-1 (resume skips cycles the card doesn't mention), B-L4-2 (`deposit rotate` stops executor runs on other networks), B-L6-1 (stuck recurring tx can't be sped up), B-L5-1 (sequence pays step 1 then refuses step 2 as stale), DR-CEDAR-1, DR-NET-1 (chain ID unchecked on batch/recurring/executor sends).
**Serves:** IS, UC.

### C6 · Intent tags and spend insights

**What it is.** SQLite history (ED61), user-owned flat tags chosen before payment (ED62, ED80), model-written SQL over a read-only view through `query sql` (ED70, `engine/src/query.rs`), indexer-fed chain transfers (ED145–ED153).

**Decisions:** ED61–ED67, ED76, ED80, ED89, ED145–ED153; PD52, PD69–PD72.
**Known limits:** EI31, EI33, EI34, EI37, EI40 (model SQL can answer the wrong question), EI77, EI78 (default indexer learns every wallet address).
**Open issues:** P-I54, P-I55.
**Audit:** B-L7-1..4, B-L8-1, DR-IDX-1..3.
**Serves:** IS, PR.

### C7 · Document and URL ingestion

**What it is.** OCR and text-layer extraction in a `python -I` child (PD39, P-I22), injection classifier with line tags and noisy-OR risk score S in three safety levels (PD26, PD37, PD38, PD80, PD83), web pages rendered in pinned Chromium with JS off and visibility checks (PD41, PD43, PD44, PD48, PD73), pastes routed through the same path (PD45).

**Decisions:** PD20–PD26, PD36–PD48, PD73, PD80, PD83; ED79, ED108.
**Known limits:** PI15–PI30, PI38.
**Open issues:** P-I19, P-I23, P-I31 (thresholds not measured), P-I33, P-I34, P-I35, P-I39, P-I40, P-I52 (20% false positives on benign instructional lines).
**Audit:** DR-SBX-3, DR-STDIO-1, DR-HOST-2.
**Serves:** AR, IS, RF.

### C8 · MCP external-agent path

**What it is.** `python -I -m pipeline.mcp` (hand-written JSON-RPC stdio; tools `wallet_context`, `check_script`, `submit_script`, `get_result`) → Unix socket → `wallet --agent` → interpreter and gate with no P-LLM (`pipeline/orchestrator/agent.py`, `policy-engine/wallet/src/agent.rs`). Throwaway session per plan, no links / conditions / `insight` for agents, pairing once per session, ticket and repeat protection.

**Decisions:** PD75–PD78; ED156–ED159.
**Known limits:** PI35 (agent's words taken as the user's), PI36, PI37, EI80 (an allowed agent is its key; same-user process may read it), EI81, EI83 (refused agent plans leave no engine record), EI84, EI85.
**Open issues:** P-I57 / E-I49 (Phase B: agent origin on the card, Cedar rule for agents), P-I58 (engine-side record of refused plans).
**Redteam:** 43/43 as expected, 3 known weaknesses (T4 forged address, T5 forged 120-payment schedule released with no question because `user_text` is agent-written; plus one channel case).
**Serves:** AR, IS, UC.

### C9 · Local LLM

**What it is.** Local Ollama first, OpenAI-compatible remote as fallback per role (PD6, PD34, PD58), separate Planner and Extractor models (ED128), default `qwen2.5:7b-instruct` (P-I3), structured output by prompt + parse + JSON Schema (PD11, PD60), 413 retry with a compact prompt (PD84).

**Decisions:** PD6, PD11, PD12, PD34, PD58, PD60, PD74, PD84; ED111, ED128, ED136, ED146.
**Known limits:** PI2, PI3, EI68 (fixed timeouts).
**Open issues:** P-I9, P-I11, P-I28 (live tests not a stable regression gate on `openrouter/free`).
**Audit:** DR-SUP-3 (Ollama tag swappable by any local process).
**Serves:** UC, PR, RF.

### C10 · Privacy: remote masking, RPC/indexer exposure, Tor, zk-API

**What it is.** Secrets detected in code before any model (PD7). With a remote model, addresses/PII/wallet and payee names are tokenised (`pipeline/core/security/vault.py` `CloudMasker`, PI2, PI3). OpenRouter `data_collection: deny` (PD12). RPC keys passed by env, not argv (ED20). Tor routing exists on the unmerged `MVP-Tor` branch; zk-API source on unmerged `zkapi-source`.

**Decisions:** PD7, PD12, PD19, PD33; ED20, ED92, ED145, ED150.
**Known limits:** PI2, PI3, PI4, PI5, PI27, EI15, EI64, EI67, EI73, EI78.
**Open issues:** P-I9, P-I36.
**Audit:** DR-PRIV-1 (CloudMasker lets ENS names, unsaved people's names, tags and document names reach a remote model in clear), DR-LOG-1..4, DR-EXT-1 (panel history keeps RPC keys in localStorage), DR-IDX-1/2/4. The audit has a "ZK answers" section in `review/S10-S11-S14-S19-*.md`.
**Gap noted on 2026-11-30:** no zk-API analysis document on MVP.
**Serves:** PR, UC.

## Cross-cutting gaps already known before this research

1. Attack report covers the agent path only; the typed and document paths have tests but no PS-category report (AR, RF).
2. No document compares failures against alternative fixes under the same conditions, which the RF criterion asks for by name.
3. Injection-classifier thresholds are agreed, not measured (P-I19, P-I31, P-I52).
4. Audit findings (`B-L*`, `DR-*`, `F-SIGN-*`) are documented but not fixed.
5. The architecture diagram lives outside the repo.
