# Plan: `f020204_securitybugs`, Security Fixes from a Review

**Owner:** Romir · **Branch:** `f020204_securitybugs` (PR targets `f0202_recurringpolicy`)

Background: an outside review of an older engine listed six gaps. All six were still present on `f0202_recurringpolicy` at 059d18f. Decisions D52-D56; #1 is kept as it is (D52).

| # | Finding | Status on 059d18f | Fix |
|---|---|---|---|
| 1 | Unlisted payees ("Not now", never-ask, unsaved addresses in `batch`) had no caps, and Cedar allowed them | Present (`resolve::build`, policy test "no caps") | Not changed, by decision (D52): caps are for saved payees only. A 0 ETH cap was tried and reverted |
| 2 | `store.json` can be edited by anything running as the user | Present (INADEQUACIES #1) | D53: validated on load. The real fix, a separate OS user and spool (D29), is I11 on `f0103_output-decision` |
| 3 | A failed send keeps its pending entry counting toward the weekly cap | Present (INADEQUACIES #11, #28) | D55: `clear-pending` |
| 4 | `cast send` stderr inherited, so a keyed RPC URL could leak | Present (INADEQUACIES #14) | D54: stderr captured and scrubbed |
| 5 | No gas limit, only value caps | Present (INADEQUACIES #8) | D56: at most 100,000 gas per plain payment; gas price still uncapped |
| 6 | `run <file>` read the whole file before validating | Present (`input::load`, `mandate::load`) | Left out of this branch for now |

Out of scope: the pipeline, OCR and prompt-injection tests the review also mentioned (pipeline side, `f01_pipeline`).

## Tests

- `store::tests::hand_edited_names_are_refused_on_load`, `cast::tests::scrub_hides_the_key_in_any_form`, `cast::tests::payment_gas_ceiling`.
