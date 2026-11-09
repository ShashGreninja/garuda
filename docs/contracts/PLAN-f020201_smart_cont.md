# Plan: `f020201_smart_cont`, Recurring Payments Contract

**Branch:** `f020201_smart_cont` (from `f0202_recurringpolicy`) · **Sibling:** `f020202_BatchAndSend` (merged into `f0202_recurringpolicy` by PR #13)

Background: [ARCHITECTURE.md](ARCHITECTURE.md) · [DECISIONS.md](DECISIONS.md) · [ISSUES.md](ISSUES.md) · [INADEQUACIES.md](INADEQUACIES.md)

## Scope

- `RecurringPayments` hub: propose / accept / setMode / pause / resume / cancel, chunked `processDue`, failure retries, global pause, per-token max amount.
- `RecurringDelegate`: EIP-7702 delegate for `Delegated7702` mode.
- Foundry tests, deploy script (Sepolia and anvil only), keeper bot.
- `bin/recurring`: the cast front end for every step, and `bin/demo-anvil.sh`.

## Setup

```sh
cd contracts
forge install OpenZeppelin/openzeppelin-contracts@v5.4.0 foundry-rs/forge-std@v1.10.0
forge fmt --check && forge build && forge test -vv
anvil &                      # in another terminal
bin/demo-anvil.sh
```

## Tasks

| # | Task | Status |
|---|---|---|
| 1 | Hub and delegate contracts | Done |
| 2 | Tests: lifecycle, chunking, failures, pause, gas griefing, reentrancy, 7702, fuzz | Done, 33 pass |
| 3 | Deploy script and keeper bot | Done |
| 4 | cast front end (`bin/recurring`) and anvil demo | Done, demo runs end to end on anvil |
| 5 | Deploy to Sepolia (I3) | To do |
| 6 | Integration with the policy engine's `batch` module (I1, I2) | To do |
| 7 | Keep the two 7702 delegates separate (D12); rename `BatchPayer` mode to `Allowance` and record the engine caps gap (D13) | Done |

## Interface other branches build against

```solidity
propose(address payer, address token, uint128 amount, uint16 intervalDays, uint32 firstDueDay) returns (uint256 id) // payee
accept(uint256 id, Mode mode)                    // payer; Mode: 1 = Allowance, 2 = Delegated7702
setMode(uint256 id, Mode mode)                   // payer
pausePlan(uint256 id) / resumePlan(uint256 id)   // payer
cancelPlan(uint256 id)                           // payer or payee
processDue(uint256 maxCount) returns (uint256 attempted, bool more) // anyone
pendingWork() returns (bool)                     // view
getPlan(uint256 id) returns (Plan)               // view
delegate() returns (address)                     // 7702 target for payers
```
