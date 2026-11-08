# Contracts: Architecture

Recurring payments on Sepolia or a local anvil. One contract holds every plan; a keeper calls it in chunks.

## Files

| Path | What |
|---|---|
| `contracts/src/RecurringPayments.sol` | The hub: plans, calendar, processing, admin switches |
| `contracts/src/RecurringDelegate.sol` | EIP-7702 delegate code a payer's EOA points at (deployed by the hub's constructor) |
| `contracts/test/` | Foundry tests: `RecurringPayments.t.sol` (BatchPayer and shared rules), `Recurring7702.t.sol` |
| `contracts/script/Deploy.s.sol` | Deploys to Sepolia or anvil only; deploys a MockUSDC on anvil if `TOKEN` is unset |
| `contracts/bot/process-due.sh` | Keeper: calls `processDue` until `pendingWork()` is false. Keystore only, Sepolia or anvil only |

## Plan record

| Field | Meaning |
|---|---|
| `payer`, `payee` | Who pays, who receives (the payee proposed the plan) |
| `token` | The hub's one ERC-20, or `address(0)` for native ETH |
| `amount` | Per charge, in the token's smallest unit |
| `intervalDays` | 1 to 365 whole days, set by the payee in the proposal |
| `periodDay` | UTC day number (`timestamp / 86400`) the next charge is for |
| `scheduledDay` | Calendar day holding the plan's live entry; 0 = not scheduled |
| `failCount` | Failed attempts in a row |
| `mode` | `BatchPayer` or `Delegated7702`, chosen by the payer |
| `status` | `Proposed`, `Active`, `Paused`, `Failed`, `Cancelled` |

## Lifecycle

```
payee: propose ──► Proposed ──payer: accept(mode)──► Active ◄──payer: resume── Paused / Failed
                                                       │  ▲
                                         charge fails  │  │ retry succeeds
                                                       ▼  │
                                                     Failed (retry next day, up to 3 times)
payer or payee: cancel ──► Cancelled (final)
```

Terms never change after a proposal. A new amount or interval is a new proposal the payer accepts, then the old plan is cancelled.

## Payment modes

| Mode | Setup by payer | How money moves | Tokens |
|---|---|---|---|
| `BatchPayer` | `approve(hub, amount)` on the token once | Hub calls `token.transferFrom(payer, payee, amount)` | ERC-20 only |
| `Delegated7702` | EIP-7702 authorization to `hub.delegate()` | Hub calls `payer.pay(token, payee, amount)`; the delegate code runs as the payer's account | ERC-20 and ETH |

In 7702 mode the hub first checks `payer.codehash == keccak256(0xef0100 ++ delegate)`, and expects `pay`'s selector as the return value. A plain EOA would otherwise accept the call and move nothing.

## Calendar and processing

- `_calendar[day]` is a list of plan ids due that day. A plan is due from 00:00 UTC of its day.
- `cursorDay` / `cursorIndex` record where the last `processDue` stopped.
- `processDue(maxCount)` visits at most `MAX_CHUNK` (50) entries and skips at most 366 empty days per call. It never reads days in the future, so it only touches due plans.
- An entry is live only if `plan.scheduledDay == day`. Pausing, cancelling, resuming and charging all move or clear `scheduledDay`, so leftover entries are skipped.
- A successful charge moves `periodDay` to the first billing day after today on the plan's rhythm: missed periods are skipped, never charged in a lump.
- A failed charge sets `Failed`, and schedules a retry tomorrow while `failCount <= 3`. After that the payer must `resumePlan`.

## Safety

| Threat | Protection |
|---|---|
| Charging someone who never agreed | Only the payer can accept; the payee only proposes |
| Double charge | Entry consumed (`scheduledDay = 0`) before the transfer; `periodDay` moves past today on success |
| Reentrancy | `nonReentrant` on every state-changing function |
| One bad payment blocking a batch | Low-level calls capped at 200k gas; ETH to the payee capped at 50k; failures are recorded, never reverted |
| Caller sends too little gas so good payments fail | `InsufficientGas` revert if the callee can't get its full 200k |
| Huge loop | 50 entries and 366 days per call at most |
| Emergency | `pauseAll` (owner) stops proposals, accepts, resumes and charges; payers can still pause and cancel |
| Oversized payment | `maxAmount[token]`, checked at proposal and again at every charge |
| Malicious token | Only the one token fixed at deployment, plus ETH |
| Lost admin | `renounceOwnership` disabled; ownership transfer is two-step |

## Networks

Sepolia (11155111) and anvil (31337) only. The deploy script and the bot refuse any other chain ID.
