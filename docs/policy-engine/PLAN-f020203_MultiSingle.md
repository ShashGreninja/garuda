# Plan: `f020203_MultiSingle`, Multi-Payee Pay Runs (Batched or Not)

**Owner:** Nazo · **Branch:** `f020203_MultiSingle` (PR targets `f0202_recurringpolicy`, the nearest existing parent) · **Built on:** `f020202_BatchAndSend` (fast-forwarded in, 2026-11-08)

Background: [ARCHITECTURE.md](ARCHITECTURE.md#multi-payee-pay-runs-f020203) · [DECISIONS.md](DECISIONS.md) (D46-D51) · [ISSUES.md](ISSUES.md) (I23-I27) · [INADEQUACIES.md](INADEQUACIES.md) (24-29)

## Goal

Run a one-off `pay` request with several payees the way the user chose in advance: A (no batching), B (all or nothing, default), B.1 (all or nothing per chunk) or B.2 (each payment on its own). Decide whether batching pays off and say so, build the chunks, send them with `cast`, watch them, and report every payment's outcome with its id, address and amount.

## Decisions taken with the user (2026-11-08/09)

| Topic | Decision |
|---|---|
| Base | Merge `f020202_BatchAndSend` and reuse its contracts, calibration and `cast` helpers |
| Nonces | One wallet, sequential nonces, all broadcast at once; a watchdog; speed-ups asked each time (D48) |
| Screens | ratatui for the approval screen, functional before pretty; status as printed lines |
| Password | The policy password; only trying to change the mode asks for it; settings changes always need it; three wrong tries cancel the run (D47) |
| Mode A failures | Keep sending the rest and report (D46) |
| Chunks | Sized purely for gas (fewest chunks); B.1 equals B until a run needs several chunks |
| Payees with code | Always separate transactions |
| Method | The user's: asked on a wallet's first batched run, saved in settings, changed behind the password |
| `MAX_PAYEES` | 100 (D50) |

## Ownership

| Owned by this branch | Shared (changed, owners told: I23) | Same owner (f020202) |
|---|---|---|
| `src/multi/**`, `tests/multi_anvil.rs`, `payChunk` in both contracts and their tests, this plan | `src/lib.rs`, `src/main.rs`, `src/input/mod.rs` (`MAX_PAYEES`), `Cargo.toml` | `src/batch/{abi,chain,plan,run}.rs`, `contracts/bytecode/*.hex`, `tests/batch_anvil.rs` |

## Tasks

1. Contracts: `payChunk` with events and refund, forge tests, bytecode re-exported (done).
2. `settings.rs`, `plan.rs`, `send.rs`, `screen.rs`, `flow.rs` (done).
3. Wiring: `run` hands multi-payee runs over; `settings` subcommand; `MAX_PAYEES` 100 (done).
4. Tests: unit, forge, `tests/multi_anvil.rs` (done); a pseudo-terminal run of the real CLI on anvil (method choice, deploy, screen, `[m]` with wrong and right passwords, B.2 send).
5. Live Sepolia (open, I25).

## Done when

`cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test` and `forge test` pass, and the CLI run on anvil goes from the approval screen to a report with every payment paid.
