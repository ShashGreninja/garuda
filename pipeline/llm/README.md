# pipeline/llm/

The two model roles and how they are called. Every output is untrusted and re-validated in code.

| File | What it does |
|---|---|
| `backends.py` | `complete(system, user, schema) -> str` for Ollama and OpenAI-compatible servers (llama.cpp, LM Studio, vLLM). Loopback only unless `ALLOW_REMOTE_LLM=1`. No cloud fallback: if the model is down, the pipeline stops. `CallableBackend` is the test double. |
| `pllm.py` | **Planner.** Sees the masked request, contact/wallet/role *names*, a content-free attachment summary and code-computed FACTS. Returns a closed JSON plan (`action`, `payments`, `select`, `rules`, `reason`). Never sees documents or addresses. |
| `qllm.py` | **Reader.** Sees one masked window of document text (`@A1`, `#N2`, line numbers). Returns records `{line, name, role, address ref, amount ref}`. Never sees the request. Records that point outside the window, invent names or use unknown refs are discarded and reported. |
| `mock.py` | keyword stand-in for both roles (`LLM_BACKEND=mock` / `--backend mock`) for offline runs and CI. Not a security component. |

Models: `PLLM_MODEL` and `QLLM_MODEL` (default `qwen2.5:3b`). The prompts carry few-shot examples tuned on
live failures (docs/FAILURE-ANALYSIS.md F1–F3, F8, F19). After any prompt change, rerun
`python tests/run_scenarios.py --backend ollama`.
