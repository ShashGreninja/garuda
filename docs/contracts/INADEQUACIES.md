# Contracts: Inadequacies

Limits the contracts don't handle yet, and what would fix each one.

| Limit | What is not protected | Fix |
|---|---|---|
| Not audited | Bugs in `RecurringPayments` or `RecurringDelegate` could lose funds. Testnet only. | External review before any non-test use |
| BatchPayer approvals | A payer who approves `type(uint256).max` exposes their whole balance to a hub bug | UI should approve a bounded amount (e.g. 12 charges); consider EIP-2612 permits |
| 7702 delegation is all-or-nothing | A delegated EOA trusts the hub with its whole balance (for accepted plans only); a hub bug could drain it. One EOA can only have one delegate, so it can't also use another 7702 wallet | Audit; possibly per-plan limits stored in the delegate |
| Keeper liveness | If nobody calls `processDue`, payments are late (never lost, never double-charged) | Monitor `pendingWork()`; a second keeper or a hosted automation service as backup |
| Keeper gas | The keeper pays gas and gets nothing back | Optional per-charge fee or a sponsor |
| Fixed-day months | "Monthly" is a fixed number of days, so it drifts against calendar months | Calendar-month mode if needed |
| One token per deployment | A second stablecoin needs another deployment | Owner-managed token allowlist (only for vetted tokens) |
| Calendar storage grows | Processed calendar entries aren't deleted | Delete entries as they're consumed if gas costs matter |
| Missed periods forgiven | A payee can't recover periods skipped while the plan was paused or late | Payee proposes a one-off or new plan |
| Plan discovery | `bin/recurring` has no "list my plans"; ids come from `propose` output | Read `PlanProposed`/`PlanAccepted` logs with `cast logs` |
