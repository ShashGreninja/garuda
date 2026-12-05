# Garuda wallet test findings

The December 4 benchmark confirmed **240 of 240 measured warm payments** on Anvil across the terminal and Chrome with Ollama and zkAPI. In the same run, **46 of 120 warm balance reads returned `ok`**. The other 74 returned `E_SCRIPT_REJECTED`. Payment confirmation and balance-read reliability are separate results.

## Runs covered

| Run | What it covered |
| --- | --- |
| [November 17 extension validation](reports/2026-11-17-extension-validation.md) | Native-host, engine, and indexer behavior on Anvil and Ephemery. The chat cases used the earlier extension assistant, which was later replaced by the sandboxed CaMeL pipeline. |
| [December 3 observability baseline](reports/2026-12-03-observability-baseline.md) | Two warm Ollama payments and telemetry checks on Anvil, using `development` at `31143475`. Invoice preparation and the Tor comparison were incomplete. |
| [December 4 wallet benchmark](reports/2026-12-04-wallet-benchmark.md) | Repeated terminal and Chrome workloads on Anvil, invoice preparation, resource samples, telemetry checks, and a read-only Sepolia RPC comparison on `development` at `d5afc2d3`. |

## Payments and approval

- The November extension run exercised single payments, batches, cap overrides, and indexer-backed reads. Payments still required the engine's approval card. A transfer to an unused Ephemery address initially failed the gas preflight and succeeded after the engine fix. The historical run also exposed dropped steps and an incorrect conditional payment. Its final post-fix series matched expectations on 17 typed commands and 32 natural-language cases. [Extension findings and retest](reports/2026-11-17-extension-validation.md#8-local-model-on-ephemery-2026-11-17)
- The December 3 baseline confirmed a warm direct payment in each front end with automated approval. Chrome took 8.03 s and the terminal took 8.54 s. Jaeger captured each turn through policy checks, keystore unlock, broadcast, and the receipt. [Baseline timings](reports/2026-12-03-observability-baseline.md#latency)
- On December 4, each of the eight payment cases confirmed all 30 warm attempts. The benchmark checked the recipient and amount before automated approval, then required a successful Anvil receipt. Chrome also exercised a declined approval. [Payment stages and trace IDs](reports/2026-12-04-wallet-benchmark.md#payment-stages)

| December 4 workload | Ollama terminal / Chrome p50 | zkAPI terminal / Chrome p50 |
| --- | ---: | ---: |
| Direct payment | 8.96 s / 9.10 s | 16.53 s / 10.33 s |
| Invoice payment turn | 16.56 s / 20.38 s | 22.52 s / 19.79 s |

Median invoice preparation was 3.88–4.17 s across the four cases. The terminal timing ends at attachment acknowledgement. Chrome estimates preparation from the host turn start to the pipeline handler start, which includes scheduling. The trace has no dedicated signing span. Chrome reused its zkAPI client, while the terminal started one with each wallet launch. The zkAPI model spans include acquisition, routing, and inference together. [Full latency distributions](reports/2026-12-04-wallet-benchmark.md#wallet-latency) · [Invoice stages](reports/2026-12-04-wallet-benchmark.md#invoice-preparation-and-extraction)

## Reads and model reliability

- The historical extension host mapped 12 of 12 selected natural-language chain queries to `activity` with the expected filters, and the Ephemery indexer returned transfers. Some spending answers included transfers from other apps, and the indexer intermittently returned gateway errors during that run. [Extension report](reports/2026-11-17-extension-validation.md)
- On December 4, each front end produced 14 of 30 successful warm balance reads with Ollama and 9 of 30 with zkAPI. The benchmark recorded result codes and did not grade generated answers or establish the cause of the script rejections. The earlier indexer checks and these balance reads exercised different requests and versions.
- Warm chat returned `ok` in all 30 measured attempts per terminal and Chrome case with Ollama and zkAPI. Terminal OpenRouter chat returned `ok` in 26 of 30 attempts. Four returned `E_MODEL_UNAVAILABLE`. The December 3 run had seen a remote provider HTTP 403 and local model timeouts before a temporary GPU-backed Ollama setup. [December 4 model results](reports/2026-12-04-wallet-benchmark.md#wallet-latency) · [December 3 model observations](reports/2026-12-03-observability-baseline.md#latency)

## Telemetry, resource use, and Tor

- Both December runs rendered all five Grafana dashboards, observed metrics in Prometheus, and found traces from the terminal and Chrome native host in Jaeger. A terminal transfer settled while the collector was stopped in each run. The collector-down alert fired and cleared after recovery. On December 4, all 10 configured Prometheus rules reported healthy evaluations, and 14 Python and 21 Rust telemetry tests passed under WSL. The stack used a bind-mounted Prometheus 3.0.1 binary after the image executable failed to start. [December 4 telemetry checks](reports/2026-12-04-wallet-benchmark.md#grafana-prometheus-and-jaeger-checks) · [December 3 telemetry checks](reports/2026-12-03-observability-baseline.md#observability-checks)
- Four separate December 4 invoice spot checks peaked at 3,353–4,994 MiB of summed application RSS and 4,211–4,223 MiB of device GPU memory. RSS can count shared pages more than once. The figures describe those turns on one WSL machine. [Resource samples and method](reports/2026-12-04-wallet-benchmark.md#cpu-ram-and-gpu-spot-checks)
- December 4 completed the read-only Tor comparison left unfinished on December 3. Both routes returned the expected chain ID in 30 of 30 warm `eth_chainId` requests to one Sepolia endpoint. Direct HTTPS took 0.441 s p50 and 0.589 s p95. Tor took 1.560 s p50 and 1.795 s p95. The test measured RPC reads. [Sepolia RPC results](reports/2026-12-04-wallet-benchmark.md#read-only-sepolia-rpc-through-tor)

The three source reports retain the run setup, case details, measurements, and trace IDs. Use the [testing guide](TESTING.md) for suite commands and the [observability guide](OBSERVABILITY.md) for stack setup and metric definitions.
