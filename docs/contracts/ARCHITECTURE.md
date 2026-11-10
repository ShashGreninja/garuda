# Contracts: Architecture

Recurring payments on Sepolia or a local anvil. One contract holds every plan; a keeper calls it in chunks.

## Files

| Path | What |
|---|---|
| `contracts/src/RecurringPayments.sol` | The hub: plans, calendar, processing, admin switches |
| `contracts/src/RecurringDelegate.sol` | EIP-7702 delegate code a payer's EOA points at (deployed by the hub's constructor) |
| `contracts/test/` | Foundry tests: `RecurringPayments.t.sol` (Allowance mode and shared rules), `Recurring7702.t.sol` |
| `contracts/script/Deploy.s.sol` | Deploys to Sepolia or anvil only; deploys a MockUSDC on anvil if `TOKEN` is unset |
| `contracts/bin/recurring` | The `cast` front end: deploy, propose, approve, delegate/revoke (EIP-7702), accept, set-mode, pause, resume, cancel, show, status, process; anvil-only mint and warp |
| `contracts/bin/demo-anvil.sh` | End-to-end run on a local anvil with its unlocked dev accounts: both modes, a failing payer, time travel |
| `contracts/bot/process-due.sh` | Keeper for cron: runs `recurring process`. Keystore only, Sepolia or anvil only |
| `contracts/deployments/<network>.env` | `HUB`, `TOKEN`, `DELEGATE` written by `recurring deploy` (`anvil.env` is gitignored). With `HUB` exported instead, `TOKEN` and `DELEGATE` are read from the hub (`token()`, `delegate()`) |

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
| `mode` | `Allowance` or `Delegated7702`, chosen by the payer (`Allowance` was `BatchPayer` before D13) |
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
| `Allowance` | `approve(hub, amount)` on the token once | Hub calls `token.transferFrom(payer, payee, amount)` | ERC-20 only |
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

## Running it with cast (`contracts/bin/recurring`)

Every command checks the RPC's chain ID first, and reads plan terms from the chain before asking for confirmation, so the confirmation screen never shows user-typed or LLM text as fact.

| Who | Step | cast call underneath |
|---|---|---|
| Admin | `deploy <owner> [token] [maxToken] [maxEth]` | `forge create RecurringPayments` (and `MockUSDC` on anvil) |
| Payee | `propose <payer> <token\|eth> <amount> <everyDays> [YYYY-MM-DD]` | `cast send hub propose(...)`; prints the plan id from the `PlanProposed` log |
| Payer, allowance | `approve <amount>` | `cast send token approve(hub, amount)`; a bounded amount is suggested |
| Payer, 7702 | `delegate` / `revoke` | `cast send <self> --auth <delegate> --force` / `--auth 0x0 --force` (`--force` skips cast's own prompt; `confirm` has already asked); refuses if the wallet already runs other code unless `FORCE=1` |
| Payer | `accept <id> allowance\|7702` | `cast send hub accept(id, mode)`; shows today as the first charge when the proposed first day has passed; warns if not delegated or the allowance is below one payment |
| Payer | `set-mode`, `pause`, `resume` | `cast send hub setMode/pausePlan/resumePlan` |
| Payer or payee | `cancel <id>` | `cast send hub cancelPlan(id)` |
| Anyone (keeper) | `process [chunk] [rounds]` | `cast call hub pendingWork()`, then `cast send hub processDue(chunk)` until false; prints paid/FAILED per plan from the logs |

Signing: `ACCOUNT=<keystore>` with `FROM=<address>` (required on Sepolia). On anvil, leaving `ACCOUNT` unset uses `--unlocked --from` with anvil's dev accounts. No command takes a private key. `YES=1` skips confirmations and is refused off anvil.

On anvil without a keystore, `delegate` sets the delegation designator with `anvil_setCode` (an unlocked account can't sign a 7702 authorization). On Sepolia it is a real signed authorization.

## Networks

Sepolia (11155111) and anvil (31337) only. The deploy script and the bot refuse any other chain ID.
