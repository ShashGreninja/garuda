# Plan: `f04_exchangeratefetch`

## Goal

Provide a reusable, quote-only Uniswap rate provider for off-chain pipeline features.

## Scope

- Fetch Sepolia ETH/USDC exact-input quotes.
- Expose a Python function for other Python features.
- Keep a JSON CLI adapter for manual use and process boundaries.
- Validate all caller input and all untrusted API response fields.
- Do not add wallet, private-key, signing or transaction-broadcast behavior.

## Interfaces

```python
fetch_exchange_rate(
    swapper: str = internal_quote_address,
    amount_eth: str = "0.01",
    *,
    api_key: str | None = None,
) -> ExchangeRate
```

The API key defaults to `UNISWAP_API_KEY`. Callers should prefer `amount_eth=` and handle `ExchangeRateError`.

## Tests

`python -m unittest discover -s offchain/tests -p "test_*.py" -v` covers:

- Request method, endpoint, headers, chain, tokens, protocols and exact-input amount.
- Default quote-only address and environment-based API-key lookup.
- Invalid addresses, amounts, types and uint256 boundaries.
- Wrong chain, routing, tokens, input amount and malformed output amounts.
- Missing fields, malformed JSON and oversized responses.
- HTTP 404, other HTTP failures and transport failures.
- No network call when local validation or credentials fail.

## Status

The implementation and the dedicated 13-test suite are complete. Caching, freshness policy, additional chains and deployment secret isolation remain open issues.
