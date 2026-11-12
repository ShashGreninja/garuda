# Plan daemon-recurring: recurring payments on the daemon

**Branch:** `daemon-recurring` (from `policy-engine-daemon`)
**Parent doc set:** `docs/policy-engine/`

Background: [ARCHITECTURE.md](ARCHITECTURE.md) · [DECISIONS.md](DECISIONS.md) (D84, D85) · [ISSUES.md](ISSUES.md) (I38) · [INADEQUACIES.md](INADEQUACIES.md) (#17, #18, #44, #48-#50) · [../ENGINE-SOCKET.md](../ENGINE-SOCKET.md)

## What this branch builds

A `recurring` request on the daemon, with no signature per cycle and nothing handed to a process outside the engine. The user picks the method per request; two methods, one per commit.

| Method | Who pays each cycle | Signatures | Commit |
|---|---|---|---|
| EIP-7702 mandate | The payee calls `collect` on the payer's account | One, for the whole schedule | 1 (done) |
| BatchPayer | A daemon-held executor key runs due cycles from a deposit | One to set up and fund; the executor signs runs | 2 (next) |

EIP-7702 is used only for recurring, never for one-off batches (those use the BatchPayer, D81).

## Commit 1: EIP-7702 mandates (D84, D85)

- **Contract:** `MandateExecutor` + `MandateLib` (`policy-engine/contracts/src/`), forge tests in `test/Mandate.t.sol` (self-only admin, payee-only collect, due cycles up to `count`, monthly clamping, one `CyclePaid` per cycle, `collectMany`, reentrancy, pause/resume with and without missed cycles, cancel and `cancelAll`, receiving ETH and NFTs, a fuzz test against a reference, due-day vectors shared with the engine).
- **Signer:** type 4 in `daemon/sign.rs` (`authorize`, `authority`, `unsigned_7702`, `authorizations`; `sign`, `check`, `priced`, `repriced` accept type 4). `pay::approve_with_key`.
- **Daemon:** `daemon/recurring.rs` (`create`, `change`, `scan`, `list`), hooked into `submit`, `admin` and `reconcile`. Proto: `Query::Mandates`, `Admin::MandatePause`, `MandateResume`, `MandateCancel`, `MandateRevoke`.
- **Logging:** history schema v4 (`cycle`, `due_at`, `ux_cycle`, `mandates`, `mandate_events`), one row and one ledger entry per collected cycle dated at its due date, reserved weekly headroom (`storage::reserved`, `query caps`).
- **Wallet:** `every week pay vinay 0.01 4 times [from savings] [start <date>]`, `mandates`, `pause|resume|cancel mandate <id> [pay missed] [from <wallet>]`, `revoke mandates`; history rows show `recurring: <mandate> 3/12`.
- **Tests:** unit tests in `sign.rs`, `storage.rs` (`a_v3_history_migrates_to_v4`, `a_cycle_is_logged_once`, `mandate_events_record_the_lifecycle`, `reserved_cycles_reduce_weekly_headroom`), `store.rs` (`a_late_collect_counts_in_its_due_week`), `batch/abi.rs` (calldata against `cast calldata`), `batch/mandate.rs` (due days against the contract's vectors); `tests/batch_anvil.rs` checks the MandateExecutor bytecode against `forge inspect`; `tests/daemon.rs` `recurring` runs create (deploy plus type 4 on one card), collect, a reset scan, catch-up with `collectMany`, the headroom refusal, pause/resume/cancel/revoke, "never pending" and a foreign delegation refused, on anvil.

## Commit 2: recurring paid from a deposit (D86, D87, D88)

The user chooses the method per recurring request: `method: "7702"` (commit 1, the default) or `"batch_payer"`. The engine's executor key pays every due cycle from a deposit, so nobody approves each cycle.

1. **`RecurringPayer` contract** (`policy-engine/contracts/src/RecurringPayer.sol`, tests in `test/RecurringPayer.t.sol`). Not the stateless BatchPayer: one per payer, owned by the payer, built on `MandateLib`, holding the deposit and the mandates (ids from 1 000 001). The constructor registers the first mandates and the deposit, so a first setup is one deploy. Owner only: `addMandates` (payable, with `(alignDays, skipMissed)` terms), `pause`, `resume`, `cancel`, `withdraw`, `setExecutor`. Owner or executor: `runDue(ids)`, which emits the same `CyclePaid` as the MandateExecutor and `CycleUnpaid` for a cycle it can't pay. No payee `collect`.
2. **Request fields:** `method`, `deposit_cycles`, `align_days`, `skip_missed` in `input/recurring.rs` and `RecurringRequest` (`types.rs`, a shared file). PIPELINE-OUTPUT, pipeline D4 and pipeline I4.
3. **Executor key** (`daemon/autopay.rs`, `sign::new_keystore`): one keystore per payer under `executors/`, one random password beside it, both 0600. Rotation (`recurring_rotate`) moves the old key's gas to the new one.
4. **Scheduler:** `autopay::tick` inside `reconcile` (every 5 minutes and `clear_pending`), not a thread of its own. Runs are split by `eth_estimateGas` against `plan::limits` at the CLI's 25% block share, from the saved profile or the bundled one (`profile::bundled`); `admin calibrate` refreshes it. Executor transactions are tracked in `meta` `rp_run:` and re-sent at +25% fees after 10 minutes, not through `broadcasts` and the watchdog (which ask the user).
5. **Deposit management:** `recurring_fund`, `recurring_withdraw` (with `sweep_gas`), both on cards. `query mandates` gains `deposits` with warnings. A short deposit is run once a day so the contract logs it `unpaid`.
6. **Logging:** D85 unchanged for cycles. History schema v5: `mandates.contract_address`; `mandate_events` kinds `run` (executor gas), `unpaid`, `deposit`, `withdraw`, `executor`, with `amount_wei`.
7. **Tests:** 14 forge tests (executor limits, deposit accounting, short deposit, refusing payee, align, skip, gas bound); unit tests for the keystore, the v5 migration, the parser and the calldata; `tests/daemon.rs` `autopay`: setup card, runs with no prompt and one row per cycle, nothing re-run, a short deposit reported once, top-up, pause through the contract, rotation, withdraw and gas sweep.
8. **Not done:** a payee `collect` from the deposit, per-mandate deposit accounting, and a fee ceiling for re-sent runs (INADEQUACIES #52, #53).

## Shared files

Commit 2 changes `policy-engine/engine/src/types.rs`: `RecurringRequest` gains `method`, `deposit_cycles`, `align_days` and `skip_missed`, and there is a new `RecurringMethod` enum. `lib.rs` and `main.rs` are unchanged. The parent branch (`policy-engine-daemon`) should know this branch owns the daemon's type 4 signer (`daemon/sign.rs`), the executor key (`daemon/autopay.rs`, `sign::new_keystore`) and changed `pay::approve_and_sign` into a wrapper over `approve_with_key`.
