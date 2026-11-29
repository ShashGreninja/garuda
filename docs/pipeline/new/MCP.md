# External agents over MCP (`pipeline/mcp/`, `orchestrator/agent.py`)

Decision: pipeline D71. Status: prototype on `MVP_harness_ingiration`.

The user types a request into their own agent (Claude Code, Codex, Antigravity). The agent takes the P-LLM's place: it reads the language and catalog, writes the script, and hands it with the user's words to the user's running wallet. Everything after the planner is the same as a typed message.

```
you ── "send 0.01 eth to rahul" ──► agent (writes the script)
                                      │ MCP stdio
                                      ▼
                         python -I -m pipeline.mcp   submit_script(script, user_text)
                                      │ agent socket (docs/AGENT-INBOX.md)
                                      ▼
                         wallet --agent ── `agent` ──► pipeline child: ingest(user_text), interpreter, gate (normal mode)
                                      │                 (no P-LLM)
                                      ▼
                         act() ─► engine.sock: caps, Cedar, approval card (your password) ─► testnet
                                      │
agent ◄── {outcome, results: [{intent, code}]} ──┘
```

## Tools

| Tool | Does |
|---|---|
| `wallet_context` | How to use the server, the program language and rules (from the P-LLM's prompt), the catalog, the wallet names (`PIPELINE_MCP_WALLETS`) |
| `check_script(script)` | Secret scan and the interpreter's language check; nothing runs |
| `submit_script(script, user_text)` | The same checks, then the agent socket; waits up to `PIPELINE_AGENT_TIMEOUT` seconds (600) for the outcome |

## What the pipeline child does with `agent{script, user_text}`

1. `check_script`: not empty, at most 8000 characters, no secret, the language check.
2. `session.ingest(user_text)`: the same as a typed message (secret scan, pastes, web addresses, address masking into the session vault, `user_texts` for grounding).
3. Addresses in the script that the user typed become their `<ADDR_n>`. An address only the agent wrote stays raw and is never added to the vault, so the gate refuses it (`E_UNGROUNDED`).
4. The engine context (`load_context`), the interpreter child with no documents beyond the session's.
5. The gate in its normal mode: names and amounts must be in the user's words; anything else is the one usual check.
6. Meta 101 `mcp:external-agent`, 102 `agent`, 105 the user's words. The P-LLM is never called and its memory isn't touched.

## Trying it (Docker on macOS or Windows; Linux runs it natively)

```sh
docker build -f policy-engine/scripts/agent-demo/Dockerfile -t ef-wallet-agent .
docker run -it --rm --name ef-wallet ef-wallet-agent
```

`demo.sh` runs in the container: anvil, the engine with demo payees (rahul, anshika, parth, kabir) and wallet `savings`, then the wallet with `--agent-socket /home/wallet/agent/agent.sock`. It asks for a keystore password and the policy password first.

The agent's MCP server is a `docker exec` into that container:

**Antigravity** (`mcp_config.json`, from the agent panel's MCP servers, "View raw config"):

```json
{
  "mcpServers": {
    "ef-wallet": {
      "command": "docker",
      "args": ["exec", "-i", "-u", "wallet", "ef-wallet", "/repo/policy-engine/scripts/agent-demo/mcp.sh"]
    }
  }
}
```

**Claude Code:**

```sh
claude mcp add ef-wallet -- docker exec -i -u wallet ef-wallet /repo/policy-engine/scripts/agent-demo/mcp.sh
```

Then ask the agent, for example, "send 0.01 eth to rahul for rent using the ef-wallet tools". The wallet shows `[from your agent] …`, asks its usual check if a value isn't in your words, then the engine's approval card asks for the keystore password. The agent hears `sent`, `denied`, `cancelled`, `busy` or `error`.

On Linux without Docker: `PIPELINE_AGENT_SOCKET=... policy-engine/scripts/demo.sh`, and the MCP command `uv run --directory <repo> python -I -m pipeline.mcp` with the same `PIPELINE_AGENT_SOCKET`.

## Limits

- The user's words come from the agent: a manipulated agent could send words the user didn't type, and the gate would ground the script in them. The caps, the Cedar policy and the approval card (with the user's password) still stand between it and a payment.
- The agent gets codes only, never read results (balances, history): a "what's my balance" plan answers `sent` with `status: ok`, and the numbers show in the wallet.
- No documents, web pages or pastes from the agent; addresses in `user_text` are handled as typed.
- The extension's `wallet-host` has no agent socket yet.

## Tests

`pipeline/tests/serve/test_agent_message.py` (the `agent` message), `pipeline/tests/mcp/test_mcp.py` (tools, stdio, the socket client on a real socket), `policy-engine/wallet/src/agent.rs` tests (the listener) and `main.rs` `agent_tests` (the wallet's second input with the fake pipeline).
