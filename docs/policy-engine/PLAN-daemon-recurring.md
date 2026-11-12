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

## Commit 2 (next): recurring through a BatchPayer

The user chooses the method per recurring request: 7702 (commit 1) or BatchPayer. An off-chain signer inside the engine pays every due cycle in batches, so nobody approves each cycle.

1. **`RecurringPayer` contract.** One per payer, owned by the payer's wallet, built on `MandateLib`.
   - `deposit` / `withdraw`, owner only: the payer funds the schedule in advance, since the contract can only spend what it holds.
   - `addMandates`, `pause`, `resume`, `cancel`, owner only.
   - `setExecutor(addr)`, owner only.
   - `runDue(ids)`, owner or executor: pays every due cycle of those mandates in one transaction and emits the same `CyclePaid` events, so D85's logging is reused unchanged.
   - Optionally `collect` by the payee from the deposit too, as with 7702.
2. **Executor key held by the daemon.** A separate Foundry keystore the daemon creates; its password in the engine user's state (0600). It holds gas money only and can only call `runDue` (no withdraw, no new mandates). Rotate with `setExecutor`, revoke with `setExecutor(0)`. This is the off-chain signer, inside the engine. New key handling: a DECISIONS entry and a threat note (INADEQUACIES #17 becomes "automatic by design").
3. **Scheduler in the daemon.** A timer thread like reconcile (`try_lock` on `Ctx::busy`) that runs due cycles with the CLI's batching logic: `batch::plan::{payments, slots, day_plan, limits}`, `align_days`, `skip_missed`, the 25% block share and the live `cast estimate` demotion. Gas is counted in units, as on the CLI. The knobs, the bundled gas profile and a `calibrate` admin op (manual refresh) come in here.
4. **Deposit management.** The setup card shows the deposit the whole schedule needs plus gas for the executor. Top-up and withdraw are admin ops with cards. `query mandates` warns when the deposit or the executor's gas won't cover the next cycles; a run that can't pay logs a `failed` event, never skips silently.
5. **Logging.** The same `CyclePaid` → history row and ledger entry. Executor gas per run as a `mandate_events` kind `run` with `gas_cost_wei` and the hash. Executor transactions go through `broadcasts` so the watchdog can speed them up; the executor signs in-process with `sign.rs` type 2.
6. **Reuse:** `daemon/batch.rs` (deploy card, `outcomes`) and `batch::state` for the per-payer contract record.
7. **Tests:** forge tests for `RecurringPayer` (executor limits, deposit accounting, `runDue` batching); a daemon anvil test where the scheduler pays due cycles with no prompt and logs exactly one row per cycle; insufficient deposit; executor rotation; both methods side by side on two wallets.
8. **Docs:** DECISIONS (executor key, scheduler), INADEQUACIES #17 and the threat notes, ENGINE-SOCKET, ARCHITECTURE.

## Shared files

`policy-engine/engine/src/{types.rs,lib.rs,main.rs}` are not changed. The parent branch (`policy-engine-daemon`) should know this branch owns the daemon's type 4 signer (`daemon/sign.rs`) and changed `pay::approve_and_sign` into a wrapper over `approve_with_key`.
