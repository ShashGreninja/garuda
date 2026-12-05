# Wallet observability and latency observations

This is the December 3 baseline. See the [combined wallet test findings](WALLET-TEST-FINDINGS.md) for how it relates to the extension validation and the December 4 benchmark.

Run on December 3, 2026 (IST) from `MVP-observation-testing` at `31143475`. The wallet, daemon, and Chrome native host were release builds on Ubuntu 24.04.5 under WSL 2. The machine had a Ryzen 7 7840HS and an RTX 3050 Laptop GPU with 6 GiB of VRAM. The run used Chrome for Testing 158, Ollama 0.40.2 with `qwen2.5:7b-instruct` (Q4_K_M), and an isolated Anvil chain (31337) with one-second mining.

## Latency

The planner was the largest measured source of latency. In the two successful direct Ollama payments, it took 5.44–5.97 s out of 8.03–8.54 s end to end. Each row below is one live payment with a warm GPU model and automated approval.

| Front end | End to end | Request to approval | Approval input | Approval to result | Model call | Receipt wait | Jaeger trace ID |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| Chrome | 8.03 s | 6.65 s | 0.16 s | 1.22 s | 5.44 s | 1.12 s | `d6c2a179e18533139756955f55396f6a` |
| Terminal | 8.54 s | 7.14 s | 0.09 s | 1.32 s | 5.97 s | 1.12 s | `c36ecf862fdccd412b696a684b77142e` |

Request to approval ends when the engine opens the approval prompt. Approval input is the prompt's duration under automation. Approval to result begins when the engine closes the prompt. Component times use Jaeger timestamps, with overlapping spans counted once.

| Rank | Observation | Proposed change and check |
| --- | --- | --- |
| 1 | The original Ollama service reported zero VRAM in use. One chat and one payment attempt returned `E_MODEL_UNAVAILABLE` after about 60 s in the model call (traces `36c6df41167a839c667381639c63ab62` and `885b933bf92c472bc76b90d20f29497a`). With a temporary CUDA-enabled Ollama service, the first Chrome chat spent 25.13 of 26.35 s in the model (trace `c3f70751f3c297792ddcd005211cf9b5`). | Fix GPU discovery in the normal service and confirm VRAM use while the planner runs. Measure model residency and planner prompt size separately with the same model and input. Use Grafana's Pipeline and models dashboard and the `pipeline.model_call` span. |
| 2 | One terminal chat through the funded local zkAPI stack spent 42.23 of 42.97 s inside the model call (trace `e91e4c644cc60ed072b9e1e0de2cc9c4`). The span includes the provider call and zkAPI work. The samples used different front ends and model warm states, so the difference cannot estimate zkAPI overhead. | Time key acquisition and provider inference separately. Compare the same prompt, model, front end, and warm state using the `model.backend` tag in Jaeger. |
| 3 | Receipt wait was the largest measured post-approval cost in both payment traces. Observed chain RPC time outside overlapping spans was 0.20–0.34 s across the turns. Keystore unlock took 14–99 ms. | If post-approval latency warrants it, try faster receipt detection and compare the `engine.wait_receipt` spans at the same mining interval. Confirm that success and timeout behavior still agree with the Payments and policy dashboard. |

## Observability checks

- The Chrome-launched native host inherited `EF_OTEL=1`. Both approved payments produced a single trace spanning the front end, planner, interpreter, release gate, engine policy, approval, unlock, publish, and receipt wait. Jaeger also showed a declined Chrome payment (`d8e9bf215da7ed7a93c07212d6cc1ca0`) and a chat-only turn (`c3f70751f3c297792ddcd005211cf9b5`).
- Prometheus scraped the collector and returned product counters, model histogram samples, and span-derived call and duration series. Representative queries are `up{job="otel-collector"}`, `ef_pipeline_model_seconds_count`, and `ef_span_duration_count{span_name="engine.wait_receipt"}`.
- All five Grafana dashboards rendered in Chrome. The Recent wallet traces panel displayed actual terminal traces. Its Jaeger query filters for `wallet`, so browser traces require a separate `wallet-host` query. Both service queries returned traces through the Grafana data source.
- A terminal transfer settled in 1.48 s with the collector stopped. The recipient balance confirmed settlement. `TelemetryCollectorDown` fired, then cleared after the collector restarted and Prometheus resumed scraping it.
- All 18 Python telemetry tests passed on WSL. All 21 Rust telemetry tests passed during the Windows fallback. WSL used the checked-in Compose configuration with a local bind mount of the matching Prometheus 3.0.1 release binary because the image's binary was truncated. The original Ollama service was restored after the run.

## Coverage and instrumentation gaps

- The benchmark was stopped before collecting a wallet latency distribution. The timings above are individual observations. The configured remote model failed with `E_MODEL_UNAVAILABLE`, and its provider returned HTTP 403 for the model-list check. The read-only Sepolia RPC comparison through Tor was stopped before finishing.
- Invoice preparation remains unmeasured. The required document classifier weights were unavailable. `pipeline.reader` starts at admission, after fetch, extraction, OCR, and classification. A complete invoice run should measure attachment submission through readiness before deciding whether to time those stages individually.
- `engine.unlock` covers keystore unlock. Transaction signing has no separate span, so the payment traces cannot isolate its duration.

See [Observability at the tested commit](https://github.com/ShashGreninja/EthereumFoundation/blob/31143475/docs/OBSERVABILITY.md) for the local stack, span names, and metric definitions.
