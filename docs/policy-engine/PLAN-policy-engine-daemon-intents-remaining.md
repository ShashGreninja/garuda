# Plan policy-engine-daemon-intents-remaining: the declared intents go live

**Branch:** `policy-engine-daemon-intents-remaining` (from `policy-engine-daemon-intents`)
**Parent doc set:** `docs/policy-engine/`

Background: [../FEATURES.md](../FEATURES.md) · [../PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md) section 3 · [DECISIONS.md](DECISIONS.md) (D46, D81, D83, D85, D87, D91) · [INADEQUACIES.md](INADEQUACIES.md) (#55)

## Scope

Every intent or field the registry marks **Parsed** goes live, except:

| Left out | Why |
|---|---|
| `network` | Needs D92 (`policy-engine-daemon-networks`), which is not on origin yet |
| `query recent` with `results: true` | Blocked by design until inference is local or billed through zkAPI |
| `recurring` with a non-ETH asset | Needs ERC-20 support in MandateExecutor and RecurringPayer; stays `unsupported` (INADEQUACIES) |

## Decisions taken with the user (2026-11-14)

| Topic | Decision |
|---|---|
| `mandate` with several mandates | One card for all of them, one keystore password. A name matching several mandates: the card lists each and the user ticks which |
| `wallet_set_cap` | A cap on the whole payer wallet: `tx_cap` on any one payment, `weekly_cap` on the wallet's total over all payees per chain (recurring reserves counted). Enforced in Cedar beside the payee caps; over it, or loosening it, takes the policy password |
| `tx_control` `"stuck"` | Reuses the watchdog's `Stuck` prompt, walking the pending payments in nonce order, lowest first (nonces mine in order). A hash target goes to `watch::by_hash` as the typed command does |
| `payee_rename`, `tag_rename`, `tag_remove` | As PIPELINE-OUTPUT 3.2: rename always takes the password; `tag_remove` hides the tag (as `admin tag_remove`) |
| Tags on `recurring` | Decided on the card as for `pay` (D91 rule), saved on the mandate and written on every cycle row |
| Tokens | A pinned per-chain table plus typed `token add <address>`: the daemon reads symbol and decimals with `cast`, shows them on a Confirm prompt, then asks the policy password. A symbol clashing with a known token is refused |
| Token caps | The token amount is quoted in ETH (Uniswap v3 QuoterV2 on Sepolia) at approval time and counted against the ETH caps. No quote (anvil, no pool): denied |
| Token recurring | Not built: `unsupported`, logged in INADEQUACIES |
| `swap` | The ETH value sold counts against the wallet caps (no payee). Typed `slippage <bps>` setting, default 50, raising it takes the password. Route: best of fee tiers 500/3000/10000 by QuoterV2. Card shows the quote, the minimum out and the tier |
| `rate` | QuoterV2 through `cast call` on Sepolia; other networks `unsupported` |
| EIP-7702 opt-in | Per wallet, a separate decision: a warning listing 7702's risks, then a second confirmation, then saved. Changing it later takes the policy password. Gates both 7702 batching and 7702 recurring (`method: "7702"`); without it those are refused |
| Batching contracts | Two kept ready: BatchPayer (a normal contract; tokens need an exact `approve` per request, on the same card) and BatchExecutor (the 7702 delegate). Both gain an ERC-20 path. The wallet's method decides which is deployed |
| 7702 delegate clash | One account has one delegate. A wallet with live 7702 mandates (MandateExecutor) can't pick 7702 batching, and the reverse. Logged as an issue, a decision and an inadequacy |
| One tx per payment | A toggle on the card: default the saved mode (A/B/B.1/B.2), switchable to one transaction per payment for this request, ETH and tokens alike. Logged as a decision |

## Stages (one commit each)

1. `mandate`, `deposit`, `tx_control` onto the existing handlers.
2. `config`: `payee_rename`, `tag_rename`, `tag_remove`, `wallet_set_cap` (Cedar, store, caps, `query caps`).
3. Tags on `recurring` (closes the tag half of INADEQUACIES #55).
4. 7702 opt-in, the one-tx toggle on the card, ERC-20 paths in BatchPayer and BatchExecutor, 7702 one-off batching on the daemon.
5. Tokens on `pay`, `rate`, `swap`, `token add`, `slippage`.
6. FEATURES, PIPELINE-OUTPUT (rows to Live), ENGINE-SOCKET, ARCHITECTURE, a testnet transaction per new path.

## Shared files

`types.rs` and `engine-proto` change (new prompts and card fields). Tell the pipeline owner and the wallet owner before merging, and say so in the PR.

## Progress at checkpoint (2026-11-14, paused by the user)

| Stage | State |
|---|---|
| 1. `mandate`, `deposit`, `tx_control` | Done, tested (D97) |
| 2. `config` changes, wallet caps | Done, tested (D98) |
| 3. Tags on `recurring` | Done, tested (D99) |
| 4. 7702 opt-in, one-tx switch, ERC-20 contract paths | Done, tested (D100) |
| 5. Tokens, `rate`, `swap`, `token add`, `slippage` | Done, tested on anvil and on a Sepolia fork (D101) |
| 6. Docs, testnet transaction | Docs written; the real Sepolia transaction before the PR is left |

Nothing is committed yet.
