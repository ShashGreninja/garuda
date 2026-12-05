# Models: per-role backends and the fallback policy

Status: **Built.** Python model layer: `earlier revision`. `serve.py` wiring: `earlier revision`. Wallet side: `earlier revision` (policy engine D111), replaced by the Preferences card's provider and model per role (D136, no fallbacks or `ping` from the wallet).

Code: `pipeline/core/config.py` (`Settings`, parsing), `pipeline/core/models.py` (`ModelGateway`). Input format: `reference/PIPELINE-STDIO.md` section 5. Decisions: pipeline D55 (protocol), D58 (roles and fallback).

## Roles and backends

| Role | Caller | Masked when remote |
|---|---|---|
| `pllm` | `pllm/planner.py` (one call per message) | wallet and payee names, emails, phone numbers |
| `qllm` | `qllm/extractor.py` (one call per document chunk) | the above plus addresses (`CloudMasker(mask_addresses=True)`) |

Each role has a `primary`, an optional `fallback` and `on_fail`. A model reference is `{backend, model}` plus `endpoint` for `remote`.

| Backend | Client | Where |
|---|---|---|
| `local` | `ChatOllama(model, base_url=local.host, temperature=0, format=grammar_schema(schema))`, `num_ctx` 16384 for each role (`QLLM_NUM_CTX`, `PLLM_NUM_CTX`); for the Q-LLM `reasoning=False` when the model can think (`config.ollama_thinks`, its `/api/show` capabilities), no flag otherwise (D115) | `local.host`, loopback only |
| `remote` | `ChatOpenAI(model, api_key, base_url, temperature=0, max_retries=2)` | `remote.<endpoint>.base_url`: any OpenAI-compatible server (OpenRouter, Groq, llama.cpp, vLLM, LM Studio, a zkAPI client) |

The clients sit in `models.KINDS`, a dict keyed by backend; a third kind is one entry there plus one value in `config.BACKENDS`. OpenRouter's `provider.data_collection: deny` is sent only when the endpoint host is `openrouter.ai`. An empty key is sent as a placeholder (local servers take any key).

## A call

1. Try the primary. A `local` primary is first checked with `ollama_has(host, model)` (one `/api/tags` request, cached per host and model for 60 s), so a missing Q-LLM model doesn't block the P-LLM.
2. The JSON Schema goes into the system prompt; the first JSON object in the reply is validated. One repair message on invalid output.
3. Failure = unreachable, timed out, HTTP error, model not pulled, or JSON still invalid after the repair. Then `on_fail`:

| `on_fail` | Does |
|---|---|
| `auto` | Calls the fallback |
| `off` | Raises `E_MODEL_UNAVAILABLE` naming the failure |
| `ask` | Calls `ask_fallback(role, failed, error, fallback)` (the wallet's `ui fallback`). `once`: fallback for this call. `always`: fallback, and the role is `auto` for the rest of the process. `never`: raise, and the role is `off` for the rest of the process. No `ask_fallback` given: raise |

No fallback set: raise. Both fail: raise naming both. `ModelResult.backend` / `.model` name the model that answered.

`cloud_allowed=False` on `invoke_json` means "no remote model for this call": a remote reference counts as a failure and the policy above applies.

Error and ping messages come from `models.describe()`: HTTP status, "timed out", "unreachable" or the exception class name. Never `str(exc)`, which can carry a URL or part of a key.

## Masking

Every `remote` call is masked: the caller's `CloudMasker`, or a PII-only `CloudMasker()` when the caller passed none. Tokens in the reply are mapped back before validation. `local` calls are not masked. The wallet asks the user once before it configures a remote model (ENGINE-SOCKET section 4).

## `ping`

`ModelGateway.ping(role, which)` makes one real call to the primary or fallback with the system prompt `Reply with exactly {"ok": true}` and the user text `ping`: no user data, timeout `min(30 s, configured)`. It returns `{ok, backend, model, message}`; `message` is safe to show. A local ping also drops the cached `ollama_has` answer, so a model pulled after a failed turn is seen at once.

## Settings

`Settings.from_config(cfg)` is the wallet path. It reads no files and no environment, and refuses with `E_CONFIG`:

- unknown keys at any level, missing `pllm`/`qllm`/`primary`/`backend`/`model`/`base_url`;
- `backend` other than `local`/`remote`; a `remote` reference without an `endpoint` present in `remote`; a `local` reference with an `endpoint`;
- `on_fail` other than `auto`/`ask`/`off`; `safety` other than `easy`/`medium`/`hard`; `default_payer` not a string or null;
- `base_url` that isn't `https://`, or `http://` to `127.0.0.1`/`localhost`; any URL with a user, password, query or fragment (the URL is never echoed in the error);
- `local.host` not on `127.0.0.1`/`localhost` (local calls are unmasked, so they must stay on this machine);
- a timeout that isn't a number in (0, 600].

Defaults for optional parts: `fallback` null, `on_fail` `off`, `local` `http://127.0.0.1:11434` / 60 s, `remote` `{}`, endpoint `key` empty / `timeout` 90 s, `safety` `medium`. Keys are `pydantic.SecretStr` with `repr=False`: they appear in no repr, log or error.

`Settings.from_env()` is the dev and test seed (`pipeline/.env`):

| Variable | Becomes |
|---|---|
| `PLLM_MODEL`, `QLLM_MODEL` (defaults to `PLLM_MODEL`) | the `local` model per role |
| `OLLAMA_HOST` | `local_host` |
| `PIPELINE_BACKENDS` (`cloud,local`) | order: the first usable backend is the primary, the second the fallback, `on_fail` `auto` |
| `PIPELINE_ALLOW_CLOUD=1` and `OPENROUTER_API_KEY` | both needed for a `remote` reference to endpoint `openrouter` |
| `PIPELINE_CLOUD_ROLES` (`pllm`) | the roles that may get the remote reference |
| `OPENROUTER_MODEL`, `OPENROUTER_MODEL_PLLM`/`_QLLM` | the remote model |
| `PIPELINE_LOCAL_TIMEOUT`, `PIPELINE_CLOUD_TIMEOUT` | the timeouts |

A role left with no usable backend gets the local model. `OPENROUTER_DATA_COLLECTION` is gone: OpenRouter always gets `deny`.

## Tests

`pipeline/tests/core/test_models_config.py` (fake factories, no network except one refused loopback port). Live: `PIPELINE_LIVE_TESTS=1 uv run pytest pipeline/tests/live`, settings built with `from_config` from the JSON file in `PIPELINE_LIVE_CONFIG`, or from `pipeline/.env`; skipped when no model answers a `ping`.
