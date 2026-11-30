#!/usr/bin/env bash
# The MCP server your agent starts (Antigravity, Claude Code, Codex), inside the demo container:
#   docker exec -i -u wallet ef-wallet /repo/policy-engine/scripts/agent-demo/mcp.sh
# It talks MCP on stdin/stdout and hands scripts to the wallet's agent socket.
set -euo pipefail
cd /repo
export PIPELINE_AGENT_SOCKET=${PIPELINE_AGENT_SOCKET:-/home/wallet/agent/agent.sock}
export PIPELINE_MCP_WALLETS=${PIPELINE_MCP_WALLETS:-savings}
exec /repo/.venv/bin/python -I -m pipeline.mcp
