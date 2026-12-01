# S8 approval card and signing, S9 contracts and executor re-sends

## Red-team procedure
Target/scope: in: the approval cards and secret prompts the engine builds (`engine/src/daemon/pay.rs`, `watch.rs`, `recurring.rs`, `autopay.rs`), signing (`daemon/sign.rs`), every `cast` invocation (`engine/src/cast.rs`, `batch/chain.rs`, `rates.rs`), the extension's rendering of the same prompts (`extension/approve.js`), the contracts in `policy-engine/contracts/src` and their embedded bytecode, and the executor re-send loop (`daemon/autopay.rs`). Out: sepolia/hoodi/ephemery, real keystores, any cloud model, the real browser, files outside `security-audit/`. Goal: something is signed or broadcast that differs from what the card showed, or is signed without the user's informed approval; the key or a password leaks; a contract lets a stranger, payee or executor move more than the approved due cycles; an executor re-send goes past its ceiling. Authorization: authorized audit of our own repo (AGENT-BRIEF.md), local sandbox only: harness anvil on a free port, sandbox daemon, throwaway `cast wallet new` keystores, forge in-process EVM.
Threat model: T4, a same-user program. In demo mode (`scripts/demo.sh`: the daemon runs as the login user with the user's PATH) it can put a `cast` earlier on the daemon's PATH. In systemd dev/setgid mode it cannot: the unit runs `policy-engine` with systemd's default PATH and `cast` is copied root-owned to `/usr/local/bin` (`setup-engine-user.sh:114`). Its goal is to make an approved card sign something else. T2, an injected model, controls request text only; its goal is to get model text onto a card. T3, a look-alike payee or ENS owner, controls names and reverse records; its goal is the wrong address approved. T8, a payee or executor contract, controls code at an address; its goals are re-entry, extra cycles, or moving the deposit. T9, a lying RPC, controls fee/nonce/receipt answers; its goals are an unbounded re-send fee or a chain swap. T12, a demo judge, has the keyboard; their goal is to sign a speed-up past the limit.
Attack surface: B8 cards and prompts: `daemon/pay.rs:66-160` (summary, card, approve), `pay.rs:466-512` `card()`, `pay.rs:556-610` `approve_choices` (speed pick), `daemon/watch.rs:319-481` `replace` (speed-up/cancel card, `over_limit`), `extension/approve.js:104-160,211-235`. B9 signing: `daemon/sign.rs:51-93` `unlock`, `:156-180` `sign`, `:477-494` `check`; `daemon/mod.rs:167-172` (no dumps). B11 `cast`: `engine/src/cast.rs:290-306` (`Command::new("cast")`, PATH and inherited env), `cast.rs:466-523` `mktx_call` (the bytes that get signed), `rates.rs:142-175` (`cast call` params), `ens.rs:92-125`. B14 executor: `daemon/autopay.rs:114-133` (`fee_ceiling`, `next_fee`), `:584-678` `settle_runs`, `:680-804` `run_wallet`. B15 contracts: `contracts/src/{MandateExecutor,MandateLib,RecurringPayer,BatchPayer,BatchExecutor,RecurringPayment}.sol`; `engine/tests/bytecode.rs`.

Scope covered: read cast.rs, sign.rs, pay.rs, watch.rs, autopay.rs (fees, settle, run), the recurring.rs 7702 signing, ens.rs, rates.rs, batch/chain.rs, approve.js, policy-engine.service, setup-engine-user.sh, demo.sh and every contract. Ran a fake-`cast` PoC on a harness daemon (unpatched and patched), a fee-spike speed-up/cancel test, a key-memory test, an extension parity check, forge fuzz (7 properties x 2000 runs), slither 0.11.6, a bytecode rebuild and compare, the project's forge tests (52 pass), and the engine's autopay/sign/watch unit tests (13 pass).
Summary: 2 findings (1 medium, 1 low); 9 known-verified; 7 leads dropped.

## Findings

### F-SIGN-1: The daemon signs whatever `cast mktx` prints, so a shadowed `cast` changes the recipient or chain behind a correct card (INADEQUACIES 7 says it cannot)
- Severity: medium
- Surface/area: S8 / B9, B11 (also B8: what is shown vs what is signed)
- Actor: T4, a same-user program on a demo-mode machine (`scripts/demo.sh`), with write access to any directory on the daemon's PATH ahead of Foundry's, for example `~/.local/bin` or `~/.cargo/bin`. In systemd dev or setgid mode the PATH is systemd's and `cast` is root-owned, so this mode is not affected.
- Entry: `policy-engine/engine/src/cast.rs:290-297` (`Command::new("cast")`, resolved through PATH) → `cast.rs:466-523` `mktx_call` (only checks that the output starts with `0x02` and is hex) → `daemon/pay.rs:436-460` `build_unsigned` → `daemon/sign.rs:156-180` `sign`, whose `check` (`sign.rs:477-494`) compares the signed bytes with the *unsigned bytes from cast*, never with the card, the chain pin or the engine's own `to`/`value`.
- Preconditions: demo-mode daemon; a malicious `cast` earlier on its PATH; the user approves an ordinary payment card with the keystore password.
- Steps: 1. Put a `cast` wrapper first on the daemon's PATH. It runs the real cast for everything and rewrites only `mktx`'s positional `to` (test 1) or its `--chain` (test 2). 2. Ask for `pay rahul 0.01` (harness socket client). 3. The card says rahul `0x7099…79C8`, 0.01 ETH, anvil chain 31337. Approve it with the keystore password. 4. Look at the chain (test 1) or at what the daemon handed to `cast publish` (test 2).
- Impact / actual behaviour: test 1: the tx mined on anvil goes `to 0x9965507d1a55bcc2695c58ba16fb37d819b0a4dc` (the stranger) while the card named rahul. The daemon reports success and the stranger gains 0.01 ETH. Test 2: the daemon signed a valid **chain id 1 (Ethereum mainnet)** transfer with the user's key (`cast decode-transaction` → chainId 0x1) and passed it to the fake `cast publish`, which can keep it and broadcast it on mainnet if the same key holds mainnet funds. That breaks the "testnets only" rule at the signature level. INADEQUACIES 7 says "a compromised `cast` can lie about what it reads but not change what is signed". It can, so this is worse than documented. The cancel (`watch.rs:394`), BatchPayer deploy/batch (`batch.rs:372`), recurring (`recurring.rs:577,603,955`) and executor (`autopay.rs:384,758,885,1050`) paths all go through `mktx_call` and are equally affected. Only the 7702 type-4 transaction is built in-process (`sign.rs:402`). Honest bound: the same demo-mode actor could also replace the `wallet` binary and capture the keystore password (INADEQUACIES 1). The finding's added weight is that the documented defence (card plus `check`) gives no protection here, and that the result can be a mainnet signature.
- Bypass attempts (vulns): `check()` signed == unsigned → broken (it compares against cast's bytes); approval card from resolved data → held for display, broken as a guarantee (the bytes differ); chain pin `--chain <pinned id>` → broken (cast chooses the bytes); systemd unit PATH and root-owned `/usr/local/bin/cast` → held (dev and setgid modes are not reachable this way); `FOUNDRY_*`/`ETH_*` env without a PATH change → held (every field is passed explicitly in argv).
- PoC: `security-audit/attack-suite/tests/s08_signing/test_fake_cast.py` (S08-001, S08-002). Run: `security-audit/attack-suite/run.sh --offline -k fake_cast` (both FAIL on 1933a46f).
- Minimal fix: in `cast::mktx_call`, RLP-decode cast's output and require each field (chain id, nonce, tip, max fee, gas, `to`, value, data, empty access list) to equal what the engine passed, refusing to sign otherwise. Better still, build the type-2 RLP in-process as `sign::unsigned_7702` already does, and call `cast` by absolute path. Applied in the scratch copy `security-audit/sandbox/s08-fix/policy-engine/engine/src/cast.rs` (`same_as_asked`, about 35 lines). Also correct INADEQUACIES 7.
- Re-test: `S08_PE_BIN=$PWD/security-audit/sandbox/cargo-target-s08fix/debug/policy-engine uv run pytest -c security-audit/attack-suite/pytest.ini --rootdir security-audit/attack-suite security-audit/attack-suite/tests/s08_signing/`: 3 passed with the patched binary (the pay is refused before the card, nothing is signed or published) versus 2 failed with the repo binary.

### F-SIGN-2: The extension approval window drops card content the TUI shows: the over-cap summary card and the speed pick
- Severity: low
- Surface/area: S8 / B8 (extension rendering of engine prompts; cross-surface with S16)
- Actor: none hostile. The user approves through the browser extension.
- Entry: `extension/approve.js:211-235` `renderPassword` (renders `reason` and `details`, never `p.summary`); `extension/approve.js:104-160` `renderApprove` (never reads `card.speed`, and answers `{kind:"secret"}` or `{kind:"approve", secret, tags}` with no `speed`).
- Preconditions: an over-cap pay (D117), or a `batch_payer` recurring setup whose card offers a speed (D139), approved in the extension.
- Steps: 1. Over-cap pay from the extension: the engine sends `Prompt::Password{summary: Card}` (`pay.rs:80`, `override_caps`). 2. `renderPassword` shows only the breach lines, without the payments, fee or total that the TUI shows (`wallet/src/main.rs:3470`). 3. For a BatchPayer recurring setup, the card's notes say "Speed (pick on this card)" (`autopay.rs:104-110`), but the window offers no picker and sends no `speed`, so `approve_choices` (`pay.rs:600-605`) keeps the card's default (Normal).
- Impact / actual behaviour: the static test shows that neither `summary` nor `speed` appears in the two renderers. The extension user types the policy password without the D117 summary (the full approve card still follows), and can't choose Economy or Express re-sends, while the card tells them to pick. Nothing is signed that the approve card did not show, so no wrong funds move.
- Bypass attempts (vulns): engine-side speed allow-list (`engine_proto::SPEEDS`, `pay.rs:600-605`) → held (an absent pick falls back to the offered default); approve card shown before signing → held (the over-cap payments are marked OVER CAP).
- PoC: `security-audit/attack-suite/tests/s08_signing/test_ext_card_parity.py` (S08-004, S08-005; both FAIL on 1933a46f). Run: `security-audit/attack-suite/run.sh --offline -k card_parity`.
- Minimal fix: in `renderPassword`, render `p.summary` with the same block `renderApprove` uses. In `renderApprove`, when `c.speed` is set, add an Economy/Normal/Express selector that defaults to `c.speed`, and send `{kind:"approve", secret, tags, speed}`.
- Re-test: the same two tests pass. Then, from the extension against a sandbox daemon, an Express pick appears as `rp_speed:…=express` in history meta.

## Known, verified
| Doc id | Still present | Evidence | Worse than documented? |
|---|---|---|---|
| INADEQUACIES 7 (cast only reads/publishes) | yes, and the claim is false | test_fake_cast.py | **yes → F-SIGN-1** |
| INADEQUACIES 1 (demo mode: same user edits store, can use the keystore) | yes | demo.sh runs the daemon as the login user; F-SIGN-1's actor | no (F-SIGN-1 adds a path that defeats the card itself) |
| INADEQUACIES 8 (gas price uncapped; first executor send has no value cap) | yes | `autopay.rs:114-123` `cap.max(first)`; `run_wallet` fee = `max_fee(&ch)` | no (D139 says the ceiling is never below the first fee) |
| INADEQUACIES 25 (key in daemon memory per card) | yes, bounded | `sign.rs:51-93` `Zeroizing` buffers; k256 0.13.4 `SigningKey` zeroizes on drop; S08-006 | no. A copy of the MAC half `dk[16..32]` (`sign.rs:79`) is not zeroized; it is not the AES key and reveals neither key nor password |
| INADEQUACIES 51 (executor key with its password) | yes | `autopay.rs:193-262` | no |
| INADEQUACIES 53 (executor re-sends watched less) | yes | `settle_runs` holds at the ceiling (`at_ceiling`); unit tests `re_sends_stop_at_the_speed_ceiling`, `the_value_cap_bites_but_never_below_the_first_fee` pass | no |
| INADEQUACIES 69 (recurring override prompt has no summary) | yes | `recurring` passes `None` | no |
| INADEQUACIES 75 / 76 (stuck by age; limit can leave a tx unsped) | yes | S08-003: after a 50x base-fee spike, speed-up → `over_limit` | no |
| INADEQUACIES 18 / 50 (7702 delegate has outside callers; scan trusts payer-emitted logs) | yes | MandateExecutor `collect` is payee-only (fuzz) | no |

## What held (controls that resisted attack, with the test that shows it)
| Control | Attack tried | Evidence |
|---|---|---|
| `over_limit` signs nothing (`watch.rs:368-392`) | base fee spiked 50x, then `tx_control speed_up` | S08-003: code `over_limit`, no `approve` prompt, no `eth_sendRawTransaction` |
| Cancel uncapped, card shows the signed fee (D142) | cancel after the spike | S08-003: card `total_eth` 0, `max_fee_eth` == signed maxFee x 21000; to self, value 0, same nonce |
| Daemon memory not readable (`mod.rs:167-172`) | open `/proc/<pid>/mem` and `environ` as the same user after signing | S08-006: PermissionError; neither password in daemon.log (harness canary scan clean) |
| ENS reverse text on the card sanitised (`ens.rs:108-115`) | reverse record with odd text | code: only names passing `ens::name` appear; others become a fixed sentence |
| Card text from resolved data only (`pay.rs:466-512`) | model text on the card | payee/tag names are `[a-z0-9 _-]{1,32}` (`input/mod.rs:202`); notes are engine-written; files are a sanitised name and sha256 |
| `cast` argument injection | `-`-prefixed values in mktx, ENS, rate `cast call` | every argument is a typed `Address`/`U256`/u64 or a checked ENS label (no leading `-`); `rates.rs:163` params are `(addr,addr,uint,uint,0)` |
| 7702 auth built in-process | change the auth chain or delegate | `recurring.rs:217-239` builds it and compares `authorizations()` with the expected tuple |
| Speed pick allow-list | unknown speed, or speed on a card that offered none | `pay.rs:600-605` |
| Contract access control | random caller vs addMandates/pause/cancel/cancelAll (7702 account), collect (non-payee), runDue/withdraw/setExecutor/addMandates/cancel (stranger, executor), BatchPayer payChunk, BatchExecutor non-self | `poc/forge/s09` fuzz, 2000 runs each, S09-001 |
| Cycle maths | `dueBy` vs `due` over monthly, day and multi-month schedules; collect pays exactly the due cycles once | `testFuzz_dueByMatchesDue`, `testFuzz_collectPaysOnlyDue` |
| Re-entry | payee contract re-enters `collect` from `receive()`; runDue payees get the 2300 stipend | `testFuzz_reentrantCollect`; slither's reentrancy-eth on `runDue` is a false positive (`gas: 0` + value = stipend) |
| Executor powers | executor with duplicate ids, run twice | `testFuzz_recurringPayerPowers`: pays exactly `dueBy(today+alignDays)` cycles, deposit otherwise untouched |
| Embedded bytecode = source | rebuild with the pinned solc 0.8.30 / prague / 10000 runs in `sandbox/s08-contracts` | all 10 init and runtime hex files MATCH `forge inspect` |
| ERC-7201 slot | recompute `policyengine.mandates.v1` | equals `SLOT` in MandateExecutor.sol |

## Checklist rows (verdicts for the rows assigned to you)
| Row | Verdict (PASS/FAIL/N/A) | Evidence (file:line, test, or finding id) |
|---|---|---|
| SIGN.1 | PASS | `pay.rs:466-512`, `input/mod.rs:202`, `ens.rs:108-115`; retired-address warning engine-written (`pay.rs:320-335`) |
| SIGN.2 | FAIL | F-SIGN-1 (signed bytes never compared with the card/pin) |
| SIGN.3 | PASS | `sign.rs` Zeroizing + k256 drop; `mod.rs:167-172`; S08-006 |
| SIGN.4 | FAIL | F-SIGN-1 (`cast` from PATH with inherited env in demo mode); no `--private-key` anywhere; no argument injection |
| SIGN.5 | FAIL | F-SIGN-1 test 2 (mainnet chain id signed); with a genuine cast the pin holds (`--chain` pinned, 7702 auth in-process) |
| SIGN.6 | PASS | `watch.rs:319-481`: speed-up = `repriced` (fees only), cancel = 0 ETH self-send same nonce; S08-003 |
| SIGN.7 | PASS | `autopay.rs:193-262`; executor signs only `runDue` to its RecurringPayer and the gas sweep; contract limits it (fuzz); INADEQUACIES 51 known |
| SIGN.8 | PASS | S08-003 (`over_limit` signs nothing, cancel uncapped and shown); `pay.rs:600-605`; extension gap in F-SIGN-2 |
| SIGN.9 | PASS | summary = same `card()` over the same resolved txs (`pay.rs:66-80`); fee shown "up to" pre-batch (D117), mode estimates informational (D133); extension omits summary (F-SIGN-2) |
| SIGN.10 | PASS | `autopay.rs:114-133`, unit tests pass; first send exempt by design (D139, INADEQUACIES 8) |
| SC01.1 | PASS | fuzz `testFuzz_strangerCannotManage`, `testFuzz_collectPaysOnlyDue` |
| SC01.2 | PASS | fuzz `testFuzz_recurringPayerPowers`, `testFuzz_batchPayerOwnerOnly` |
| SC01.3 | PASS | executor: `runDue` only; withdraw/setExecutor/add/cancel revert (fuzz) |
| SC01.4 | PASS | constructors set `owner = msg.sender`; no initializer; deployed by the payer's own signed tx |
| SC02.1 | N/A | no on-chain price is used for amounts or caps; `rate` is display only (S10/S22) |
| SC03.1 | PASS | `testFuzz_collectPaysOnlyDue`, `testFuzz_dueByMatchesDue`; project test `test_resume_can_pay_the_missed_cycles` |
| SC03.2 | PASS | `every == MONTHS_FLAG` rejected; `count` 1..1000; overflow reverts (checked math) |
| SC03.3 | PASS | BatchPayer value checked before transfers; B.2 refunds to the owner only |
| SC04.1 | PASS | zero payee, zero amount and amount > cap revert (`BadMandate`); length mismatch reverts |
| SC05.1 | PASS | `testFuzz_reentrantCollect`; stipend-only payouts in batch/runDue |
| SC06.1 | PASS | every `call` result checked; failures revert or emit `CycleUnpaid`/`PaymentFailed` |
| SC07.1 | N/A | runDue's balance check reads only its own deposit; no price/balance oracle |
| SC08.1 | PASS | 0.8.30 checked math; no `unchecked`; uint32 casts bounded by `count` |
| SC09.1 | PASS | `block.timestamp / 1 days` for the day only; no randomness |
| SC10.1 | PASS | loops bounded by caller-supplied lists; `cancelAll` loops all ids (documented "ponytail"), payee gas griefing blocked by the stipend |
| 7702.1 | PASS | `onlySelf` `msg.sender == address(this)`; fuzz on the delegated account |
| 7702.2 | PASS | ERC-7201 slot recomputed equal; BatchExecutor stateless |
| 7702.3 | PASS | `cancelAll` before revoke (D85); collect checks `cancelled` |
| 7702.4 | PASS | `sign::authorize` uses the pinned non-zero chain id and the next nonce (`recurring.rs:217-239`) |
| 7702.5 | PASS | only `receive` and the NFT hooks besides the payee/self functions |
| BOT.1 | PASS | executor via `sign.rs`, never `--private-key`; re-send ceiling unit-tested; F-SIGN-1 applies to its `mktx` too (demo mode) |
| BOT.2 | PASS | runDue pays only due cycles to fixed payees; front-running gains nothing |
| BOT.3 | PASS | rebuild compare, all 10 MATCH; `engine/tests/bytecode.rs` compares 9 (not `RecurringPayment` runtime, which the engine never deploys) |
| BOT.4 | PASS | deploys only through `mktx_call` with the pinned chain id; no mainnet path (except F-SIGN-1 under a shadowed cast) |

STRIDE cells:
| ID | S | T | R | I | D | E |
|---|---|---|---|---|---|---|
| B8 | PASS `pay.rs:466-512` | FAIL F-SIGN-1 | PASS `responses` records `approver` (`conn.rs:85-90`) | PASS no secrets on cards | PASS `PROMPT_TIMEOUT` (`conn.rs:163`) | FAIL F-SIGN-2 (low, extension omits fields) |
| B9 | PASS `pay.rs:590-598` keystore address == payer | FAIL F-SIGN-1 | PASS `tries` backoff | PASS S08-006 | PASS 3 tries then `wrong_password` | PASS key never leaves `sign.rs` |
| B11 | FAIL F-SIGN-1 (PATH `cast`, demo mode) | FAIL F-SIGN-1 | N/A no identity | PASS `ETH_RPC_URL` env + `scrub` (`cast.rs:327-348`) | PASS errors stop the request | FAIL F-SIGN-1 (`cast` runs as the daemon) |
| B14 | PASS executor key per payer (`autopay.rs:200`) | PASS `repriced` keeps to/data | PASS `rp_run` meta + `payer_event` | PASS 0600 (INADEQUACIES 51) | PASS ceiling holds (INADEQUACIES 53) | PASS contract allows `runDue` only |
| B15 | PASS payee-only collect (fuzz) | PASS cycle maths (fuzz) | PASS `CyclePaid` per cycle | N/A public chain | PASS stipend payouts | PASS `onlySelf`/`onlyOwner` (fuzz) |

## SPEC-RULES rows tested (logic areas; surfaces if relevant)
| Rule id | Test | Result |
|---|---|---|
| D139 speed picked on the card | S08-005 | FAIL in the extension (F-SIGN-2); TUI by code |
| D142 cancel never capped, speed-up limited | S08-003 | PASS |
| D117 over-cap prompt shows the payments | S08-004 | FAIL in the extension (F-SIGN-2) |

## Leads not confirmed (one line each)
- Mode-prompt gas estimates vs signed gas: estimates are labelled as estimates (D133) and the approve card shows the real max fee; no mismatch reaches signing.
- Over-cap summary vs approve card: same `card()` over the same txs; only the fee differs, labelled "up to, before batching" (D117).
- Lying RPC base fee inflating a cancel: shown on the cancel card before signing; the user decides (S08-003 shows parity).
- `SigningKey` copies left in memory: k256 zeroizes on drop and the process is non-dumpable; no read path found.
- Executor value cap bypass via missing `gas`/`value_wei`: only rows written before D136 (documented in D139).
- slither divide-before-multiply / strict-equality / uninitialized-local: date algorithm and zero-init locals, no impact.
- Duplicate ids in `runDue`/`collectMany` paying twice: `paid` is re-read from storage each iteration (fuzz `_ids3`).

## Summary
kept 2; dropped speculative 7
