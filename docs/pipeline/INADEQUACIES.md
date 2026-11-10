# Inadequacies

1. **A quote is indicative, not an execution guarantee.** It does not reserve liquidity, account for later price movement, or send a transaction. A future execution feature would need separate transaction construction, approval and signing controls.
2. **Freshness is not enforced.** `ExchangeRate` records when it was fetched, but callers must decide whether the timestamp is acceptable for their use.
3. **The API key is available to the local process.** The provider does not protect a key from other code running as the same user. A deployment secret manager or separate service would be needed for stronger isolation.