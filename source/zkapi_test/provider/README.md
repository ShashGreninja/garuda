# Anvil-test provider: Ollama with fake billing, and a mock ETH/USD feed

ANVIL TEST ONLY. Python 3 standard library, no installs. Both servers bind to
127.0.0.1 only. Run these commands from the submission’s `source/` directory.

```sh
bash zkapi_test/provider/run.sh start    # background; waits until both answer
bash zkapi_test/provider/run.sh status
bash zkapi_test/provider/run.sh stop
bash zkapi_test/provider/run.sh fg       # foreground, Ctrl-C stops both
```

Pids, logs (`provider.log`, `feed.log`) and the key store (`keys.json`, 0600) are
in `zkapi_test/run/provider/`. Delete `keys.json` while stopped to start
with no keys.

## 1. Provider, `http://127.0.0.1:43180` (`provider.py`)

Stands in for OpenRouter as zkapi serverd's lease source (`openrouter`, not
`oa_org`), and for the OA issuer's public model policy that the Go client reads.

| Route | Auth | What |
|---|---|---|
| `POST /v1/keys` | management key | Create a runtime key: `{name, limit (USD), expires_at (ISO, Z), include_byok_in_limit}` → `{key, data:{hash, limit, expires_at (echoed exactly), include_byok_in_limit, usage, byok_usage, disabled, ...}}` |
| `GET /v1/keys?offset=N` | management key | List keys (100 per page; empty `data` past the end) |
| `GET /v1/keys/{hash}` | management key | `{data:{usage, byok_usage: 0, disabled, ...}}`, read by settlement |
| `PATCH /v1/keys/{hash}` `{"disabled": true}` | management key | Disable; answers `{data:{disabled: true, ...}}` |
| `DELETE /v1/keys/{hash}` | management key | `{"deleted": true}`; 404 if unknown or already deleted |
| `POST /v1/chat/completions` | runtime key | Forwarded to Ollama's `/v1/chat/completions`; `stream` false or true (SSE) |
| `GET /v1/models` | none | OpenAI-style list of the accepted model ids |
| `GET /chat/model-tickets` | none | `{"<model id>": 1, ...}` (tier 1 = $1 request budget in the Go client) |
| `GET /chat/pinned-models` | none | `{"disabled_models": []}` |
| `GET /health` | none | `{ok, ollama_model}` |

A runtime key is refused with 401 when it is unknown, disabled, deleted or
expired, and with 402 when its usage plus the minimum charge would pass its limit.

**Models.** Listed and accepted: the wallet's Preferences presets
`qwen/qwen3.8-27b`, `gpt-4.1-mini`, `meta-llama/llama-3.3-70b-instruct`,
`qwen2.5:7b-instruct`, walletd's default `openai/gpt-4o-mini`, **every installed
Ollama model** (here `qwen3:8b`, `gemma4:e2b`), and anything in
`PROVIDER_EXTRA_MODELS` (comma-separated). A request for an installed Ollama model is
answered by that model, so changing the wallet's Planner/Extractor model really switches
models; any other id is answered by `OLLAMA_MODEL`. The reply reports the requested id,
and `provider.log` has one `chat requested=… ollama=… response_format=…` line per call.
`/health` lists `ollama_installed` and `models`. Default `OLLAMA_MODEL`:
`qwen2.5:7b-instruct` if installed, else `qwen3:8b`, else the first installed model.

**Fake billing (deterministic).**
`cost_usd = max(FAKE_MIN_USD_PER_CALL, (prompt_tokens + completion_tokens) × FAKE_USD_PER_1K_TOKENS / 1000)`,
defaults $0.002 per 1k tokens and $0.0001 minimum, using Ollama's token counts.
The cost is added to the response's `usage.cost` and to the key's `usage`. A
stream asks Ollama for a final usage chunk; if a stream ends without one (client
gone), it bills about one token per 4 streamed characters. An Ollama error is
billed the minimum. serverd turns the key's `usage` (USD) into credits at
settlement and clamps it to the lease's proof bound.

## 2. Mock ETH/USD feed, `http://127.0.0.1:43181` (`price_feed.py`)

JSON-RPC for serverd's `--native-billing-rpc-url`. `eth_call` to
`0x0000000000000000000000000000000000001234` answers `decimals()` (8),
`latestRoundData()` and `getRoundData(uint80)`; any block tag (serverd reads
`finalized`). Every other request (`eth_chainId`, the vault's
`0x4d1352fd` unit read, ...) is passed to `ANVIL_RPC` unchanged, so serverd sees
the real chain id.

Price: `ETH_USD` (default 2500) × 1e8. Rounds are stable, because serverd re-reads
the quoted round with `getRoundData` and needs identical data: round k has
`updatedAt = start − 1 + (k − 1) × ROUND_SECONDS` (default 1800 s), and a new
round starts every `ROUND_SECONDS`. A round that doesn't exist yet reverts.

## Env

`OLLAMA_URL` (http://127.0.0.1:11434), `OLLAMA_MODEL`, `ANVIL_RPC`
(http://127.0.0.1:8545), `PROVIDER_MANAGEMENT_KEY` (`local-only-management-key`),
`ETH_USD` (2500), `FAKE_USD_PER_1K_TOKENS`, `FAKE_MIN_USD_PER_CALL`,
`ROUND_SECONDS` (1800), `PROVIDER_EXTRA_MODELS`.

## What serverd and the deployment file need

serverd (`zkapi-walletd-anvil serverd`, i.e. the `zkapi` binary):

```
--openrouter-api-base http://127.0.0.1:43180        # bare origin: serverd adds /v1
--openrouter-management-key local-only-management-key   # or ZKAPI_OPENROUTER_MANAGEMENT_KEY
--native-billing-rpc-url http://127.0.0.1:43181
--native-price-feed-address 0x0000000000000000000000000000000000001234
--native-price-feed-decimals 8
--native-price-max-age-seconds 3600                 # must be > ROUND_SECONDS
```

Leases then carry `openrouter_api_base = http://127.0.0.1:43180/v1`.

Anvil deployment file (`ZKAPI_ANVIL_MANIFEST`):

- `privacy_mode.openrouter_inference_base`: `http://127.0.0.1:43180/v1` (walletd
  and the Go client require the lease base to equal it exactly)
- `privacy_mode.issuer_url`: `http://127.0.0.1:43180` (model policy routes)
- `native_price_feed_address`: `0x0000000000000000000000000000000000001234`
- `native_price_feed_decimals`: 8
- `native_price_max_age_seconds`: the same value as serverd's
  `--native-price-max-age-seconds` (the Go client checks
  `expires_at − updated_at` equals it)
