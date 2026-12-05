# Observability: traces, metrics and dashboards

The wallet's processes can send OpenTelemetry spans and metrics to a collector on this machine, which passes traces to Jaeger and metrics to Prometheus, with Grafana dashboards over both. It is off by default. Decisions: policy-engine D191, pipeline D114.

```
 wallet / wallet-host ─┐  OTLP/HTTP JSON          ┌─► Jaeger      :16686  traces
   (relays the         ├──► 127.0.0.1:4318 ──► OTel Collector ─┤
    pipeline's OT      │    loopback only      allow-list again ├─► Prometheus :9090  metrics, alert rules
    lines)             │                       span metrics     └─► (Grafana  :3000  dashboards over both)
 policy-engine daemon ─┘
```

## Try it

From `source/`, run the stack on its own or start it with the wallet demo.

```sh
docker compose -f observability/compose.yaml up -d     # the stack, ports on 127.0.0.1 only
OBS=1 policy-engine/scripts/demo.sh                           # the demo with EF_OTEL=1 for the daemon and the wallet
```

Open Grafana at http://127.0.0.1:3000 (folder "EthereumFoundation", no login) and Jaeger at http://127.0.0.1:16686. Another stack already on those ports? Move ours with `EF_OBS_OTLP_PORT`, `EF_OBS_JAEGER_PORT`, `EF_OBS_PROMETHEUS_PORT`, `EF_OBS_GRAFANA_PORT`, and point `EF_OTEL_ENDPOINT` at the new OTLP port. `docker compose -f observability/compose.yaml down` stops it; nothing is kept on disk beyond Prometheus's 7 days inside its container.

For the installed service, add `EF_OTEL=1` to `/etc/policy-engine/env` and restart it; run the wallet with `EF_OTEL=1` in its environment. The extension's host reads the same variable from the environment Chrome starts it with.

| Variable | Default | Meaning |
|---|---|---|
| `EF_OTEL` | unset | `1` turns telemetry on for that process. Anything else: off, and every telemetry call returns at once |
| `EF_OTEL_ENDPOINT` | `http://127.0.0.1:4318` | The collector. Plain `http://` to `127.0.0.1`, `localhost` or `[::1]` only; anything else leaves telemetry off with one line on stderr |

## What leaves a process, and what never does

Only what `policy-engine/telemetry/allowlist.json` lists: span names, attribute keys, metric names and metric labels. Text values must also pass the value rule: at most 96 characters of `A-Z a-z 0-9 _ . : / -`, no run of 16 or more hex digits and no `//`. A value that fails becomes `redacted`; an unlisted key is dropped. So intents, result codes, prompt kinds, network names, `cast` subcommands and model names pass, while addresses, transaction hashes, keys, wei amounts, names, prompts, document text, model replies, SQL and RPC URLs cannot. The collector applies the same lists again (`observability/otel-collector.yaml`: `redaction` for spans, `transform/metrics` for metric labels). `pipeline/tests/core/test_telemetry.py` fails when the lists drift apart, or when code, a dashboard or an alert uses a name the list doesn't have.

Never recorded, by design: the keystore or policy password (a prompt span has its kind, how it ended and how long the user took), what a card showed, payee or wallet names, amounts, request ids, the prompt's text, the P-LLM's program.

## How a trace crosses the processes

One user message is one trace.

1. The wallet (or `wallet-host`) starts `wallet.turn` (`wallet.agent_plan` for an agent's plan, `host.turn` for the extension) when it sends the `turn` (or `agent`) to the pipeline, with the span's W3C `traceparent` in the message's `trace` field ([PIPELINE-STDIO.md](PIPELINE-STDIO.md) section 3).
2. The pipeline's spans (`pipeline.message`, then `pipeline.ingest`, `pipeline.plan`, `pipeline.interpret`, `pipeline.release`, `pipeline.model_call`, `interpreter.run`, `interpreter.tool`, `pipeline.reader`) are children of it. The pipeline can't reach the collector: its Landlock sandbox allows only port 443 and the local model's port, and opening the collector's port would let a compromised pipeline connect to that port on any host. So it prints one `OT <json>` line per span or metric update on stderr (`pipeline/core/telemetry.py`), and the front end, which already reads that stderr for flowtrace, hands each line to `telemetry::relay`, which checks it like any untrusted input (listed `pipeline.*`/`interpreter.*` names only, valid ids, sane times, listed attributes and clean values) before queueing it. A bad line is dropped and counted in `ef_telemetry_relay_rejected_total`. The interpreter child gets its parent through `EF_OTEL_PARENT`; the pipeline forwards its `OT` lines.
3. The engine requests the message leads to (`submit`, `sequence`, and the pipeline's relayed `query` reads) carry the same `traceparent` as a top-level `trace` field ([ENGINE-SOCKET.md](ENGINE-SOCKET.md), "Tracing"). The daemon's `engine.message` span is its child, and `engine.prompt`, `engine.cedar`, `engine.rpc`, `engine.unlock`, `engine.publish` and `engine.wait_receipt` nest under it on the connection's thread.
4. The front end ends its span when nothing of the message is left: the pipeline answered, no question or card is open and every engine request has its `done`. Its result is the first code that wasn't `ok`.

Background work has traces of its own: `engine.reconcile` every 5 minutes, with the chain calls it made.

## Spans

| Span | Where | Attributes |
|---|---|---|
| `wallet.turn`, `wallet.agent_plan` | `wallet/src/main.rs` (`otel_begin`, `otel_end`) | `turn.source` (`typed`, `agent`), `result.code` |
| `host.turn` | `bridge/src/camel.rs` | `turn.source` (`extension`), `result.code` |
| `pipeline.message` | `pipeline/serve.py` `Server.handle` | `msg.type`, `result.code` |
| `pipeline.ingest` | `orchestrator/graph.py` `run_turn` | `result.code` on a rejection |
| `pipeline.plan`, `pipeline.interpret`, `pipeline.release` | `orchestrator/graph.py` nodes; the agent path's gate in `orchestrator/agent.py` | `reply.kind`, `gate.mode`, `requests`, `result.code` |
| `pipeline.model_call` | `core/models.py` `ModelGateway._call` | `model.role`, `model.backend`, `model.name`, `model.outcome` |
| `pipeline.reader` | `orchestrator/session.py` `_admit` | `doc.source` (`document`, `web`, `paste`), `doc.band` |
| `interpreter.run`, `interpreter.tool` | `interpreter/job.py`, `interpreter/runtime.py` | `tool.name` |
| `engine.message` | `engine/src/daemon/mod.rs` `handle` | `msg.type`, `intent` (a known intent or `other`), `steps`, `result.code` |
| `engine.prompt` | `daemon/conn.rs` `ask_within` | `prompt.kind`, `prompt.outcome` |
| `engine.cedar` | `policy.rs` `allows` | `cedar.decision` (`allow`, `deny`, `error`) |
| `engine.rpc` | `cast.rs` `observed` (every `cast` call, and `batch::Chain::read`) | `rpc.cmd`, `network`, `tor` (whether this call went through Tor), `result.code` (`ok`, `error`, `tor_unreachable`). Receipt polls are counted but get no span |
| `engine.unlock` | `daemon/sign.rs` `unlock_file` | `unlock.outcome` (`ok`, `wrong_password`, `error`) |
| `engine.publish` | `daemon/mod.rs` `publish` | `tx.stage`, `network`, `result.code` |
| `engine.wait_receipt` | `daemon/watch.rs` `wait` | `tx.outcome` (`success`, `reverted`, `cancelled`, `pending`) |
| `engine.reconcile` | `daemon/mod.rs` `run` | `reconcile.outcome` |

## Metrics

All are cumulative and sent every 10 seconds; histograms are in seconds. The collector also derives `ef_span_calls` and `ef_span_duration` (calls, errors and duration per `service_name`, `span_name`, `status_code`, plus `intent`, `result.code` and `model.role`) from every span.

| Metric | Labels | Counts |
|---|---|---|
| `ef_engine_messages_total`, `ef_engine_message_seconds` | `type`, `code` | Every client message and how it ended |
| `ef_engine_requests_total` | `intent`, `code` | Every `submit` |
| `ef_engine_prompts_total`, `ef_engine_prompt_wait_seconds` | `kind`, `outcome` | Prompts and the time the user took |
| `ef_engine_cedar_decisions_total` | `decision` | Cedar results (`error` is a fail-closed denial) |
| `ef_engine_password_failures_total`, `ef_engine_password_lockouts_total` | `kind` (`policy`, `keystore`) | Wrong passwords, and those that started a wait |
| `ef_engine_strikes_total` | | Prompt-guard strikes (D141) |
| `ef_engine_rpc_calls_total`, `ef_engine_rpc_seconds` | `cmd`, `network`, `outcome` | Chain calls through `cast` |
| `ef_engine_tx_published_total` | `stage`, `outcome` | Broadcasts |
| `ef_engine_tx_receipts_total` | `outcome` | Receipts, and `stuck` each time the watchdog asked |
| `ef_engine_reconcile_runs_total` | `outcome` | Settling passes |
| `ef_engine_connections` | | Open connections (gauge) |
| `ef_wallet_turns_total`, `ef_wallet_turn_seconds` | `source`, `outcome` | Messages and plans, from the front end's view (includes time on cards) |
| `ef_pipeline_messages_total` | `type`, `code` | Messages the pipeline answered |
| `ef_pipeline_model_calls_total`, `ef_pipeline_model_seconds` | `role`, `backend`, `outcome` | Model calls |
| `ef_pipeline_model_fallbacks_total` | `role` | Fallbacks used |
| `ef_pipeline_ingest_rejections_total` | `code` | Messages stopped at ingest (secret scan, length) |
| `ef_pipeline_interpreter_total`, `ef_pipeline_gate_total` | `outcome` | Interpreter and gate results |
| `ef_pipeline_reader_verdicts_total` | `source`, `band` | Safety bands for documents, web pages and pastes |
| `ef_pipeline_memory_scrubbed_total` | `code` | Memory lines replaced because they held document text (pipeline D128) |
| `ef_pipeline_documents_attached_total` | `backend` | Files attached, by whether a remote model may read them (`remote`) or only a local one (`local`) (pipeline D132) |
| `ef_telemetry_relay_rejected_total` | `reason` | Pipeline `OT` lines the front end refused |

## Dashboards and alerts

Grafana provisions five dashboards from `observability/grafana/dashboards/`: **Overview** (turns, requests, results, latency, recent traces), **Payments and policy** (prompts, Cedar, passwords, unlock time, broadcasts, receipts), **Pipeline and models** (model calls, latency, failure rate, stage times, gate and interpreter outcomes, reader verdicts), **Security: attacks blocked** (what each layer stopped: ingest, injection checks, interpreter, gate, Cedar, declined cards; passwords, lockouts, strikes, agent plans) and **Chain, RPC and Tor**. Prometheus evaluates `observability/prometheus/alerts.yml` (collector down, stuck or reverted payments, failing models or RPCs, Tor unreachable, password guessing, lockouts, injection held back, strikes). There is no Alertmanager: firing alerts show in Prometheus and on the dashboards.

## Cost and failure

The [wallet test findings](WALLET-TEST-FINDINGS.md#telemetry-resource-use-and-tor) summarize the December runs, including resource spot checks, dashboard and alert evaluations, and payments that settled with the collector stopped.

- **Off:** one atomic load per call site; no thread, no allocation, nothing on the wire. The `trace` fields are not sent.
- **On:** one background thread per process. Spans wait in a queue of 4096 and are sent every 2 seconds or 256 at a time; a full queue drops new spans. A POST that can't connect in 500 ms, or takes over 2 s, loses that batch. Nothing waits on telemetry: a dead collector never slows or fails a payment, and the daemon's lock, prompts and signing are untouched.
- **No new dependency** in the daemon or the pipeline: OTLP/HTTP JSON is written by hand over a `TcpStream` (`policy-engine/telemetry`), and the pipeline writes lines on stderr. No async runtime, no HTTP library, no OpenTelemetry SDK in the signing process.
- **Version skew:** a pipeline from before D114 refuses a `turn` with `trace`, and an engine from before D191 refuses a message with `trace`. Both are only sent while `EF_OTEL=1`, so update the pipeline install (`setup-engine-user.sh` again in setgid mode) and the daemon before turning it on.

## Flowtrace is separate

Flowtrace (`FLOWTRACE=1`, [pipeline/new/FLOWTRACE.md](pipeline/new/FLOWTRACE.md)) records full content for debugging in dev mode and writes it to a local file. Telemetry records no content and works in both access modes. They can run together.
