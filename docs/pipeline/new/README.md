# Pipeline rebuild: P-LLM → program → interpreter → policy engine

Branch `f010103_pllm_interpreter` (first named `f010102_pllm_interpreter`) (from `f0101_base_pipeline`), 2026-11-13. This folder documents the new pipeline architecture in detail. The shorter current-state summary is [../ARCHITECTURE.md](../ARCHITECTURE.md); decisions are D29-D40 in [../DECISIONS.md](../DECISIONS.md).

| File | What |
|---|---|
| [RUN-E2E.md](RUN-E2E.md) | Run the whole system yourself: anvil + policy-engine daemon + the wallet, with the pipeline as its child (`policy-engine/scripts/demo.sh`) |
| [FLOWTRACE.md](FLOWTRACE.md) | `FLOWTRACE=1`: log what every part sends the next in a real run, and how to add logging for new code (D61) |
| [ARCHITECTURE.md](ARCHITECTURE.md) | The whole system: flow of one message, layout, configuration, how to run it |
| [MODELS.md](MODELS.md) | The two model roles: local or remote, primary and fallback, `on_fail`, ping, settings from the wallet (D58) |
| [PLLM.md](PLLM.md) | The planner model: what it sees, what it returns, its prompt |
| [INTERPRETER.md](INTERPRETER.md) | The program language, values and provenance, limits, the separate process and its JSON protocol |
| [CATALOG.md](CATALOG.md) | Intents (the engine contract), tools, schema field types; how to add one |
| [DOCUMENT-SAFETY.md](DOCUMENT-SAFETY.md) | Line tags, the risk score S, the easy/medium/hard levels, the report, meta 405/601/604/605 |
| [QLLM-AND-DOCUMENTS.md](QLLM-AND-DOCUMENTS.md) | Document parsing (OCR + prompt-injection scan) and the quarantined extractor |
| [GATE.md](GATE.md) | The release gate: trust rules per field, picks, grounding, envelope and meta |
| [ENGINE-LAYER.md](ENGINE-LAYER.md) | Engine reads relayed by the wallet, and how released requests go back to it |
| [SECURITY.md](SECURITY.md) | Trust model, what is protected and what is not |
| [TESTING.md](TESTING.md) | Test suites, how to run them, results |
| [WEB.md](WEB.md) | Web pages: finding addresses, fetch rules, the browser check, lines, the decision, measurements |
| [PASTE.md](PASTE.md) | Pasted text: detection, routing, lines, the decision |
| [FRONTEND-INTEGRATION.md](FRONTEND-INTEGRATION.md) | For whoever builds a front end: `pipeline.serve` and its messages, UI moments, a checklist |
| [CHANGES.md](CHANGES.md) | What was added, removed and imported compared with `f0101_base_pipeline` |
