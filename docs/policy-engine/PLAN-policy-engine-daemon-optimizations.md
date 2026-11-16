# Plan: `policy-engine-daemon-optimizations`

Three INADEQUACIES no other branch works on, picked by the user (2026-11-16). `TUI-fixes` (PR #49) is merged into this branch because items 1 and 3 change the reworked wallet; once PR #49 is merged into `policy-engine-daemon`, this branch's PR shows only its own commits. Item 1 was first committed on `policy-engine-daemon-limits` and reverted there.

| # | Item | Status |
|---|---|---|
| 1 | INADEQUACIES #53: executor re-sends get a speed (Economy / Normal / Express, picked on the setup card by click or Tab + arrows) and a ceiling (2x / 4x / 8x the first fee, never above 0.5% of the run's value); runs pending 30 min warn in `query mandates` (D118) | Done |
| 2 | INADEQUACIES #13: payees are retired, never deleted; paying by name uses the active one; a payment to a retired address is flagged on the card; a retiring payee (live mandate) can be paid by name only with the policy password; a mandate with more than 4 payments left pays once more, then its cancel card opens on the next connect (D119) | Done |
| 3 | INADEQUACIES #68: the prompt-guard flag is kept by the engine (`strike` op, `ready.flagged`) for 24 h, cleared early with `/unflag` and the policy password (D120) | Done |

Left out on purpose: #61 (a 4-character policy password is intended for now), #20 and #48 (low impact).

**Shared contract:** `types.rs`, `lib.rs` and `main.rs` are unchanged. `engine-proto` gains `Card.speed`, `Answer::Approve.speed`, `SPEEDS` (item 1), `Ready.cancel_due` and `DueCancel` (item 2), and `Admin::Strike`, `Admin::Unflag` and `Ready.flagged` (item 3). The speed never comes from the pipeline, so `PIPELINE-OUTPUT.md` is unchanged by item 1.

**Testing:** fmt, clippy and `cargo test --workspace` in WSL after each item. The re-send timing is unit-tested only (anvil mines at once); the setup card's speed is checked end to end on anvil in `tests/daemon.rs`.
