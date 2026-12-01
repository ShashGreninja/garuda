# L1-L3: amounts and units, caps, names and resolution

## Red-team procedure
Target/scope: in: engine amount parsing and formatting (`engine/src/input/mod.rs` `eth`, `fmt_eth`), the wallet's display rounding and card total (`wallet/src/fmt.rs`), the release gate's amount and name grounding (`pipeline/gate/release.py`), caps (`engine/src/caps.rs`, `policy.rs`, `policy/policy.cedar`, `daemon/pay.rs` `override_caps`, `store.rs` `week_total`, `storage.rs` `reserved`, `query.rs` `caps`), resolution and payee retirement (`resolve.rs`, `daemon/pay.rs` `resolve_all`, `daemon/mod.rs` `duplicate_payees`/`apply_config`/`retiring_mandates`/`settle_retiring`, `config.rs` `preview`). Out: L4+ mandate cycle math, TUI screen (WalletPty), extension, live Sepolia ENS, `rate` (L14). Goal: expected behaviour from the docs (SPEC-RULES rows in L1-L3). Authorization: authorized audit of our own repo, local sandbox only (anvil on free ports, sandbox daemon, no outside services, no live model needed).
Threat model: no attacker. Actor = the ordinary user (and a correctly behaving pipeline) using the wallet on a testnet; goal = every amount, cap and name decision matches the docs, and no ordinary sequence of requests leaves the engine in a wrong or stuck state. (THREAT-MODEL.md actors narrowed to "honest user", logic-bug variant of the skill.)
Attack surface: `submit` intents on `engine.sock` (B7): `pay`, `recurring`, `directory`, `status`/`query caps`, `tx_control`, `mandate` (`daemon/mod.rs`, `daemon/pay.rs:31`, `daemon/recurring.rs:445`, `daemon/mod.rs:968` `apply_config`); approval cards and password prompts (B8); the gate's typed-amount check between pipeline and wallet (B3, `pipeline/gate/release.py:84` `typed_amounts`, `:261` `_check_literal`); indexer rows (B13-type indexer boundary, `daemon/indexer.rs`) that must not reach caps; `store.json` as the engine's state.

Scope covered: read the files above plus `INADEQUACIES.md` 2, 3, 10, 13, 49, 56, 69, 74, 76, 77; PIPELINE-OUTPUT §1, 3.1, 3.2, 3.5; GATE.md. Ran 33 attack-suite tests (`tests/l01_l03/`, offline, real daemon on anvil, FakeIndexer for Ephemery rows, a second anvil for a chain-ID change), a Rust proptest file (`poc/rust/tests/l01_amounts_caps.rs`, 11 tests, ~5,000 cases), and the gate in-process. Proposed fixes built in `security-audit/sandbox/fix-l13/` (engine copy + patched gate) and the failing tests re-run against them.
Summary: 4 findings (medium 2, low 2); 8 known-verified; 3 leads dropped.

## Findings

### B-L3-1: Removing a retiring payee and re-adding its name or address in one request corrupts store.json and stops the engine
- Severity: medium
- Surface/area: L3 names / retirement (D140 [D137])
- Expected: duplicate checks and "one name, one address" hold for a retiring payee, which stays saved — source: PIPELINE-OUTPUT §3.2 "If any change can't apply (an unknown payee, a duplicate name or address), the whole file is rejected before anything is shown"; PE-ARCH (Resolution rules) "each name maps to one address and each address to one name"; D140: a retiring payee is kept in `payees` until its mandates finish.
- Entry: `policy-engine/engine/src/daemon/mod.rs:968-1015` (`apply_config`: `duplicate_payees` treats the removed payee as gone, `config::preview` validates, then the retiring loop pushes the old payee back into `new.payees` with no second check), `store.rs:295` (`validate` on every load).
- Preconditions: a live mandate pays the payee (any count).
- Steps: 1. `recurring` anshika 0.01 daily ×3 (approved). 2. `directory` `[payee_remove anshika, payee_add anshika 0x9965…A4dc]` (or `payee_add ann` at anshika's address) — the confirm is shown and approved. 3. Any next request (`pay rahul 0.01`).
- Impact / actual behaviour: step 2 answers `ok`; `store.json` now holds two payees `anshika` (the retiring one and the new one), or two names on one address. Every later request fails: `engine_error: …/store.json was edited outside policy-engine: payee "anshika" (0x3C44…93BC) is saved twice`. No payment, read of caps, directory change or retirement settling works until the user hand-edits `store.json` (in setgid mode that is the engine user's file: root needed). The message also wrongly blames an outside edit.
- PoC: `security-audit/attack-suite/tests/l01_l03/test_l3_retire.py` (`test_retiring_then_readd_same_name_keeps_store_valid`, `test_retiring_then_readd_same_address_keeps_store_valid`); run `security-audit/sandbox/l13run.sh --label x --runs 1 --offline -k readd` (fails on 1933a46f).
- Minimal fix: in `apply_config`, before pushing the kept retiring payee, refuse when `new.payees` already has its name or address: `Stop{code:"duplicate_payee", message:"\"anshika\" is retiring (a mandate still pays it), so its name and address stay saved until then…", data:{name,address}}` (or run `new.validate()` again after the loop, before the confirm). Applied in `security-audit/sandbox/fix-l13/policy-engine/engine/src/daemon/mod.rs`.
- Re-test: `L13_PE_BIN=$REPO/security-audit/sandbox/cargo-target-fix/debug/policy-engine security-audit/sandbox/l13run.sh --label fix --runs 1 --offline -k "readd or short_mandate"` → both readd tests pass (request refused `duplicate_payee`, store unchanged, next pay ok), retirement tests still pass.

### B-L2-1: A payment exactly at (within a gwei of) a non-whole-gwei cap is refused outright with `policy_denied`; the policy password can't override it
- Severity: low
- Surface/area: L2 caps
- Expected: at the cap is within it, and at worst the rounding flags it for the password — source: PE-ARCH (Caps) "the per-transaction cap limits the value"; Cedar test "exactly at caps" allowed; INADEQUACIES 10 "A payment within a gwei of its cap may be flagged as over it" (flagged = the password prompt, as for any breach).
- Entry: `policy-engine/engine/src/daemon/pay.rs:376-384` (`override_caps`: Cedar denies, `caps::breaches` (exact wei) is empty → hard `policy_denied`), `caps.rs:33-50` (amount rounded up, cap rounded down to gwei).
- Preconditions: a cap with sub-gwei digits (any of the 18 decimals the docs allow), e.g. `tx_cap "0.100000000000000001"`; the weekly cap is hit the same way.
- Steps: 1. `directory payee_set_cap kabir tx_cap 0.100000000000000001`. 2. `pay kabir 0.100000000000000001`.
- Impact / actual behaviour: `policy_denied: the policy denied the payment to 0x15d3…6A65`, no prompt, and no way through with the policy password. Proptest minimal case: amount = cap = 1,000,000,001 wei. Worse than INADEQUACIES 10 documents (a refusal, not a flag). Workaround: set a whole-gwei cap.
- PoC: `security-audit/attack-suite/tests/l01_l03/test_l2_caps.py::test_sub_gwei_cap_at_cap` and `test_l1_amounts.py::test_rust_within_cap_overridable` (wraps `security-audit/poc/rust/tests/l01_amounts_caps.rs::within_cap_is_allowed_or_overridable`); `security-audit/sandbox/l13run.sh --label x --runs 1 --offline -k "sub_gwei or within_cap"`.
- Minimal fix: in `caps::breaches`, also report a breach when Cedar's gwei view is over (`amount_gwei(v) > cap_gwei(cap)`), so the payment takes the normal password path; Cedar's fail-closed rounding is unchanged. Applied in `security-audit/sandbox/fix-l13/policy-engine/engine/src/caps.rs`.
- Re-test: `L13_PE_BIN=…/cargo-target-fix/debug/policy-engine security-audit/sandbox/l13run.sh … -k "sub_gwei or tx_cap_boundary"` → passes (password asked, payment goes), the one-wei-over test still asks the password. The Cedar-level proptest passes once `caps.rs` is patched in the repo crate it links.

### B-L1-1: The gate counts "500 gwei" as having typed 500 ETH, so a 10^9× unit mix-up is released without the "not typed by you" confirmation
- Severity: medium
- Surface/area: L1 amounts and units (gate grounding)
- Expected: only the converted value is "typed" — source: `docs/pipeline/new/GATE.md` step 2 table, "`literal` + `amount`: equal to a number the user typed (bare = ETH; `gwei`/`wei` converted); otherwise a confirmation line 'worked out by the assistant, not typed by you'" (R-PL-053).
- Entry: `pipeline/gate/release.py:84-95` (`typed_amounts` adds both the raw number and the converted one for a number with a unit), used for `amount` fields at `:126`/`:286`.
- Preconditions: a plan whose amount equals the bare number the user wrote with `gwei`/`wei` (model reads the unit wrong).
- Steps: 1. User text "pay alice 500 gwei". 2. Program `pay(payees=["alice"], amounts=["500"])` (500 ETH). 3. Gate release.
- Impact / actual behaviour: released with no confirmation (`ui.asked == []`) for "500 gwei"→500 ETH, "500 wei"→500 ETH, "2 gwei"→2 ETH. The engine card and caps are still the last check (an uncapped or one-off payee has none, INADEQUACIES 3). Not the case INADEQUACIES 7 describes (two equal typed numbers): here the unit the docs say is converted is ignored.
- PoC: `security-audit/attack-suite/tests/l01_l03/test_l1_amounts.py::test_gate_gwei_number_as_eth_asks`; `security-audit/sandbox/l13run.sh --label x --runs 1 --offline -k gate`.
- Minimal fix: `typed_amounts(texts, eth_only=True)` for amount fields (skip the raw number when the unit is gwei/wei); conditions keep both, since they may compare `*_gwei` cells. Applied in `security-audit/sandbox/fix-l13/release_fixed.py`.
- Re-test: `L13_GATE=$REPO/security-audit/sandbox/fix-l13/release_fixed.py security-audit/sandbox/l13run.sh --label fix --runs 1 --offline -k gate` → both gate tests pass; the repo's `pipeline/tests/gate` and `pipeline/tests/flows` (83 tests) pass with the patched gate (`security-audit/sandbox/fix-l13/pipe`).

### B-L3-2: A payee name starting with "0x" can be saved but never paid by name
- Severity: low
- Surface/area: L3 names
- Expected: a saved payee is payable by its name — source: PIPELINE-OUTPUT §1 "Name rules (`payer`, and `payee` when it is a name): 1 to 32 characters … `[a-z0-9 _-]`" together with "`payee` classification: starts with `0x` … an address … never treated as a name". The name rules admit names the classifier can never reach.
- Entry: `policy-engine/engine/src/input/mod.rs:202` (`name` accepts `0xford`), `:189` (`payee` classifies it as an address).
- Preconditions: none.
- Steps: 1. `directory payee_add name "0xford" address 0x9965…A4dc tx_cap 0.01` → ok. 2. `pay 0xford 0.01`.
- Impact / actual behaviour: `bad_request: payees[0]: "0xford" is not a full address`. The payee shows in `status payees` but can only be paid by address; `tag_link payee "0xford"` fails the same way. Wrong message, no wrong action.
- PoC: `security-audit/attack-suite/tests/l01_l03/test_l3_retire.py::test_saved_name_is_payable`; `security-audit/sandbox/l13run.sh --label x --runs 1 --offline -k saved_name_is_payable`.
- Minimal fix: `input::name` refuses a name starting with `0x` (case-insensitive) with "a name can't start with 0x (that is an address)"; document it in PIPELINE-OUTPUT §1. Not applied (one-line change; the test passes because the `payee_add` is then refused).
- Re-test: the same test: `payee_add` answers `bad_request`, so the test returns early and passes.

## Known, verified
| Doc id | Still present | Evidence | Worse than documented? |
|---|---|---|---|
| PE-INAD 10 | yes | `test_sub_gwei_cap_at_cap`, proptest minimal 1,000,000,001 wei | yes: refused outright, not flagged (B-L2-1) |
| PE-INAD 2 / 77 | yes (by design: chain rows don't count) | `test_l2_caps.py::test_chain_rows_never_count`: indexer `out` 0.09 to parth listed as chain row, `week_total_eth` 0, pay 0.05 no password, `transactions` 1 row | no |
| PE-INAD 3 | yes | `test_retired_address_flagged_and_resaved_name`: retired address paid as one-off, `tx_cap_eth` null, no password | no |
| PE-INAD 4 | yes | `test_assets`: `assets:["USDC"]` → `unsupported` | no |
| PE-INAD 56 | yes | `test_week_per_chain_id`: provider moved to an anvil with chain 39438200 on `ephemery`: parth's week restarts (0.1 left), payment goes without password; 39438200 accepted as Ephemery | no |
| PE-INAD 69 | yes | `test_recurring_worst_week`: over-cap `recurring` password prompt has no `summary` | no |
| PE-INAD 74 | yes | `test_retire_with_long_mandate`: after retirement and `cancel_due`, the retired payee collects another cycle until the cancel is approved | no |
| PE-INAD 49 | yes (errs toward refusing) | `test_weekly_left_matches_enforcement`: `recurring_reserved_eth` 0.3 for 3 daily cycles, `weekly_left_eth` exactly what pays without password | no |

## What held (controls that resisted attack, with the test that shows it)
| Control | Attack tried | Evidence |
|---|---|---|
| Exact amounts end to end | 1 wei, 18 decimals, padded spaces, batch total | `test_exact_amounts_card_and_chain` (card and chain value exact) |
| Amount parser | JSON number, `1e-3`, sign, comma, 19 decimals, `0`, unicode digits, `NaN` | `test_amount_refusals`; proptest `eth_refuses_junk`, `eth_parses_exact`, `eth_roundtrip` |
| Wallet display/total (D114, D117) | half-up 6dp, `<0.000001`, exact add | proptest `wallet_display_rounds_half_up`, `wallet_total_exact` (real `wallet/src/fmt.rs`) |
| Tx cap / weekly cap edges | at cap, 1 wei over | `test_tx_cap_boundary`, `_examples/test_ex6`, proptest `over_cap_never_allowed` |
| Pending counts until it can't mine | drop from pool, `clear_pending` | `test_pending_counts_then_cleared` (stays pending while nonce unused) |
| Speed-up counted once, mined cancel frees | speed_up then mine; cancel then mine | `test_speedup_counts_once_cancel_frees` |
| Batch caps | 2-payee batch in both modes; one over cap | `test_batch_counts_each_payee` (each counted, only the over one marked) |
| Override tries | 3 wrong policy passwords | `test_three_wrong_passwords` (cancelled, nothing signed) |
| Retirement flow | retired name, old address, re-save name/address, ≤4 and >4 cycles, `payee_retiring`, `cancel_due` | `test_retired_*`, `test_retire_with_short_mandate`, `test_retire_with_long_mandate` |
| `duplicate_payee` | name in other case, lowercase address, removed earlier in request | `test_duplicate_payee` |
| Directory shape/atomicity, set_cap password | 0/20/21 changes, unknown field, bad second change, raise/none/lower | `test_directory_shape_and_atomicity`, `test_set_cap_rules`, `test_remove_password_only_when_capped` |
| Name / ENS rules | case, whitespace, 32/33 chars, malformed 0x, bad checksum, ENS off Sepolia | `test_name_rules`, `test_name_length_boundary`, `test_ens_rules_off_sepolia`, `test_gate_names` |

## Checklist rows (verdicts for the rows assigned to you)
| Row | Verdict (PASS/FAIL/N/A) | Evidence (file:line, test, or finding id) |
|---|---|---|
| none assigned (logic areas use SPEC-RULES rows below) | N/A | |

## SPEC-RULES rows tested (logic areas; surfaces if relevant)
| Rule id | Test | Result |
|---|---|---|
| R-PE-113 | test_ex6, test_batch_counts_each_payee, test_recurring_worst_week | PASS (one password, summary on pay, none on recurring = INAD 69) |
| R-PE-132 | test_retired_name_refused, test_retired_address_flagged_and_resaved_name, test_duplicate_payee | PASS |
| R-PE-133 | test_retire_with_short_mandate, test_retire_with_long_mandate | PASS |
| R-PE-134 | test_duplicate_payee; test_retiring_then_readd_* | FAIL (B-L3-1: a retiring payee isn't a duplicate) |
| R-PE-139 | test_chain_rows_never_count | PASS |
| R-PE-158 | test_retire_with_long_mandate | PASS |
| R-PE-185 | test_ens_rules_off_sepolia | PASS for off-Sepolia (`unsupported`, data null); Sepolia lookup N/A (no outside service) |
| R-PE-186 | — | N/A (needs a Sepolia ENS lookup) |
| R-PE-187 | — | N/A (needs a Sepolia ENS lookup) |
| R-PE-188 | test_ens_rules_off_sepolia (`status.payees` unsaved ENS → `refused`) | PASS (partial) |
| R-PE-206 | test_amount_refusals, test_exact_amounts_card_and_chain, proptests | PASS |
| R-PE-209 | test_name_rules | PASS |
| R-PE-210 | test_ens_rules_off_sepolia | PASS |
| R-PE-211 | test_name_rules, test_name_length_boundary, test_saved_name_is_payable | FAIL (B-L3-2) |
| R-PE-225 | test_recurring_worst_week | PASS |
| R-PE-228 | test_directory_shape_and_atomicity | PASS |
| R-PE-230 | test_ens_rules_off_sepolia (label > 32 → "give one with name"; off Sepolia `unsupported`) | PASS |
| R-PE-231 | test_set_cap_rules | PASS |
| R-PE-232 | test_remove_password_only_when_capped (C6: PO 3.2 is what the code does) | PASS |
| R-PE-236 | test_directory_shape_and_atomicity | PASS |
| R-PE-237 | test_assets | PASS |
| R-PE-239 | test_weekly_left_matches_enforcement | PASS |
| R-PE-241 | test_retired_name_refused, test_retire_with_short_mandate | PASS |
| R-PE-275 | test_weekly_left_matches_enforcement | PASS |
| R-PE-279 | test_name_rules, test_retired_address_* | PASS |
| R-PE-280 | test_tx_cap_boundary, test_sub_gwei_cap_at_cap, proptests | FAIL (B-L2-1) |
| R-PE-281 | test_three_wrong_passwords | PASS |
| R-PE-291 | test_pending_counts_then_cleared | PASS |
| R-PE-297 | test_week_per_chain_id | PASS |
| R-PE-300 | test_pending_counts_then_cleared, test_speedup_counts_once_cancel_frees | PASS |
| R-PE-316 | test_ex6 / test_tx_cap_boundary (password after preflight, summary carries fee) | PASS |
| R-PE-320 | proptest wallet_display_rounds_half_up | PASS |
| R-PE-321 | proptest wallet_total_exact | PASS |
| R-PE-330 | — | N/A (wallet TUI pre-check; run_reply doesn't model it, WalletPty not used) |
| R-PE-343 | test_retired_address_resaved_under_new_name, test_retired_address_flagged_and_resaved_name | PASS |
| R-PL-053 | test_gate_typed_amounts, test_gate_gwei_number_as_eth_asks | FAIL (B-L1-1) |
| R-PL-057 | test_gate_names | PASS |
| R-IX-035 | test_chain_rows_never_count | PASS |
| R-IX-039 | test_chain_rows_never_count | PASS |
| R-RT-005 | — | N/A (left to L14) |

Tested 34 (5 N/A not counted): 30 PASS, 4 FAIL.

## Leads not confirmed (one line each)
- Paying a retiring payee by *address* also asks the policy password though the docs say "by name"; stricter than documented, not a wrong action.
- A second `payee_remove` of an already-retiring payee resets `since`/`paid_at`, so a >4-cycle mandate may pay one extra cycle before retiring; not run.
- Gate: "1,000 wei" splits into typed numbers 1 and 000; only makes the gate ask more (safe direction).

## Summary
kept 4; dropped speculative 3
