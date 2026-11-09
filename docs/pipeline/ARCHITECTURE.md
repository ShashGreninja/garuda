# Off-chain quote provider

The off-chain quote provider fetches indicative ETH/USDC exchange rates from the Uniswap Trading API. It is a data source only: it does not build, sign or broadcast a transaction.

## Modules

| Path | Responsibility |
|---|---|
| `offchain/rates.py` | Validate quote inputs, call Uniswap, validate the response, and return `ExchangeRate` |
| `offchain/tests/test_rates.py` | Unit and boundary tests for the provider |
| `.env.example` | Documents the `UNISWAP_API_KEY` setup and quote command |

## Flow

1. A caller supplies an ETH amount, or accepts the `0.01` ETH default.
2. The provider converts the decimal amount to wei without floating-point arithmetic.
3. It sends an exact-input request for Sepolia ETH to USDC using the Uniswap Trading API.
4. The API response is checked for the expected routing type, chain, tokens, input amount and bounded integer output.
5. The provider converts the output from USDC base units and returns an immutable `ExchangeRate`.

The API requires a `swapper` field even for a quote. Quote-only callers do not provide a wallet; the provider uses an internal nonzero address solely to satisfy that API field.

## Contract

`fetch_exchange_rate()` returns:

- `amount_in`: ETH as `Decimal`
- `amount_out`: USDC as `Decimal`
- `rate`: USDC per ETH as `Decimal`
- `fetched_at`: UTC timestamp
- `base`, `quote`, `source` and `chain_id` metadata

`ExchangeRateError` is raised for invalid input, missing credentials, transport failures, API failures or untrusted response data.

## Limits

- The network is pinned to Sepolia (`11155111`).
- The endpoint is quote-only; no private key, keystore or signing path is used.
- Requests time out after 10 seconds and responses are limited to 1 MiB.
- The caller is responsible for deciding how long a returned rate remains useful.