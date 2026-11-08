# Contracts: Decisions

### D1. One hub contract with a day calendar (2026-11-08)
One `RecurringPayments` contract holds every plan. Plans are filed by due day (`_calendar[day]`), not only by billing period, because custom intervals (1 to 365 days) make fixed daily/weekly/monthly groups too coarse, and a per-period group would still have to scan plans that aren't due. Processing reads only days that have arrived.

### D2. Two payment modes, chosen by the payer (2026-11-08)
`BatchPayer` (approve once, hub pulls with `transferFrom`) and `Delegated7702` (EOA delegates to `RecurringDelegate`, which pays from the payer's own balance). The payer picks at `accept` and can switch with `setMode`. Native ETH is allowed only in 7702 mode, since nothing can pull ETH with an approval.

### D3. Our keeper bot triggers processing, not Chainlink or Gelato (2026-11-08)
Batch-payer and EIP-7702 change how money moves, not when, so something still has to send a transaction. `processDue` is permissionless; our cron bot (`contracts/bot/process-due.sh`) or the policy engine calls it. A hosted automation service can be added later without contract changes.

### D4. The payee proposes, the payer accepts (2026-11-08)
The organisation (payee) sets the amount and interval. Nothing is charged until the payer accepts. Proposals are immutable, so a payee can't change terms between the payer reading and accepting them.

### D5. Whole UTC days, intervals 1 to 365 (2026-11-08)
A plan is due from 00:00 UTC of its day. Day granularity keeps the calendar simple and means every entry in a past or current day is due.

### D6. Missed periods are skipped, failed charges retried 3 times (2026-11-08)
If processing is late or a plan was paused, only one charge happens and the schedule continues on its original rhythm. A failed charge is retried daily up to 3 times, then waits for the payer to resume. Chosen so a payer is never hit by a surprise lump charge.

### D7. Single fixed ERC-20 plus ETH (2026-11-08)
The token is set at deployment. This rules out fee-on-transfer and malicious tokens, and lets the hub cap gas per call safely.
