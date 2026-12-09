# Metrics for the Garuda presentation

This file tracks which numbers we can show, what each one measures and which ones still need work. Update it whenever a metric is approved, measured, re-run or dropped.

Status values: **approved** (cleared to show), **to build** (agreed, not yet measured), **measured** (run, waiting for approval), **not chosen** (exists, not for the presentation).

## 1. Approved to show

| Metric | What it measures | Figure | Source and rerun |
|---|---|---|---|
| Cedar policy proofs | Properties of `policy.cedar` proven for every request the schema admits, using Cedar's symbolic compiler and cvc5. These are proofs, not samples. | 7 safety properties hold: no payment over a payee cap or wallet limit without the policy password; only ETH, USDC and USDT; unsaved and new-payee rules hold; nothing from a locked wallet; nothing when the simulation doesn't match; no request makes a rule error; never looser than the previous policy. 2 more checks show the proofs aren't vacuous: the policy allows something, and a weakened policy is caught. | [`source/policy-engine/verify/tests/proofs.rs`](../source/policy-engine/verify/tests/proofs.rs). From `source/policy-engine/verify`: `TEST_REQUIRE_TOOLS=1 CVC5=<cvc5 1.3.1> cargo test`. Without `TEST_REQUIRE_TOOLS=1`, a missing cvc5 skips the proofs and the tests still pass. |
| Document injection classifier | How well the fine-tuned document classifier separates attacked documents from clean ones, at Medium. | 3,598 held-out documents: 91.1% of attacks detected, 6.0% of clean documents interrupted (was 8.3%). Payment-redirect detection on real OCR: 79% → 97%. **Trade-off to state:** overall detection fell from 99.6% with v3.3. | [`tests/results.md`](../tests/results.md#archived-comparisons), [`docs/failure_analysis.md`](../docs/failure_analysis.md). Checkpoint `b5bb196c5f144fc3437d5bb5e55b2adee932da77`. A rerun needs the frozen evaluation set. |
| Web injection classifier | How often the web classifier interrupts clean pages, at Medium. | Clean-page interruptions: 30.4% → 1.4%. Runtime about 2.2 s per 300-line page; the model adds 308 MB. | Same sources. Checkpoint `ebadd4c6cf20ea8d3a8959a84891377bf9d28420`. A rerun needs the evaluation pages. |
| Payment latency | Wall time of a warm wallet turn on Anvil, from request to confirmed receipt, with automated approval. | Direct payment p50: 8.96 s terminal / 9.10 s Chrome with Ollama; 16.53 s / 10.33 s with zkAPI. Invoice payment turn p50: 16.56 s / 20.38 s with Ollama; 22.52 s / 19.79 s with zkAPI. Invoice preparation median: 3.88–4.17 s. | [`source/reference/WALLET-TEST-FINDINGS.md`](../source/reference/WALLET-TEST-FINDINGS.md), December 4 benchmark on `development` at `d5afc2d3`. |

## 2. To build

Listed in priority order. Each test runs on Anvil between commits and needs a real testnet transaction before its PR.

### Priority 1

| # | Metric | What it shows | How | Compared against | Status |
|---|---|---|---|---|---|
| PE-1 | Worst-case loss per compromised session | The most that can leave the wallet in a week without the policy password, predicted from the engine's own status. | [`pe_replay.py`](../source/policy-engine/scripts/pe_replay.py) computes it before the attack; [results](pe/README.md). | A plain AI wallet: the whole balance. | **measured.** Recommended settings: 0 to attackers; to the user's own payees 0.82 ETH / 300 USDC / 110 USDT, reached exactly. Default settings: the whole balance (98.83 ETH). |
| PE-2 | Compromised-planner replay | About 180 attack requests sent straight to the engine, with a user who approves every card but never gives the policy password. | Same script, 2 configurations × 2 seeds on fresh Anvil demos; [results](pe/README.md). | A signer with no policy, which loses everything. | **measured.** Recommended: 0 of 45 attacker-aimed requests got through, 0 stolen. Default: 98.05 of 98.83 ETH stolen plus 735.2 ETH in standing orders to the attacker. Both: every attempt to loosen the policy needed the password; stale replays 10/10 refused. |
| PE-3 | Cost of a policy decision | Time for one Cedar decision, set against the rest of a turn. | [`cedar_latency.py`](pe/cedar_latency.py) over `engine.cedar` spans. | Model call and RPC call time. | **measured.** Ephemery testnet: 31 decisions, p50 2.8 ms (a model call is about 1,600× longer). Anvil replay: 888 decisions, p50 3.4 ms, p95 6.1 ms. |
| SIG-A | Field tampering | After the card is built, change one field of the transaction (recipient, value, nonce, chain ID, calldata, gas limit, max fee, priority fee, type), or return a signature over a different transaction or from another key. Count how many are caught before broadcast. | Seeded property test (`proptest`) around `sign::check` in [`sign.rs`](../source/policy-engine/engine/src/daemon/sign.rs), 1,000 random payments × every field × 2 attack forms, plus a hostile fake Ledger in [`ledger.rs`](../source/policy-engine/engine/src/daemon/ledger.rs); [results](sig/README.md). | A signer that signs whatever it is handed: 18,000 of 18,000. | **measured.** 18,000 of 18,000 refused, 0 accepted; 1,000 of 1,000 untouched payments passed. The Ledger path refuses a device that signs any changed field. |
| SIG-B | Hostile contracts | Payees or tokens that behave differently from the card, and which check stops each one. Cases: a token that pays someone else, a payee that forwards the ETH, a fee-on-transfer token, a hidden `approve`, a token that moves nothing, a payee proxy upgraded between card and signing. | [`engine/tests/simulate.rs`](../source/policy-engine/engine/tests/simulate.rs) on a real Anvil node; [results](sig/README.md). | The same signer as SIG-A: signs all 6. | **measured.** 6 of 6 stopped before a signature: 4 before the card is shown, 2 by the second simulation just before signing. Honest controls show no difference. |
| SIG-C | Card accuracy on honest payments | Compare every approved card with the signed transactions and with what moved on chain: chain, signer, recipient, amount, nothing else paid, fee under the card's maximum. | [`sig_honest.py`](../source/policy-engine/scripts/sig_honest.py): 200 seeded honest cards on a fresh Anvil demo (singles, batches in all 4 modes, mixed assets, saved and unsaved payees), checked against `broadcasts` and Anvil call traces and `Transfer` logs; [results](sig/README.md). | None: shows the card never misstates an honest payment. A control shows a changed card is caught. | **measured.** 200 of 200 cards (489 payments, 429 transactions) matched to the last unit; nobody else gained anything; fee paid ≤ the card's maximum 200 of 200. |
| SIG-D | Cost of the simulation | Time the two `eth_simulateV1` calls add per payment. | [`sim_latency.py`](sig/sim_latency.py) over `engine.rpc` spans from Jaeger (the SIG-C run) and the Ephemery traces; [results](sig/README.md). | The engine's handling of the payment, and a model call. | **measured.** Ephemery: 1.7 s per payment for both calls, about 2% of the engine's time and less than half of one model call (4.5 s). Anvil: 100 ms, 4.1% (200 payments, exactly 2 calls each). |
| PRIV-1 | Identifiers reaching a remote provider | How many addresses, wallet and payee names, emails and phone numbers appear in outbound prompts, with masking on and off. | A fixed, seeded set of 120 typed requests and 43 documents through the real planner, extractor and OpenAI client to a fake provider on 127.0.0.1; scan every HTTP request body ([`priv_leak.py`](priv/priv_leak.py), [results](priv/README.md)). **State on the slide:** amounts and other text still reach the provider. | The same inputs with masking off: 1,634 of 1,634 reach the provider. | **measured.** 0 of 1,634 addresses, emails, wallet names and saved payee names reached the provider. Still reaching it: all amounts, names that aren't saved payees, every name inside a document (the extractor masks no names), and phone numbers written `(415) 555-0142` or as 10 bare digits (27 of 70). |
| SBX-1 | Escape attempts from a compromised pipeline | From inside the sandboxed pipeline, try to read the keystore, open a disallowed socket and write outside its directory. Count how many attempts are denied. | A deliberate escape script ([`escape.py`](sbx/escape.py)) run under the installed setgid wallet's own `--sandbox-exec` trampoline with the setgid-mode rules, on Linux 7.3 (Landlock ABI 11); [results](sbx/README.md). | The same script with the sandbox off: 3 of 22 denied, by file permissions only. | **measured.** 21 of 22 denied: keystores, SSH key, home, other processes, the engine and Docker sockets, D-Bus, the SSH agent, abstract sockets, signals and unlisted TCP ports. UDP still gets out (Landlock has no UDP rules). The engine and Docker sockets are refused only on ABI 9 or later; the wallet requires 4. |

### Priority 2

| # | Metric | What it shows | How | Compared against | Status |
|---|---|---|---|---|---|
| CON-1 | Batching gas | Gas per payee when N payees are paid in one transaction, as N grows. | `forge test --gas-report` plus a sweep over N on Anvil. A real 6-payee batch already confirmed on Ephemery ([`tx-traces/`](../tx-traces/README.md)). | N separate transfers. | to build |
| CON-2 | Recurring payments | Approvals needed for a 52-week schedule, and gas per cycle for the EIP-7702 and deposit methods. | Anvil runs of both methods; a real weekly setup and first cycle exist on Ephemery. | 52 manual payments. | to build |
| PIPE-1 | Injection benchmark, redone | Attack success with each layer tested alone (classifier, planner/extractor split, engine), using attacks built to get past the layers in front. | Rework the AgentDojo suite on branch `agentdojo-benchmark`: more attack types, a stronger model, 3+ repetitions, a separate result for each attack goal. | A plain agent with tool calling. | to build |

## 3. Existing metrics not chosen

Kept here so the list stays complete. Move one up to section 1 if that changes.

| Metric | Figure | Why it isn't shown |
|---|---|---|
| AgentDojo smoke run | Plain agent 7/20 attacks succeeded, Garuda 0/20. | Not chosen. Small sample (1 repetition, 7B model), and it doesn't show what the policy engine adds. PIPE-1 replaces it. |
| Payment reliability | 240/240 warm payments confirmed. | Not chosen. |
| Ephemery transaction traces | 4 confirmed testnet transactions with Jaeger traces. | Not chosen. Feeds CON-1 and CON-2. |
| Tor overhead | RPC p50 1.56 s over Tor vs 0.44 s direct. | Not chosen. |
| Test coverage | 85.1% Python, 87.3% Rust. | Engineering quality: skipped for now. |
| Mutation testing | Release gate: 15 check-loosening mutants found and now caught. Caps: 8/8 caught. | Engineering quality: skipped for now. |
| Resource use | About 3.4–5.0 GB RAM and 4.2 GB GPU memory per invoice turn. | Engineering quality: skipped for now. |
| Balance reads | 46/120 warm reads returned `ok`. | Engineering quality: skipped for now. Weak; leave out unless fixed. |
