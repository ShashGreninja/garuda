# pipeline/

The access layer: request + untrusted attachments → reviewed policy-engine input files. It cannot sign,
broadcast or read keys. The full flow is in [../docs/PROJECT-GUIDE.md](../docs/PROJECT-GUIDE.md).

| File / folder | What it does |
|---|---|
| `orchestrator.py` | `Pipeline.prepare(prompt, documents, payer) -> Result`: runs every step in order. CLI, web UI and tests all call this. |
| `cli.py`, `__main__.py` | `python -m pipeline "..." [--file] [--url] [--payer] [--format] ...`: clarify loop, review prompts, writing files, exit codes |
| `config.py` | all limits and model settings (`Settings`), each overridable by an environment variable |
| `errors.py` | outcome exceptions (`NeedsClarification`, `Unsupported`, `Rejected`, `ModelUnavailable`) and the fixed question texts |
| [`security/`](security/README.md) | Unicode normalisation, secret detection, injection detector |
| [`ingest/`](ingest/README.md) | reading files, URLs and pastes into visible lines + findings (isolated worker) |
| [`llm/`](llm/README.md) | model transports and the two model roles (planner, reader) |
| [`core/`](core/README.md) | deterministic logic: masking, readers, compiler, draft, review, output |
| [`web/`](web/README.md) | local review UI on 127.0.0.1:8765 |

Dependency direction: `orchestrator` → `core`, `llm`, `ingest`, `security`. `core` never imports `llm`
backends, and no module imports `web` or `cli`.
