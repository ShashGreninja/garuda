# Wallet benchmark and observability results, December 4, 2026

See the [combined wallet test findings](../WALLET-TEST-FINDINGS.md) for the extension validation and December 3 baseline alongside this run.

## Results at a glance

| Check | What the run showed |
| --- | --- |
| Payments on Anvil | All 240 measured warm payment attempts returned successful receipts. The eight cases covered direct and invoice payments in the terminal and Chrome, through Ollama and zkAPI. |
| Warm payment latency | With Ollama, median direct payments took 8.96 s in the terminal and 9.10 s in Chrome. Median invoice turns took 16.56 s and 20.38 s respectively. See [invoice preparation](#invoice-preparation-and-extraction) for the separately timed attachment and model stages. |
| Balance reads | 46 of 120 measured warm attempts returned `ok`. The other 74 returned `E_SCRIPT_REJECTED`. The benchmark recorded result codes without grading answer correctness or isolating the rejection cause. |
| Chat | Both front ends completed all 30 measured warm turns per Ollama and zkAPI case. The separate terminal OpenRouter case completed 26 of 30. Four returned `E_MODEL_UNAVAILABLE`. |
| Read-only Sepolia RPC | Both routes returned the expected chain ID in 30 of 30 measured warm requests. Median latency was 0.441 s over direct HTTPS and 1.560 s through Tor. |
| Telemetry and outage | All five Grafana dashboards rendered. All 10 Prometheus rules reported healthy evaluations. A terminal payment settled with the collector stopped, and the collector-down alert cleared after restart. |

Warm latency percentiles count successful attempts only. The payment approval timings come from automation. The resource figures come from four separate invoice spot checks, and the Tor comparison covers one read-only method against one endpoint. These results describe the tested revision and environment.

## Test environment

Run on December 4, 2026 (IST) from `development` at `d5afc2d3`. The wallet, policy engine, and Chrome native host were release builds on Ubuntu 24.04.5 under WSL 2. The host had an AMD Ryzen 7 7840HS and an NVIDIA RTX 3050 Laptop GPU with 6 GiB VRAM. Chrome for Testing was 158.0.8127.91. Local inference used Ollama 0.40.2 with `qwen2.5:7b-instruct` (Q4_K_M). The disposable Anvil chain used chain ID 31337 and one-second mining. The stack used Jaeger 2.1.0, Prometheus 3.0.1, Grafana 11.3.0, and OpenTelemetry Collector Contrib 0.115.1. The isolated ports were 13000 for Grafana, 19090 for Prometheus, 17686 for Jaeger, and 14318 for OTLP.

## CPU, RAM, and GPU spot checks

A follow-up pass ran one synthetic invoice through each front end and inference route, with the Ollama model preloaded. The measurements below describe those four individual turns. The resource and latency figures come from separate runs. WSL exposed 16 logical CPUs and 7.36 GiB of RAM.

While loaded, Ollama reported 4.03 GiB of model VRAM. The classifier's ONNX model, tokenizer, and calibration file total 644.2 MiB on disk. The GPU reported 0 MiB in the idle samples before preloading.

| Invoice case | Samples | Mean CPU cores | Peak CPU cores | Peak summed RSS (MiB) | Peak GPU memory (MiB) | Peak GPU busy | Result |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| Terminal / Ollama | 53 | 2.61 | 8.44 | 4994 | 4223 | 100% | `ok` |
| Chrome / Ollama | 28 | 3.93 | 9.03 | 4346 | 4211 | 44% | `ok` |
| Terminal / zkAPI | 38 | 3.09 | 8.31 | 3353 | 4211 | 100% | `ok` |
| Chrome / zkAPI | 32 | 3.17 | 8.29 | 4900 | 4211 | 67% | `ok` |

CPU figures use CPU time gained between samples, with one core representing one logical CPU fully busy. The samples cover each front-end process from launch through teardown. Summed resident set size (RSS) counts shared pages in each process that maps them. Short-lived processes can fall between samples. GPU figures come from device-wide NVIDIA readings. The application table excludes the separately measured observability containers.

| Application process group | Peak CPU cores | Peak summed RSS (MiB) |
| --- | ---: | ---: |
| Anvil | 0.07 | 108 |
| Chrome | 1.28 | 1068 |
| Ollama | 8.75 | 4756 |
| Policy engine and cast | 0.22 | 52 |
| Python pipeline | 2.67 | 1112 |
| Wallet front end | 0.33 | 7 |
| zkAPI daemons and price feed | 2.03 | 186 |

The observability containers stayed up throughout the pass. Docker CPU percent uses 100% for one fully busy logical CPU. Peaks in each row are calculated independently.

| Observability container | Peak CPU | Peak Docker memory (MiB) | Samples |
| --- | ---: | ---: | ---: |
| OpenTelemetry Collector | 12.05% | 119.5 | 56 |
| Jaeger | 6.14% | 142.8 | 56 |
| Prometheus | 7.42% | 56.1 | 56 |
| Grafana | 2.20% | 79.1 | 56 |

The resource spot checks did not measure disk throughput or power. The raw resource samples are in `invoice-resources.jsonl` and `invoice-container-resources.jsonl` in the WSL run directory.

## Wallet latency

Each scheduled wallet case used one cold attempt, three warmups, and 30 measured warm attempts. The chat and read cases reused the conversation. For each payment attempt, the terminal reopened the wallet and Chrome started a new chat. Warm attempts reused the loaded inference model. In the zkAPI payment cases, Chrome kept its managed zkAPI client across chats, and each terminal wallet launch started its own client. The OpenRouter first attempt started with an empty conversation. Provider model residency was unknown. Reported p50 is the median. P95 is the nearest-rank 95th percentile. The latency columns use successful warm attempts. Payment and invoice success additionally require a successful Anvil receipt in the trace. Chat and read outcomes use the front-end result code. The benchmark did not grade generated answers for correctness. Each payment approval was automated after checking the recipient and amount.

| Front end | Backend | Workload | Warm successes / attempts | Other warm outcomes | Cold turn (s / result) | Warm turn p50 / p95 (s) | Warm model p50 / p95 (s) |
| --- | --- | --- | ---: | --- | --- | ---: | ---: |
| Terminal | Ollama | Chat | 30 / 30 | -- | 28.86 / `ok` | 2.61 / 4.18 | 2.37 / 3.96 |
| Chrome | Ollama | Chat | 30 / 30 | -- | 37.93 / `ok` | 2.48 / 3.39 | 2.28 / 3.19 |
| Terminal | Ollama | Balance read | 14 / 30 | 16 × `E_SCRIPT_REJECTED` | 38.53 / `E_SCRIPT_REJECTED` | 4.37 / 4.48 | 4.15 / 4.27 |
| Chrome | Ollama | Balance read | 14 / 30 | 16 × `E_SCRIPT_REJECTED` | 25.09 / `E_SCRIPT_REJECTED` | 4.34 / 4.79 | 4.15 / 4.56 |
| Terminal | Ollama | Direct payment | 30 / 30 | -- | 45.92 / `ok` | 8.96 / 9.48 | 5.60 / 5.94 |
| Chrome | Ollama | Direct payment | 30 / 30 | -- | 44.86 / `ok` | 9.10 / 9.36 | 5.66 / 5.92 |
| Terminal | Ollama | Invoice payment | 30 / 30 | -- | 44.68 / `ok` | 16.56 / 17.01 | 14.06 / 14.51 |
| Chrome | Ollama | Invoice payment | 30 / 30 | -- | 47.28 / `ok` | 20.38 / 20.88 | 13.82 / 14.26 |
| Terminal | zkAPI | Chat | 30 / 30 | -- | 43.06 / `ok` | 2.59 / 8.21 | 2.34 / 7.96 |
| Chrome | zkAPI | Chat | 30 / 30 | -- | 50.57 / `ok` | 2.57 / 8.36 | 2.37 / 8.16 |
| Terminal | zkAPI | Balance read | 9 / 30 | 21 × `E_SCRIPT_REJECTED` | 49.97 / `E_SCRIPT_REJECTED` | 4.47 / 8.67 | 4.23 / 8.43 |
| Chrome | zkAPI | Balance read | 9 / 30 | 21 × `E_SCRIPT_REJECTED` | 49.95 / `E_SCRIPT_REJECTED` | 4.42 / 8.72 | 4.23 / 8.54 |
| Terminal | zkAPI | Direct payment | 30 / 30 | -- | 43.65 / `ok` | 16.53 / 16.82 | 13.50 / 13.72 |
| Chrome | zkAPI | Direct payment | 30 / 30 | -- | 45.30 / `ok` | 10.33 / 16.10 | 7.18 / 12.97 |
| Terminal | zkAPI | Invoice payment | 30 / 30 | -- | 49.65 / `ok` | 22.52 / 25.19 | 19.88 / 22.23 |
| Chrome | zkAPI | Invoice payment | 30 / 30 | -- | 48.41 / `ok` | 19.79 / 24.43 | 13.18 / 17.86 |
| Terminal | OpenRouter | Chat | 26 / 30 | 4 × `E_MODEL_UNAVAILABLE` | 5.13 / `ok` | 4.58 / 10.41 | 4.35 / 10.17 |

Across cases with successful model calls, the median share of the measured turn spent inside the model span ranged from 62% to 96%. Each share is calculated per trace before taking the case median.

## Payment stages

Component measurements use Jaeger span timestamps. Request to approval ends when the engine opens the approval prompt. Approval input is the time the prompt is open under automation. Approval to result begins when the prompt closes. The receipt and model columns count each covered interval once. Signing has no separate span, so these traces cannot isolate signing time.

| Case | Confirmed warm payments | Request to approval p50 / p95 (s) | Approval input p50 / p95 (s) | Approval to result p50 / p95 (s) | Receipt wait p50 / p95 (s) | Example Jaeger trace |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| Terminal direct pay | 30 | 7.68 / 8.12 | 0.09 / 0.12 | 1.22 / 1.32 | 1.11 / 1.17 | `9453bebe2f35528ee153c94224d2899c` |
| Chrome direct pay | 30 | 7.74 / 8.03 | 0.13 / 0.17 | 1.21 / 1.23 | 1.11 / 1.12 | `9e948bce92369a03315f472af46625a5` |
| Terminal direct invoice | 30 | 15.25 / 15.71 | 0.08 / 0.11 | 1.22 / 1.27 | 1.11 / 1.12 | `ea279b9ccf5e10c1c1b0e2b65ccb8b0a` |
| Chrome direct invoice | 30 | 18.99 / 19.55 | 0.12 / 0.14 | 1.20 / 1.22 | 1.10 / 1.11 | `78062da17f1e912c715523b1638b9dc8` |
| Terminal zk pay | 30 | 15.23 / 15.51 | 0.09 / 0.11 | 1.22 / 1.23 | 1.10 / 1.11 | `d602b8348fa33dacf69724f7136f98da` |
| Chrome zk pay | 30 | 9.01 / 14.81 | 0.11 / 0.17 | 1.19 / 1.23 | 1.10 / 1.12 | `8e0557a4150126263871c6e166d5ce8d` |
| Terminal zk invoice | 30 | 21.23 / 23.89 | 0.08 / 0.11 | 1.21 / 1.26 | 1.11 / 1.12 | `41cf3a40439a5201c566a16c593d3651` |
| Chrome zk invoice | 30 | 18.48 / 23.12 | 0.13 / 0.14 | 1.20 / 1.22 | 1.10 / 1.11 | `4ab3622cc7de74eef1ad966fb4d713e4` |

## Invoice preparation and extraction

Terminal preparation is measured from attachment submission to the attachment acknowledgement. Chrome sends the attachment with the prompt. Its preparation estimate is the time from the host turn start to the pipeline turn handler start, which includes scheduling. The automated release review checked the extracted destination and amount before the separate payment approval. Both reviews used the product's normal controls.

| Case | Successful warm samples timed | Preparation p50 / p95 (s) | Planner p50 / p95 (s) | Extractor p50 / p95 (s) |
| --- | ---: | ---: | ---: | ---: |
| terminal-direct-invoice | 30 | 3.88 / 4.25 | 9.60 / 10.15 | 4.39 / 4.76 |
| chrome-direct-invoice | 30 | 4.09 / 4.41 | 9.51 / 9.75 | 4.27 / 4.63 |
| terminal-zk-invoice | 30 | 4.14 / 4.95 | 16.69 / 18.81 | 3.17 / 3.62 |
| chrome-zk-invoice | 30 | 4.17 / 4.58 | 10.01 / 14.72 | 3.08 / 3.21 |

## Read-only Sepolia RPC through Tor

The public Sepolia RPC at `ethereum-sepolia-rpc.publicnode.com` handled `eth_chainId` over direct HTTPS and through the local Tor SOCKS proxy. Each route ran one first request, three warmups, and 30 measured warm requests. Success required the expected Sepolia chain ID (11155111).

| Route | Warm successes / attempts | First request (s) | Warm p50 (s) | Warm p95 (s) |
| --- | ---: | ---: | ---: | ---: |
| Direct | 30 / 30 | 0.321 | 0.441 | 0.589 |
| Tor | 30 / 30 | 1.467 | 1.560 | 1.795 |

## Grafana, Prometheus, and Jaeger checks

- Headless Chrome rendered all five Grafana dashboards. The Overview trace panel displayed the live terminal trace `e4aaa749902476103c168ef42eb99b44`. Grafana's Jaeger data source returned traces independently for `wallet` and `wallet-host`.
- Observed dashboard panel counts were overview 17, payments 17, pipeline 14, security 19, chain 8.
- Prometheus scraped the isolated collector. 10 of 10 configured rules reported healthy evaluations. The stack used the previous run's bind mount of the matching Prometheus 3.0.1 binary because the image's executable failed to start.
- All 14 Python telemetry tests and all 21 Rust telemetry tests passed under WSL.

| Prometheus query | Series observed during run | Series at final scrape |
| --- | ---: | ---: |
| `up{job="otel-collector"}` | 1 | 1 |
| `ef_engine_messages_total` | 5 | 5 |
| `ef_engine_requests_total` | 7 | 7 |
| `ef_engine_message_seconds_count` | 3 | 3 |
| `ef_engine_prompts_total` | 6 | 6 |
| `ef_engine_prompt_wait_seconds_count` | 5 | 5 |
| `ef_engine_cedar_decisions_total` | 1 | 1 |
| `ef_engine_password_failures_total` | 0 | 0 |
| `ef_engine_password_lockouts_total` | 0 | 0 |
| `ef_engine_strikes_total` | 0 | 0 |
| `ef_engine_rpc_calls_total` | 13 | 13 |
| `ef_engine_rpc_seconds_count` | 13 | 13 |
| `ef_engine_tx_published_total` | 1 | 1 |
| `ef_engine_tx_receipts_total` | 1 | 1 |
| `ef_engine_reconcile_runs_total` | 1 | 1 |
| `ef_engine_connections` | 1 | 1 |
| `ef_wallet_turns_total` | 7 | 1 |
| `ef_wallet_turn_seconds_count` | 2 | 1 |
| `ef_pipeline_messages_total` | 6 | 3 |
| `ef_pipeline_model_calls_total` | 7 | 2 |
| `ef_pipeline_model_seconds_count` | 5 | 2 |
| `ef_pipeline_model_fallbacks_total` | 0 | 0 |
| `ef_pipeline_ingest_rejections_total` | 0 | 0 |
| `ef_pipeline_interpreter_total` | 3 | 1 |
| `ef_pipeline_gate_total` | 1 | 1 |
| `ef_pipeline_reader_verdicts_total` | 1 | 1 |
| `ef_telemetry_relay_rejected_total` | 0 | 0 |
| `ef_span_calls` | 43 | 32 |
| `ef_span_duration_count` | 43 | 32 |
| `ef_span_duration_count{span_name="engine.wait_receipt"}` | 1 | 1 |

Observed series come from the test stack's scrape history. The final scrape column is a point-in-time check. A zero in both columns means no series matched the query during the observed window.

## Collector outage

While the isolated collector was stopped, a terminal slash-command payment settled in 1.17 s. The recipient's Anvil balance increased by 0.0001 ETH. Prometheus observed `TelemetryCollectorDown` firing. After restart, the scrape recovered and the alert cleared.

## Coverage and qualifications

- The previous run's Groq model `qwen/qwen3.8-27b` returned HTTP 403. The current OpenRouter `openrouter/free` smoke test succeeded after correcting an earlier credential mismatch in the benchmark harness. The successful smoke trace is `8037765f256e5503b1cf78f1f802b858`.
- Chrome exercised the declined approval path (result `declined`, Jaeger trace `cee6e461c664a0e4640649cfcc11b07e`).
- Invoice testing resumed after access to the pinned model was restored. The repository downloader verified the SHA-256 hashes of the ONNX model, tokenizer, and calibration file. The original synthetic invoice named the payee but omitted a payment address. The measured fixture includes the known Anvil recipient address used by the ordinary payments.
- Model spans include the full model path. In zkAPI mode that path includes acquisition, routing, and provider inference. The benchmark does not measure those phases separately.
- The initial terminal payment sequence produced confirmed payments, then one turn exceeded the 115-second harness deadline. The isolated Ollama runner was still generating and later requests failed while waiting for it. That initial sequence was retained separately. The measured payment series were restarted with fresh conversations.
- The interrupted Chrome direct balance-read case was restarted from the beginning when access settings changed. Its partial samples are outside the measured series.

## Evidence and related runs

The measurement summary, Jaeger trace JSON, and resource samples were saved in the original WSL run directory, which is not committed. The tables above retain the reported measurements and example trace IDs.

The [December 3 baseline](2026-12-03-observability-baseline.md) records the earlier spot checks. Use the [observability guide](../OBSERVABILITY.md) to start the stack and look up span and metric definitions.
