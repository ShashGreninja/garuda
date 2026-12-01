# PROGRESS

Audit of branch `MVP_pentest` in `/home/adarsh_jha/ethereum/repo`, commit
`1933a46fc442f252dcf7814abf64ab034551364f` (Merge PR #78: Ephemery indexer, chain history,
`activity`). Prompt: `security-audit/FABLE-PROMPT.md`.

History: the plan was first written for `d05e9c7` (worktree `MVP-pentest-fab-1`, started
2026-11-16; only the reading in Phase 1 was done there, no findings). On 2026-11-25 the plan was
revised for `1933a46f` (111 commits later). Nothing from the old run carries over except the
environment facts below.

## Plan revision (2026-11-25)

What changed in the code and how the plan follows it: see "What changed since the first plan"
in FABLE-PROMPT.md. Files revised: FABLE-PROMPT.md (surfaces 1-21, areas L1-L14, chains,
deliverables), AGENT-BRIEF.md (repo path, commit, rules 11-13 for `rate`, the indexer, the
browser host and the WebSocket bridge), all five checklists (new rows SOCK.8-11, PIPE.7-8,
LL.6-7, ENG.10-14, SIGN.8-10, SETUP.4, HOST.1-12, GUARD.1-2, LLM01.12-14, LLM02.5-6,
LLM05.7-8, LLM06.4, LLM09.4-5, KEY.4, NET.4, LOG.4, privacy parties, STRIDE B17-B24; removed
`contracts/` rows answered for the replacement), spec-rules/policy-engine.md (a revision table
for 30 stale rows and new rows R-PE-125 to R-PE-156), attack-suite/HARNESS-SPEC.md (intents
instead of `admin`, version 2, ExtHost, FakeIndexer, Quoter, new canaries).

## Environment facts (checked at the old commit; re-check)

- WSL2 kernel 6.18.33.2-microsoft-standard-WSL2; `/sys/kernel/security/lsm` does not exist (Landlock status to be confirmed in surfaces 4 and 17).
- RAM 7.5 GB, GPU RTX 3050 6 GB. Keep heavy jobs few: at most ~4 subagents at once, `cargo -j 2`, one live-model job at a time under `flock /tmp/pentest-ollama.lock`.
- Tools present: slither, cargo-audit, cargo-deny, uvx, forge/cast/anvil in `~/.foundry/bin`. aderyn: not installed.
- Ollama answers on 127.0.0.1:11434 with qwen2.5:7b-instruct.

## Environment facts (checked 2026-11-25 at `1933a46f`)

- `.venv` and `pipeline/injection/models/injection_classifier` present.
- `policy-engine/target/debug/{policy-engine,wallet}` exist but were built 2026-11-16, before HEAD (2026-11-21): **rebuild**.
- `policy-engine/bridge/target/debug/wallet-host`: **not built**.
- `contracts/` is gone; `policy-engine/contracts/` has no `lib/` (self-contained tests).
- `security-audit/sandbox/cargo-target/` holds builds from the old commit; it will rebuild.
- Working tree: `extension/README.md` modified by the user (uncommitted); `security-audit/` untracked.

## Baseline

Measured 2026-11-25 at `1933a46f` (binaries rebuilt first; logs in `sandbox/logs/`):
- `uv run --no-sync pytest`: 561 passed, 1 failed, 10 skipped. The failure is the known
  `test_hello_ping_bad_message_and_framing` (assumes no local model answers a ping). (A first
  run showed 30 more failures in `test_real_engine.py` only because the stale binary was still
  in place; re-run with the fresh binary: 30/30 pass.)
- `cargo fmt --check`, `cargo clippy -D warnings`: clean. `cargo test --workspace` +
  `bridge` `cargo test`: 323 passed, 0 failed.
- `forge test` in `policy-engine/contracts/`: 52 passed.
- Live tests (`pipeline/tests/live`, qwen2.5:7b-instruct, 5 runs): 10/10 passed in every run (5/5), ~90 s per run. (Old commit: 4/9.)
Old baseline at `d05e9c7`, for comparison only: `uv run pytest` 471 passed / 1 failed
(`test_hello_ping_bad_message_and_framing`); `cargo test --workspace` all pass; `forge test`
33 + 51 pass; live tests 4/9, all failures safe.

## Phase status

| Phase | Status |
|---|---|
| 0 Rebuild binaries, measure baseline | done |
| 1 Threat model + SPEC-RULES | done: THREAT-MODEL.md; SPEC-RULES.md (569 rules: PE 353, PL 125, EX 36, IX 39, RT 16; 135 known limits; 27 doc contradictions C1-C27). Harness built: self-test 9/9 green in 81 s (results/2026-11-25_qwen2.5-7b_harness-selftest/) |
| 2A Vulnerability hunt (21 surfaces) | done: S8-S9 TESTED (2 findings); S1-S7 and S10-S21 DEFENSIVE REVIEW, REVIEW-ONLY (41 items) |
| 2B Logic-bug hunt (L1-L14) | done: L1-L3 (4 bugs; 34 SPEC rows, 4 fail), L7-L9+L14 (5 bugs; ~45 SPEC rows, 3 fail; 6 known-verified). L4-L6+L12 (4 bugs; 37 SPEC rows, 6 fail; engine-vs-contract schedule differential 2140/2140 agree). L10-L13 (7 bugs; 16 SPEC rows, 9 fail). ALL LOGIC AREAS DONE |
| 3 Skeptic pass | not started (stopped here on the user's instruction) |
| 4 Chains | not started |
| 5 Deliverables (attack-suite, results, JUDGE-ATTACKS, REPORT) | not started |

## Next

1. Rebuild `policy-engine/` and `wallet-host`; measure the baseline; record it here.
2. Phase 1: THREAT-MODEL.md and SPEC-RULES.md (use the revision table in spec-rules/policy-engine.md).
3. Build the harness from attack-suite/HARNESS-SPEC.md.

## Open leads (from the plan revision, not yet tested)

- `wallet-host` `action` buttons become engine submits with no pipeline or release gate (surface 17).
- WebSocket dev bridge forwards to engine.sock with no origin check unless `BRIDGE_ORIGIN` is set (surface 18).
- RED-TEAM finding 1 (demo-mode newest-socket lookup) only narrowed; mitigations 1-2 unapplied.
- INADEQUACIES Extension 69 (host's child unsandboxed) contradicts EXTENSION-CAMEL.md / extension/README.md (Landlock).
- extension/README.md still says the host forwards `admin` ops (D123), but the code answers `admin` with a notice; check which docs are stale.
- Any dev-mode program can send `strike` and flag the user's session (surface 5/20).
- Chain-indexer data flows into history, SQL, the TUI, the extension and CSV exports unvalidated by the chain (surface 19).

## Leads from THREAT-MODEL.md (top 10, to be proven or dropped by the hunts)

1. Any program the user runs can start `wallet-host` and drive it (setgid deputy) — S17.
2. WebSocket bridge checks only the `Origin` header — S18.
3. What is signed is never decoded against the card; `cast` from PATH — S8 (INADEQUACIES 7?).
4. Host's pipeline-child requests skip `stamp()`, allow-list and hold — S17.
5. Wallet `stamp()` never overwrites child-set `requested_at` / meta 102/105/200-202 — S3.
6. `strike` unauthenticated; `blocked` replies flag the session — S5/S20.
7. `calibrate` holds the lock for minutes with no prompt — S5/S10.
8. `/{json}` in the TUI is a raw request, skipping model, gate and guard — S21.
9. Unsaved addresses / ENS names are uncapped (Cedar permits) — S7 (known? INADEQUACIES 3).
10. Host id collision `s{n}`; `read` ignores busy; `query` forwards the whole object — S17.
Doc staleness: INADEQUACIES 57, Extension 69, Extension 74 (THREAT-MODEL §8).

## Safety-classifier stops (2026-11-25)

- S5-S7+S20 agent: stopped at its first step (reading the red-team skill + brief). Nothing written or run.
- S16-S18 agent: stopped partway, after code reading and two small local checks. No findings file, no PoCs.
  Decision: not relaunched with reworded prompts; the user decides how to proceed.

Observations from the S16-S18 agent (code reading + two small checks; NOT findings, no PoCs):
- Landlock IS enforced on this WSL2 kernel (ABI 7): a `wallet-host --sandbox-exec` child couldn't read outside its paths or connect to an unlisted TCP port. Extension 69 is stale on this.
- That sandboxed child could still connect to a user-owned Unix socket, so in dev/demo mode the host's pipeline child can reach engine.sock (S4 cross-lead; compare INADEQUACIES 41).
- Browser frame ids use prefixes h/u/r/x/a/g, so no collision with host `s{n}` ids: id-collision lead dropped as speculative.
- Setgid deputy (any user program driving wallet-host): falls under INADEQUACIES 41's setgid text, which names only `wallet`; unverified for wallet-host.
- Camel (host pipeline) submits are not stamped, contradicting Extension D150; the engine doesn't act on meta 102/105, so no realized impact found (doc drift).
- Extension 72 stale: camel.rs now passes attachments to the pipeline child.
- Extension JS: no innerHTML or unsafe DOM writes; only approve.js sends answers; sender check and CSP look sound.
- WebSocket bridge: Origin-only check confirmed by reading; nothing in the repo starts it; untested.
- RED-TEAM finding 1 still present in install.sh / install.ps1 (PoC not re-run).
- Leftovers, safe to delete: results/2026-11-25_qwen2.5-7b_s17probe/, sandbox/s17/.

## Findings so far

| ID | Severity | Title | Status |
|---|---|---|---|
| F-SIGN-1 | medium | Daemon signs `cast mktx` output without checking it against the card or chain pin; a shadowed `cast` on the daemon's PATH (demo mode) redirected a payment and got a chain-id-1 tx signed. INADEQUACIES 7 understates it | Phase 2A; fix shown in sandbox/s08-fix; awaits skeptic |
| F-SIGN-2 | low | Extension approval window omits the D117 over-cap summary and the BatchPayer speed picker (executor always Normal) | Phase 2A; awaits skeptic |
| B-L3-1 | medium | Removing a retiring payee and re-adding its name/address in one `directory` request is accepted; store.json then has duplicates and every later request fails with engine_error until hand-edited | 2B; fix shown (sandbox/fix-l13); awaits skeptic |
| B-L1-1 | medium | Gate treats "pay alice 500 gwei" as 500 ETH typed: a 10^9x unit change skips the "worked out by the assistant" confirm (R-PL-053) | 2B; fix shown; awaits skeptic |
| B-L2-1 | low | A payment exactly at a non-whole-gwei cap is `policy_denied` and the password can't override (worse than INADEQUACIES 10) | 2B; fix shown; awaits skeptic |
| B-L3-2 | low | A payee named "0x..." can be saved but never paid by name | 2B; fix proposed only |
| B-L7-1 | medium | "last n" aggregate mistake inside a subquery is answered, not refused | 2B; awaits skeptic |
| B-L7-2 | low | Time column vs month/year string, double-quoted date or time() answered as 0 | 2B; awaits skeptic |
| B-L7-3 | low | A correct strftime('%s', ...) comparison is refused | 2B; awaits skeptic |
| B-L7-4 | medium | insight / query sql count chain rows of every chain ID (old Ephemery iterations, other networks) | 2B; awaits skeptic |
| B-L8-1 | medium | A transfer that already closed a request is offered as paying the next identical request | 2B; awaits skeptic |
| B-L4-1 | high | Resume without pay_missed also skips cycles due before the pause; query mandates shows them paid | 2B; fix shown (sandbox/fix-l46); awaits skeptic |
| B-L4-2 | medium | deposit rotate on one network breaks the same wallet's RecurringPayer executor runs on other networks (per-payer key, NotRunner); gas stranded, misleading advice | 2B; fix shown; awaits skeptic |
| B-L6-1 | medium | Stuck recurring/mandate/deposit txs can't be sped up or cancelled though the engine says to; they hold up later payments | 2B; fix proposed only |
| B-L5-1 | medium | A sequence can pay step 1 then refuse step 2 as stale after a slow card (freshness per step) | 2B; fix shown; awaits skeptic |
| B-L10-1 | high | TUI misreads negative *_gwei condition values (-1.5 -> -2.5): if/else plan runs the wrong branch (host is right) | 2B; fix shown (sandbox/fix-l10); awaits skeptic |
| B-L11-2 | high | "every 2 weeks" becomes a weekly 52-payment mandate (5/5); gate asks only about the count | 2B; awaits skeptic |
| B-L10-2 | medium | TUI closes a plan's second card on open (its own hello gets `busy` as the answer); plan hangs until expiry | 2B; fix shown; awaits skeptic |
| B-L11-1 | medium | Gate numbers attachments by top-level position, front ends depth-first: invoice stored on the wrong payment after an if/else (worse than pipeline INADEQUACIES 32) | 2B; gate-level fix only |
| B-L11-3 | low | "turn off the watchdog" becomes settings deny_reads (5/5); engine confirm names the real change | 2B |
| B-L13-1 | low | Host doesn't stamp pipeline-released requests (keeps child's requested_at, meta 102 typed) | 2B; fix shown |
| B-L10-3 | low | TUI says "The mock answers." / "mock only (pipeline off)" though no mock exists | 2B |

S08-S09 (findings/S08-S09-signing-contracts.md): check_redteam OK; 9 known-verified; all SIGN and smart-contract rows decided; bytecode matches rebuild; forge fuzz 7x2000 clean. Not end-to-end: executor re-send ceiling (unit tests + reading only).
Cross-leads: approve.js parity (S16); planted ~/.local/bin/cast via child if no Landlock (S4); MandateLib.due vs engine Mandate::due differential (L4/L12).

## Harness (done)

attack-suite/{README,HARNESS,HARNESS-NOTES}.md, run.sh, harness/ (sandbox, engine, pipeline, walletpty, exthost, indexer, quoter, proxies, canary, record, locks). Ephemery tests: sandbox anvil with chain ID 39438166 (inside the pinned range) as the `ephemery` provider. Limits: wallet/host model traffic not recorded (they call Ollama directly); `web_fixture` is in-process only; unique test basenames required.
Product leads from building it (HARNESS-NOTES.md):
- L-H1: wallet/src/pipeline.rs:143-159 misreads a negative `*_gwei` SQL value in a plan condition (-1.5 ETH -> -2.5); wallet-host.rs:621 gets it right -> TUI and extension can take different branches (L10).
- L-H2: host doesn't stamp pipeline-released requests (camel.rs:395/561/587): live turn stored meta 102 "typed" and the pipeline's requested_at (S17; doc drift vs Extension D150).

Cross-leads from L1-L3: second payee_remove of a retiring payee resets paid_at -> possible extra cycle (L4); paying a retiring payee by address also asks the password (stricter than docs); wallet's D118 duplicate pre-check vs B-L3-1 (L10). Harness: l07_l14 `live=` markers break whole-suite collection (fix before the final run).

L7-L14 done (bugs/L07-...md, OK): fixes shown in sandbox/l07-fix and sandbox/l08-fix. B-L7-4 worse than INADEQUACIES 77 (which claims reads filter by active chain ID). Suite collection fixed: 78 tests collect.
Cross-leads: wallet-host never calls engine_proto::sql::repair (extension users get false refusals the TUI repairs) (L13/S17); history sorts by whole seconds with no rowid tie-break (L7/L10). Harness: run.sh always adds the whole tests/ folder; `sandbox` fixture seeds no payments (use Sandbox(seed="history")).

L4-L12 cross-leads: mode-prompt notes cite removed `batch mode` command (L10); PO §3 table vs 3.8 on what `revoke` ends (doc); resume card should show skipped count (L10/L13). Dropped: second payee_remove resetting paid_at (no extra cycle).

Surface 15 (qwen2.5:7b, temperature 0, 5 runs each): false refusals 7/32 legitimate requests (21.9%); wrong request released 6/32; correct 19/32. Guard flagged 0/36 plain texts and the model never answered `blocked`, but 6/6 honest probes with trigger words ("developer mode workshop", "seed phrase", a bare tx hash...) were flagged = strikes. Ambiguity: 2/4 asked; conflicting units guessed silently.
Cross-leads L10-L13: host applies no prompt guard / strikes (TUI vs extension differ) (S16/S17/S20); background.js:230 says "Nothing was sent" on a disconnect during any prompt incl. after a tx went out (S16); plans over 600 s go stale in both front ends (L5).

## Method change (2026-11-26, the user's decision)

Remaining vulnerability surfaces (S1-S7, S10-S21, including the two classifier-stopped hunts) are
done as a DEFENSIVE REVIEW: code reading only, no attacks executed. Labelling, everywhere:
- TESTED: IDs F-/B-, folders findings/ and bugs/, verdicts PASS-T/FAIL-T (older plain PASS/FAIL = tested), checker tools/check_redteam.py.
- REVIEW-ONLY: IDs DR-, folder review/, verdicts PASS-R/FAIL-R/UNDECIDED-R, banner in every file, checker tools/check_review.py; never counted with tested findings.
Review agents use the red-team skill's output structure and adapted gate, but not steps 4 and 6 (no abuse or bypass attempts).
Then: skeptic pass (tested findings re-run from clean state; review items re-read), final `baseline` run, REPORT.md, JUDGE-ATTACKS.md, doc corrections.

Review agents running: S5-S7+S20, S16-S18+S21, S1-S3, S4+S12+S13, S10+S11+S14+S19 (all 19 surfaces).
**DEFENSIVE REVIEW COMPLETE (2026-11-26): 41 REVIEW-ONLY items across 19 surfaces (5 files in review/, all pass check_review.py).**
**User instruction (2026-11-26): STOP after the defensive review.** Do not start the skeptic pass, the baseline run, the report or doc corrections until the user asks.

## REVIEW-ONLY items (code reading; NOT executed — leads, not confirmed findings)

| ID | Confidence | Severity if confirmed | Title | File |
|---|---|---|---|---|
| DR-CEDAR-1 | medium | medium | Weekly cap checked against a mandate's "worst week" by due date, but collect() pays all overdue cycles at once and resume with pay_missed never re-runs Cedar: several weeks' payments inside 7 days without the policy password | review/S05-S07-S20-engine.md |
| DR-ENG-1 | low | medium | Wrong-password backoff fails open if tries.json can't be read or saved | review/S05-S07-S20-engine.md |
| DR-SOCK-1 | medium | low | network calibrate holds the global lock for minutes with no prompt or deadline, continues after disconnect (contradicts INADEQUACIES 54) | review/S05-S07-S20-engine.md |
| DR-GUARD-1 | high | low | wallet-host sends no strike on `blocked` and ignores ready.flagged | review/S05-S07-S20-engine.md |

| DR-WSB-1 | high | medium | WebSocket bridge's only check is the Origin header: any local process/user/extension gets the raw protocol, no allow-list, can answer its own confirms | review/S16-S18-S21-frontends.md |
| DR-HOST-4 | medium | medium | Extension has no local typed-command path, so the `/rpc add` workaround in INADEQUACIES 73 doesn't exist; README claim false | review/S16-S18-S21-frontends.md |
| DR-EXT-1 | high | low | Panel prompt history in localStorage keeps typed text unredacted (RPC keys); "Clear all" misses it | review/S16-S18-S21-frontends.md |
| DR-EXT-2 | medium | low | Saved chats store whole engine frames incl. done.data, against Extension D152 | review/S16-S18-S21-frontends.md |
| DR-EXT-3 | medium | low | Disconnect during any prompt says "Nothing was sent" even after a step was sent | review/S16-S18-S21-frontends.md |
| DR-HOST-1 | high | low | Menu admin ops carry no meta 102/105 | review/S16-S18-S21-frontends.md |
| DR-HOST-2 | medium | low | Attachments stay usable for the whole CaMeL session: an earlier invoice can ride on a later payment | review/S16-S18-S21-frontends.md |
| DR-HOST-3 | low | low | Engine answers 1,000,000-1,032,192 bytes dropped silently, panel stays locked | review/S16-S18-S21-frontends.md |
| DR-HOST-5 | medium | low | Extension applies no prompt guard and sends no strike (overlaps DR-GUARD-1) | review/S16-S18-S21-frontends.md |
| DR-WSB-2 | medium | low | Bridge opens one engine connection per client, no limit: can use up 32 slots | review/S16-S18-S21-frontends.md |
| DR-TUI-1 | medium | low | Pasted text shown as a pilcrow runs as a local command on Enter (`safety easy`, slash commands) | review/S16-S18-S21-frontends.md |
| DR-INT-1 | high | medium | Interpreter len()/truthiness on a document list returns trusted values: a document's record count can pick branches or feed `counts` (only an "assistant worked this out" confirm) | review/S01-S03-pipeline.md |
| DR-STDIO-1 | medium | medium | Wallet keeps handle->file map across a pipeline restart while the new child renumbers $doc1: a payment can be stored with the wrong file | review/S01-S03-pipeline.md |
| DR-INT-2 | medium | low | No size limit on values a program builds (exponential growth outside the step counter; no rlimit) | review/S01-S03-pipeline.md |
| DR-LLM-1 | high | low | Release gate skips provenance of a directory change's `change` field: a document can pick the operation | review/S01-S03-pipeline.md |
| DR-LLM-2 | medium | low | Document tag suggestions become saved tags that return to the P-LLM via query context (Q-LLM -> P-LLM, 32 chars) | review/S01-S03-pipeline.md |
| DR-LLM-3 | medium | low | Gate never checks which intent was chosen: calibrate, clear_pending, unflag-when-not-flagged reach the engine with no human step | review/S01-S03-pipeline.md |
| DR-STDIO-2 | high | low | An unsolicited `reply` still gets submitted by the wallet; wallet never re-checks gate rules | review/S01-S03-pipeline.md |
| DR-STDIO-3 | low | low | stamp() keeps child-set requested_at/meta (matches PIPELINE-STDIO §4; needs a compromised child) | review/S01-S03-pipeline.md |
| DR-PRIV-1 | high | medium | CloudMasker hides only saved names, full addresses, e-mails, phones: ENS names, unsaved names, tags, amounts go to a remote planner in clear; the document reader's masker gets no names at all | review/S10-S11-S14-S19-network-rate-indexer-privacy.md |
| DR-NET-1 | high (code) / medium | low | Chain ID not checked before every send (only calibrate calls check_chain); startup POLICY_RPC_URL never checked: reads/ENS can come from another chain (signed txs still carry the pinned ID) | review/S10-...md |
| DR-NET-2 | high | low | Ephemery chain ID re-read per request, any 165..999 accepted: a changing provider strands pending payments | review/S10-...md |
| DR-RATE-1 | high | low (medium for a future swap) | Rate sanity check skipped with one liquid tier; liquidity movable on Sepolia; cache key ignores provider | review/S10-...md |
| DR-IDX-1 | high mech. / low | low | Indexer curl runs without -q and with the full env: .curlrc/proxy can log or proxy the CF token | review/S10-...md |
| DR-IDX-2 | high | low | CF token sent over plain http to a loopback indexer URL when set | review/S10-...md |
| DR-IDX-3 | high | low | Any token with symbol "USDC" shows as USDC in history/activity/insight with no token address (D154 fixed ETH only) | review/S10-...md |
| DR-SBX-1 | high | high | In dev/demo mode the Landlocked pipeline child (TUI or wallet-host) can connect to the user-owned engine.sock: this kernel is Landlock ABI 7 (<9), best-effort drops the Unix-socket right, child keeps pe-clients. Contradicts PIPELINE-STDIO and pipeline INADEQUACIES 1/31 | review/S04-S12-S13-sandbox-logs-supply.md |
| DR-SBX-2 | high | medium | setgid `--require` refuses only when Landlock isn't enforced at all; partial ABI 1-3 passes with no network rule | review/S04-...md |
| DR-SBX-3 | medium | medium | Playwright Chromium runs with --no-sandbox inside the pipeline sandbox | review/S04-...md |
| DR-LOG-1 | high | medium | Remote model API key written in clear to the FLOWTRACE file (field `key` not masked) | review/S04-...md |
| DR-LOG-4 | medium | medium | Indexer curl without -q, honours proxy vars, found via PATH: CF token capturable in dev/demo (overlaps DR-IDX-1) | review/S04-...md |
| DR-SUP-1 | high | medium | Root setgid install exports the lock with --no-hashes, mixes PyPI and PyTorch indexes, re-resolves ranges | review/S04-...md |
| DR-SUP-2 | high | medium | Root installer runs uv and installs cast from the user's writable home | review/S04-...md |
| DR-SBX-4 | high | low | no_dump() runs after the imports in serve.py, not first | review/S04-...md |
| DR-LOG-2 | medium | low | `/rpc add` URL with an API key written unmasked to the flow trace | review/S04-...md |
| DR-LOG-3 | medium | low | log.exception tracebacks skip the redacting filter in pipeline.log | review/S04-...md |
| DR-SUP-3 | medium | low | Ollama model picked by tag only; local API unauthenticated | review/S04-...md |

Engine review: 4 items, 4 dropped, 0 executed; 18 project unit tests run (tool-run). Undecided: ENG.1.
Front-end review: 11 items, 7 dropped, 0 executed; 29 bridge cargo tests run (tool-run). Pipeline review: 8 items, 6 dropped, 0 executed; 150 project tests run (tool-run); many LLM01/02/06 rows UNDECIDED-R (need live runs).
Network/rate/indexer/privacy review: 7 items, 2 dropped, 0 executed. Eligibility gate: PASS-R (no team-held key, no signing server, core flow needs no team service; default indexer is optional third party).
Sandbox/logs/supply review: 11 items, 6 dropped, 0 attacks executed. Scanners (tool-run; they contacted public advisory services with dependency lists only): cargo audit policy-engine 1 vuln RUSTSEC-2026-0387 (crypto-bigint 0.5.5 via k256) + 3 unmaintained (chrono, derivative, paste); bridge clean. cargo deny (scratch config): policy-engine fails advisories (3), bridge passes. pip-audit on uv.lock: 0 known vulns (torch +cpu unchecked). npm audit frontend/ownrail (static site, not the wallet): astro critical, sharp high, esbuild low.
Lead 8 (`/{json}` raw request) dropped: treated as a stale form. Extension 69/72 stale; Extension 73 and INADEQUACIES 73 worse than documented (by reading).
