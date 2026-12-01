# To be added after the first USDC PR

The first USDC PR pays USDC one payment at a time, on Sepolia (Circle's test USDC) and on anvil (a mock token). What it leaves for later is below, with the files each item touches and a rough size. Add to the list as USDC work turns up more. USDT (policy engine D166) uses the same design and has the same gaps, except that payment requests now work in both tokens.

| What | Why it waits | Where | Size |
|---|---|---|---|
| Batching USDC payments | The batch contracts only move ETH (`to.call{value: ...}`). USDC needs a `payToken` path that pulls with `transferFrom` after an `approve`, new bytecode and new gas estimates. Until then a pay with several USDC payees, or a mix of ETH and USDC, goes out as one transaction per payment. | `policy-engine/contracts/src/BatchPayer.sol`, `BatchExecutor.sol`, `contracts/bytecode/`, `engine/src/batch/`, `daemon/batch.rs` | Large |
| Recurring payments and mandates in USDC | `MandateExecutor` and `RecurringPayer` send ETH only. Each needs a token field in the mandate and a token transfer, and `RecurringPayer` a token deposit. | `contracts/src/MandateExecutor.sol`, `RecurringPayer.sol`, `MandateLib`, `daemon/recurring.rs`, `daemon/autopay.rs` | Large |
| Deposits in USDC | Follows recurring: a USDC deposit into `RecurringPayer`. | `daemon/autopay.rs`, the `deposit` intent | Medium |
| Paying a USDC invoice from a document | The Q-LLM has no token-amount field type, and `assets` read from a document is refused. It needs a `token_amount` type and `assets` set to confirm. | `pipeline/catalog/spec.py`, `pipeline/gate/release.py`, the Q-LLM schemas | Medium |
| Swapping ETH for USDC | `swap` is declared but not built. Uniswap on Sepolia could do it, and `offchain/rates.py` already quotes ETH/USDC. | `daemon/` (new), `offchain/rates.py` | Large |
| Incoming USDC | The Ephemery indexer work (PR #48) reads ETH only; incoming USDC needs ERC-20 `Transfer` logs. | the indexer, `query.rs` | Medium |
| Token allowances | The wallet can't list or revoke `approve`s it has given. | new read and intent | Medium |
| Other tokens | USDT is done (policy engine D166). Another token is one `Token` in `types::TOKENS`, its addresses in `cast::token_address`, a Cedar branch with its caps, and its `<symbol>_tx_cap` / `<symbol>_weekly_cap` fields in `directory` and the pipeline. | `types.rs`, `cast.rs`, `policy/`, `input/directory.rs`, `config.rs`, `pipeline/catalog/` | Small per token |
| User-added tokens | The registry is pinned in the code. A user-added token list behind the policy password would be a new trust surface (look-alike tokens). | `cast.rs`, the `directory` or `network` intent | Medium |
| Paying gas in USDC | Gas is always paid in ETH. Paying it in USDC needs an ERC-4337 paymaster (or EIP-3009 with a relayer), which brings a bundler and trust in the paymaster's operator. | new | Large, research first |
| Onboarding for USDC | Onboarding doesn't ask for USDC caps or show the USDC balance, and doesn't point to Circle's faucet on Sepolia. | `wallet/src/onboard.rs` | Small |
| Home charts per asset | Home keeps ETH and USDC apart, but its charts don't have an asset toggle yet. | `wallet/src/home.rs` | Small |
| A default asset per payee or wallet | A preference so "pay alice 5" means USDC for some payees. | `preferences`, the Preferences card | Small |
