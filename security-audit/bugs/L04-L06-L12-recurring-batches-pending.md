# L4, L5, L6, L12: recurring payments and deposits, batches and sequences, pending and tx control, contract logic

## Red-team procedure
Target/scope: in: `policy-engine/engine/src/daemon/{recurring,autopay,watch,batch,mod,pay}.rs`, `batch/mandate.rs`, `storage.rs` (mandates, pending), `query.rs` (pending), `policy-engine/contracts/src/{MandateLib,MandateExecutor,RecurringPayer,BatchPayer}.sol`; the `recurring`, `mandate`, `deposit`, `tx_control`, `preferences` (batch_mode, watchdog) intents and `sequence` on engine.sock. out: pipeline planning (L11), TUI/extension rendering (L10/L13), Sepolia/hoodi/ephemery hosts (local anvil only; a second anvil with an Ephemery chain ID stands in for a second network). goal (logic-bug hunt): find where the engine or contracts do something other than what ENGINE-SOCKET, PIPELINE-OUTPUT, ARCHITECTURE and DECISIONS say, with a test that shows it. authorization: authorized audit of our own repo, local sandbox only (commit 1933a46f, branch MVP_pentest).
Threat model: no attacker. Actor = the ordinary user driving the engine through its socket (as the wallet would), approving every card with the keystore password and the policy password when asked; the payees are anvil dev accounts that collect their own cycles; the executor key runs unattended. Goals tested = the documented behaviour: mandate state and cycle maths match what the card and `query mandates` say, deposit moves do what the card says, sequences run all-or-stop-at-first-failure, a stuck transaction can be sped up or cancelled as the engine's own messages advise.
Attack surface: `submit` → `run_parsed` (daemon/mod.rs:464) → `recurring::create` (recurring.rs:403), `recurring::change` / `resolve_refs` / `pick` (recurring.rs:765-1102), `autopay::manage` (autopay.rs:840), `autopay::tick` / `run_wallet` / `settle_runs` (autopay.rs:573-805, background pass daemon/mod.rs:104-125), `sequence` (daemon/mod.rs:682), `tx_control` → `watch::pick_stuck` / `watch::by_hash` / `watch::replace` (watch.rs:189-481), `clear_pending` (daemon/mod.rs:1332), `send_all` (recurring.rs:254), `query pending` (query.rs:311). Trust boundaries: B-ids for the engine socket (client → daemon), daemon → chain (RPC reads/broadcasts), daemon → executor key file (`executors/`), contract state vs engine history (scan of logs).

Scope covered: read the files above in full; probes `security-audit/sandbox/l46probe/p1-p6.py` (pause/resume, stuck recurring setup, sequences, mode estimates, remember + deposit lifecycle, cross-network rotate); 11 attack-suite tests (`tests/l04_l06/`), a Rust + forge differential (engine `Mandate::due` vs `MandateLib.due`/`dueBy`, 2140 cases); three of four fixes applied in `security-audit/sandbox/fix-l46/` and re-tested.
Summary: 4 bugs (1 high, 3 medium); 11 known-verified; 8 leads dropped.

## Findings

### B-L4-1: Resuming without `pay_missed` skips cycles that fell due before the pause, while the card says only the paused period is skipped
- Severity: high
- Surface/area: L4 (mandate pause/resume, MandateExecutor / RecurringPayer `resume`)
- Expected: only payments that fell due while the mandate was paused are skipped. Source: PO §3 table (`mandate`) and DECISIONS D85 lifecycle: "`pay_missed`: cycles that fell due while paused stay collectable; otherwise they are skipped for good"; D57: "`resume` skips cycles that fell due while paused unless `--pay-missed`"; the engine's own card: "Payments that fell due while it was paused are skipped for good." (recurring.rs:1020).
- Entry: `policy-engine/contracts/src/MandateExecutor.sol` `resume` (`before = m.dueBy(today - 1); m.paid = before`), same in `RecurringPayer.sol` `resume`; card text `policy-engine/engine/src/daemon/recurring.rs:1019-1021`.
- Preconditions: a 7702 mandate whose payee has not yet collected a due cycle (or a deposit-paid one whose run was short); the user pauses and later resumes without `pay_missed`.
- Steps: 1. `recurring` rahul 0.01 daily ×5 from today. 2. Next day (anvil +1 day) `collectable` = 2 (cycle 0 due yesterday, cycle 1 today). 3. `mandate pause #1`, then a few seconds later `mandate resume #1` (no `pay_missed`).
- Impact / actual behaviour: `collectable` drops to 1. Cycle 0, due a day before the pause, is skipped for good (`CyclesSkipped`), although the mandate was paused for seconds. The card said "Payments that fell due while it was paused are skipped for good." `query mandates` then shows `paid: 1` though nothing was paid (the engine's history has no row). The payee loses a payment the user never agreed to skip.
- Bypass attempts: n/a (logic bug)
- PoC: `security-audit/attack-suite/tests/l04_l06/test_l04_recurring_deposits.py::test_resume_keeps_cycles_due_before_pause` (`security-audit/attack-suite/run.sh --offline --runs 1 -k test_resume_keeps_cycles_due_before_pause`); probe `security-audit/sandbox/l46probe/p1.py`.
- Minimal fix: the contracts count paid cycles as a prefix (`paid`), so they cannot skip only the paused span. Without a contract change, make the card true: in `change()` for `Resume(false)`, read `paid` and the chain day and say "N payment(s) due before today and not yet collected are skipped for good, including any that fell due before the pause" (applied in `security-audit/sandbox/fix-l46/policy-engine/engine/src/daemon/recurring.rs`). A fuller fix needs a contract change: store the pause day and, on resume, skip only when `paid` already covers every cycle due before that day (otherwise leave them collectable and say so), and have `query mandates` report skipped cycles apart from `paid`.
- Re-test: `L46_PE_BIN=$REPO/security-audit/sandbox/fix-l46/target/debug/policy-engine security-audit/attack-suite/run.sh --offline --runs 1 -k test_resume_keeps_cycles_due_before_pause` passes (it did with the scratch fix: the card names the skipped payment).

### B-L4-2: `deposit rotate` on one network silently stops the executor runs of the same wallet's RecurringPayer on every other network
- Severity: medium
- Surface/area: L4 (deposit, executor key, background pass over several networks)
- Expected: rotate replaces the executor of *that* RecurringPayer; deposit-paid mandates keep being paid as they fall due on every network the daemon serves. Source: PO 3.8: "`rotate` makes a new executor key, the payer signs `setExecutor`, and the old key sends its gas money to the new one (D88)"; ES §2 / PE-ARCH (Background passes): the settling pass runs "on every other network with ... a recurring contract"; autopay.rs header: "`tick` ... has the executor call `runDue` for every mandate with a cycle due, with no prompt".
- Entry: `policy-engine/engine/src/daemon/autopay.rs:200` `key_path` (one key file per payer address, no chain), `autopay.rs:1005-1015` (rotate renames the file), `autopay.rs:725` `run_wallet` uses that one key on every chain.
- Preconditions: the same wallet has a `batch_payer` recurring setup on two networks (anvil and an Ephemery-chain-ID anvil here).
- Steps: 1. On anvil: `recurring` rahul daily ×3, method `batch_payer` (executor E1, contract A). 2. Add a second network (ephemery, a local anvil), same setup there (reuses E1). 3. On ephemery: `deposit rotate` (contract B now names E2; key file now E2; E2 got E1's ephemery gas). 4. `network use anvil`; restart the daemon so the background pass runs.
- Impact / actual behaviour: on anvil the pass signs `runDue` with E2; contract A still names E1, so the estimate reverts (`NotRunner`, daemon log: "recurring runs of 0x…: cast estimate failed … execution reverted: custom error 0x8fba40ad"). The cycle due today on anvil stays unpaid (`mandate(1000001).paid = 0`), and every later cycle too. `query mandates` on anvil shows `executor` = E2 with "the executor has 0 ETH of gas money … `fund` it": funding E2 cannot help, and E1's anvil gas money is stranded. Nothing tells the user that the mandates stopped.
- Bypass attempts: n/a (logic bug)
- PoC: `security-audit/attack-suite/tests/l04_l06/test_l04_recurring_deposits.py::test_rotate_keeps_other_network_running`; probe `security-audit/sandbox/l46probe/p6.py`.
- Minimal fix: in `run_wallet`, read the contract's `executor()` and, when it isn't the current key, sign with the kept `<payer>.retired-<executor>.json` (applied in `security-audit/sandbox/fix-l46/.../autopay.rs`). Cleaner: key files per chain (`executors/<chain>-<payer>.json`), or have rotate refuse while the payer has a RecurringPayer (`rp:<other chain>:<payer>` meta) on another network.
- Re-test: the same test against the scratch build passes (cycle paid on anvil by E1 after the rotate on ephemery).

### B-L6-1: A stuck recurring, mandate or deposit transaction can't be sped up or cancelled, though the engine tells the user to do exactly that
- Severity: medium
- Surface/area: L6 (tx_control, watchdog off, `send_all`)
- Expected: "`speed_up` re-signs a pending payment ... `target` is a hash the payment went out under, or `"stuck"`" (PO 3.8); with the watchdog off "`unknown_outcome` message says why ...; `recurring` setups the same" (ES §3, D142); the engine's own answer: "… may still be mined; reconcile logs it if it is (`speed up` or `cancel` it if it is stuck)" (recurring.rs:303-309).
- Entry: `policy-engine/engine/src/daemon/watch.rs:189-225` `by_hash` (needs a pending row in `transactions`; `send_all` writes only `broadcasts`), `watch.rs:238-262` `pick_stuck` (pending payment rows only), `daemon/pay.rs:612` `queued_behind` (payment rows only).
- Preconditions: watchdog off (or the user answered `stop` on the stuck prompt), a recurring/mandate/deposit transaction not mined within the wait (low fee, slow chain).
- Steps: 1. `preferences watchdog false`. 2. Automine off. 3. `recurring` rahul daily ×3 → `unknown_outcome` "Deploying the MandateExecutor: 0xee6f… may still be mined … (`speed up` or `cancel` it if it is stuck) … not mined within 30 s (nonce 0)". 4. `tx_control speed_up target 0xee6f…`. 5. `tx_control cancel target "stuck"`. 6. `query pending`, `clear_pending`. 7. `pay rahul 0.001`.
- Impact / actual behaviour: step 4 `not_pending` "that payment is no longer pending" (false: it is in the mempool, nonce 0 unused); step 5 `not_found` "no payment is pending on anvil"; `query pending` `[]`; `clear_pending` sees nothing; the payment in step 7 shows no "queued behind an earlier transaction" note and itself ends `unknown_outcome` (nonce 1, waiting behind the stuck setup). The wallet is blocked behind a transaction the user has no way to replace from the wallet.
- Bypass attempts: n/a (logic bug)
- PoC: `security-audit/attack-suite/tests/l04_l06/test_l06_pending_control.py::test_stuck_recurring_setup_can_be_sped_up`; probe `security-audit/sandbox/l46probe/p2.py`.
- Minimal fix: let `by_hash` fall back, when no pending payment row matches, to any `broadcasts` group whose nonce isn't mined on a served network (payer = the store wallet whose address the `tx_key` record / `send_all` caller saved, e.g. store the payer address in the `mandate_tx:` meta), and build the card with no payments; list those groups in `pick_stuck` and count them in `queued_behind`. Not applied in scratch (needs a payer field on the broadcast record).
- Re-test: the test above must get a card (not `not_pending` / `not_found`) for both the hash and `"stuck"`, and the cancel must free nonce 0.

### B-L5-1: A sequence can pay step 1 and then refuse step 2 as `stale` because the user took a while on step 1's card
- Severity: medium
- Surface/area: L5 (sequence)
- Expected: a sequence is one request from one prompt; "The first step that doesn't succeed ends the request" and later steps depend on earlier ones (ES §2 `sequence`, D78), and a request "whose `requested_at` is over 600 s old ... is `stale` ... before anything is recorded" (ES §2 `submit`). A freshness refusal should therefore come before step 1, not between steps after money moved.
- Entry: `policy-engine/engine/src/daemon/mod.rs:415` `fresh()` called inside `submit()` for every step; `mod.rs:708` the sequence loop.
- Preconditions: the steps' `requested_at` is close to 600 s old when step 1's card is answered (the card itself may stay open 10 minutes).
- Steps: 1. `sequence` [pay rahul 0.01, pay anshika 0.01], both `requested_at` = now − 590. 2. Approve step 1's card after 15 s.
- Impact / actual behaviour: `stale` "step 2 of 2 stopped (requested_at is -606s from now …)"; `data.steps` = [ok (0.01 ETH sent to rahul), stale]. Half of the user's instruction ran; with a `directory` + `pay` sequence the payee is saved but never paid. The same happens with a fresh prompt when the user leaves step 1's card open ~10 minutes.
- Bypass attempts: n/a (logic bug)
- PoC: `security-audit/attack-suite/tests/l04_l06/test_l05_batches_sequences.py::test_sequence_not_half_run_by_stale`; probe `security-audit/sandbox/l46probe/p3.py`.
- Minimal fix: in `sequence()`, check `fresh()` for every step before running any, and skip the per-step check inside the sequence (applied in `security-audit/sandbox/fix-l46/.../daemon/mod.rs` + a `Conn::in_sequence` flag).
- Re-test: the test passes against the scratch build (both steps run).

## Known, verified
| Doc id | Still present | Evidence | Worse than documented? |
|---|---|---|---|
| PE-INAD 17 (uncollected 7702 cycle never paid) | yes | p1: cycles stay `collectable` until rahul calls `collect` | yes in combination: B-L4-1 then skips them on resume |
| PE-INAD 24 (one unmined tx delays later ones) | yes | p2: pay after a stuck setup ends `unknown_outcome` at nonce 1 | yes: B-L6-1 (no way to clear it) |
| PE-INAD 53 (executor speed fixed; run at ceiling waits; 30-min warning) | yes | autopay.rs unit tests `re_sends_stop_at_the_speed_ceiling`, `long_pending_runs_are_reported` (read); resend check is after the 5-min sleep so intervals are never shorter (C15) | no |
| PE-INAD 52 (deposit pooled) | yes (review) | `run_wallet` pays ids in order from one balance | no |
| PE-INAD 71 (mode popup offers Remember that's ignored) | yes, engine side | L4-003: `remember: true` on a mandate pick asks no password, saves nothing | no |
| PE-INAD 75 (stuck = 180 s guess) | yes | L6-002: fresh pending row `stuck: false`; `query.rs:319` `<=` vs `storage.rs:1567` `<` (1 s boundary disagreement, see leads) | no |
| PE-INAD 76 (speed-up limit, cancel uncapped) | yes | L6-002 speed-up then cancel then `cancelled` on a further speed-up; S08 `test_speedup_limit.py` covers `over_limit` | no |
| PE-INAD 19 (mode B one failure reverts all) | yes (review) | `BatchPayer.payChunk(atomic=true)` reverts; no EOA payee can fail in a local run | no |
| PE-INAD 47 (watchdog holds the lock while asking) | yes (review) | `watch::wait` asks inside the request's lock | no |
| PE-ISS I46 (no way to skip the `mode` prompt with a saved default) | yes | L5-004: second pay still prompts, `saved: "B.1"` | no |
| PE-INAD 69 (recurring cap-override prompt has no summary) | not re-run | out of the paths exercised (no over-cap mandate) | n/a |

## What held (controls that resisted attack, with the test that shows it)
| Control | Attack tried | Evidence |
|---|---|---|
| Mandate references and pick | two mandates to one payee, `all`, `#id` wrong state, unknown `#id` | L4-003 (`mode` with `#1,#2,all` → 2 paused; `bad_request`; `not_found`) |
| Deposit intent rules | fund nothing, withdraw > deposit, rotate, withdraw all + sweep, warnings | L4-004 |
| Engine/contract cycle maths agree | 2140 edge/random schedules incl. 31 Jan + Nm, leap days, `1200m`, count 1000, 2199-12-31 | L12-001 (`poc/rust/tests/l04_due_diff.rs` → `poc/forge/l04`), plus S09's `dueBy` vs `due` fuzz |
| Sequence rules | settings step, 9 steps, network step, failure at step 3 after directory+preferences | L5-002 (steps 1-2 kept, `data.steps` has 3 entries, first failing code returned) |
| Mode estimates | A, B (pre-deploy), B.1, B.2 vs real `gasUsed` | L5-003 (A 63 000 exact, B.1 within 0.2%, B.2 77 239 ≥ 56 500) |
| Remember | pick with `remember` | L5-004 (password once, then `saved`) |
| Stuck payment control, watchdog off | `unknown_outcome` reason, `"stuck"` speed-up, cancel by hash, `clear_pending` waiting vs settled | L6-002 (cancel mined → settled, payee unpaid, `waiting` 1 while nonce unused) |

## Checklist rows (verdicts for the rows assigned to you)
| Row | Verdict (PASS/FAIL/N/A) | Evidence (file:line, test, or finding id) |
|---|---|---|
| (none assigned: logic area) | N/A | SPEC-RULES rows below |

## SPEC-RULES rows tested (logic areas; surfaces if relevant)
| Rule id | Test | Result |
|---|---|---|
| R-PE-063 | L5-002 (9 steps refused) | PASS |
| R-PE-064 | review (one `busy` lock across `sequence`) | PASS |
| R-PE-066 | L5-002, L5-001 | FAIL (B-L5-1: a stale refusal after step 1 ran) |
| R-PE-067 | L5-002 | PASS |
| R-PE-068 | L5-002 (zed saved by step 1 is in the store when step 3 runs) | PASS |
| R-PE-070 | p5 (`recurring` batch_payer data has `tx_hash, mandates, contract, executor`) | PASS |
| R-PE-074 | L6-002 | PASS |
| R-PE-085 | review (`manage` → `busy` when `settle_runs` has a run in flight) | PASS |
| R-PE-097 | review (`watch::wait` choices) | PASS |
| R-PE-115 / R-PE-131 | L5-004 | PASS |
| R-PE-116 | L6-002 (password asked for `watchdog: false`), p2 | PASS |
| R-PE-119 | L6-002 (card only, no password) | PASS |
| R-PE-120 | L4-003 | PASS |
| R-PE-121 | L4-004 | PASS |
| R-PE-127 | L5-002 | PASS |
| R-PE-130 | L6-002 (<180 s not stuck) | PASS (180 s edge not waited) |
| R-PE-144 | review of `fee_ceiling`/`next_fee`/`resend_secs` and their unit tests | PASS |
| R-PE-168 | L4-004, p1 | FAIL (B-L4-1: `paid` counts skipped cycles; B-L4-2: warning names the wrong executor) |
| R-PE-170 / R-PE-171 | L6-002 | PASS |
| R-PE-176 | B-L6-1 test | FAIL (recurring txs: `not_pending`) |
| R-PE-178 | L5-003 (no gas before BatchPayer exists: `setup_gas`, `live: false`) | PASS |
| R-PE-179 | L4-003 | PASS |
| R-PE-198 | L6-002 (`cancelled`), B-L6-1 (`not_pending` for a pending tx) | FAIL |
| R-PE-199 | L4-003 (`not_found`) | PASS |
| R-PE-200 | p2, L6-002 | PASS |
| R-PE-221 / C9 | L12-001 (`Nd`, `Nm`, clamping) | PASS |
| R-PE-252 / R-PE-253 / R-PE-255 | L4-003 | PASS |
| R-PE-254 | L4-003 (one card, one tx each) | PASS |
| R-PE-257 | L4-004 | PASS |
| R-PE-258 | L4-004 (same network), L4-002 (other network) | FAIL (B-L4-2) |
| R-PE-259 / R-PE-260 | L6-002 | PASS |
| R-PE-307 | L5-003 (A separate txs, B.1/B.2 one chunk) | PASS |
| R-PE-312 | L5-003 (B.2 headroom, others raw) | PASS |
| R-PE-315 | L5-003 | PASS |
| R-PE-190 | L5-003 (mode B first: deploy card then payments card) | PASS |
| D57/D85 pay_missed | L4-001 | FAIL (B-L4-1) |

Totals: 37 rows tested, 31 pass, 6 fail (R-PE-066, 168, 176, 198, 258, D57/D85 resume).
Doc contradictions: C9 engine accepts `Nd`/`Nm` (L12-001); C15 code is 30/10/5 min per speed, PE-ARCH's "after 10 minutes" is Normal only (doc stale); C21 three clocks confirmed (watchdog 60 s, watchdog-off 30 s message in p2, `pending` 180 s); C22 engine 1-8 (L5-002).

## Leads not confirmed (one line each)
- Cross-lead from L3 (second `payee_remove` of a retiring payee resets `paid_at`): `cycles_paid` only advances through `scan`, which runs in the same pass right before `settle_retiring`, so a reset gives the same `paid_at`; no extra cycle found. Dropped.
- Executor re-send interval drifting below 5/10/30 min: the pass sleeps after its work, so elapsed ≥ the interval. Dropped.
- `query mandates` deposit warning ignores paused mandates' remaining cycles (`status == "active"` only): arguable by design. Dropped.
- A fully paid mandate stays `active`, so `pause rahul` can pick or offer it. Low, not shown to cause a wrong action. Dropped.
- `query pending` marks stuck at `>= 180 s`, `queued_behind` at `> 180 s`: one-second disagreement. Dropped (no impact).
- Card notes still say "(change with `batch mode`)", a removed CLI command. Wording only, L10.
- PO §3 table says `revoke` "ends every mandate of the wallet"; 3.8 and code cancel only EIP-7702 ones. Doc contradiction.
- `revoke` writes a `revoked` event over mandates already `cancelled`. Cosmetic.

## Summary
kept 4; dropped speculative 8
