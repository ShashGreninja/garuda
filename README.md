
  # EthereumFoundation

  ## Privileged LLM

  The privileged LLM converts a single wallet-transfer request into this exact JSON
  format:

  ```json
  {
    "payerAddress": "0x0000000000000000000000000000000000000001",
    "payeeAddress": "0x0000000000000000000000000000000000000002",
    "amount": "1.0"
  }

  output.json is the canonical output-format example.

  The P-LLM uses:

  1. Local Ollama as the primary model.
  2. Gemini as a fallback if Ollama is unavailable, times out, produces malformed
  JSON, violates the output schema, or fails grounding checks.

  Gemini fallback receives the trusted payer address and approved recipient
  directory in order to generate the same output format. Enable it only if this
  external trust boundary is acceptable for your deployment.

  Configuration

  Set these environment variables:

  ┌────────────────────┬──────────┬──────────────────────────────────────────────────┐
  │      Variable      │ Required │                     Purpose                      │
  ├────────────────────┼──────────┼──────────────────────────────────────────────────┤
  │ GEMINI_API_KEY     │      Yes │ Gemini fallback API key                          │
  ├────────────────────┼──────────┼──────────────────────────────────────────────────┤
  │ OLLAMA_MODEL       │       No │ Local Ollama model; default: qwen3:8b            │
  ├────────────────────┼──────────┼──────────────────────────────────────────────────┤
  │ OLLAMA_HOST        │       No │ Ollama URL; default: http://localhost:11434      │
  ├────────────────────┼──────────┼──────────────────────────────────────────────────┤
  │ OLLAMA_TIMEOUT     │       No │ Ollama timeout in seconds; default: 60           │
  ├────────────────────┼──────────┼──────────────────────────────────────────────────┤
  │ GEMINI_MODEL       │       No │ Gemini fallback model; default: gemini-2.5-flash │
  ├────────────────────┼──────────┼──────────────────────────────────────────────────┤
  │ GEMINI_TIMEOUT     │       No │ Gemini timeout in seconds; default: 60           │
  ├────────────────────┼──────────┼──────────────────────────────────────────────────┤
  │ PLLM_PAYER_ADDRESS │       No │ Demo payer address override                      │
  └────────────────────┴──────────┴──────────────────────────────────────────────────┘

  Do not place API keys in source code, JSON files, or Git commits.

  Run the demo

  Windows Command Prompt:

  set GEMINI_API_KEY=your-gemini-key
  python -m pipeline.demo "Send 0.01 ETH to Vinay"

  The demo prints only validated JSON to stdout. If neither provider can produce a
  safe transfer, it writes an error to stderr, exits non-zero, and emits no
  transfer JSON.

  Tests

  Run deterministic tests:

  python -m unittest pipeline.tests.test_planner_failover -v
  python -m unittest pipeline.tests.test_interpreter -v

  Run the optional local Ollama integration test:

  set GEMINI_API_KEY=your-gemini-key
  set OLLAMA_MODEL=qwen3:8b
  python -m unittest pipeline.tests.test_planner_ollama -v
