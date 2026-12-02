# The wallet, the policy engine, anvil and the MCP server in one Linux container, for trying the
# external-agent input (pipeline D75) from a Mac or Windows machine. Dev mode only: the pipeline
# runs without Landlock here (Docker Desktop's kernel may not have it), so this is a demo, never a
# place for a real key.
#
# Build (from the repo root):
#   docker build -f policy-engine/scripts/agent-demo/Dockerfile -t ef-wallet-agent .
# Run (interactive: it asks for the demo passwords, then opens the wallet):
#   docker run -it --rm --name ef-wallet ef-wallet-agent
# Your agent's MCP server (Antigravity, Claude Code) is then:
#   docker exec -i -u wallet ef-wallet /repo/policy-engine/scripts/agent-demo/mcp.sh
FROM ghcr.io/foundry-rs/foundry:stable AS foundry
FROM ghcr.io/astral-sh/uv:latest AS uv

FROM rust:1-bookworm
RUN apt-get update \
    && apt-get install -y --no-install-recommends python3 ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=foundry /usr/local/bin/anvil /usr/local/bin/cast /usr/local/bin/forge /usr/local/bin/
COPY --from=uv /uv /uvx /usr/local/bin/
RUN useradd --create-home --uid 1000 wallet
USER wallet
ENV CARGO_HOME=/home/wallet/.cargo \
    UV_PYTHON_INSTALL_DIR=/home/wallet/.python \
    UV_PYTHON=3.14 \
    PATH=/usr/local/cargo/bin:/usr/local/bin:/usr/bin:/bin

# Dependencies first, so a code change doesn't refetch them. `--extra cpu` brings PyTorch for the
# prompt-injection classifier, which checks attached documents, web pages and pastes in typed messages.
COPY --chown=wallet pyproject.toml uv.lock README.md .python-version /repo/
WORKDIR /repo
RUN uv sync --frozen --no-install-project --extra cpu
COPY --chown=wallet . /repo
RUN uv sync --frozen --extra cpu \
    && (cd policy-engine/contracts && forge inspect MockUSDC deployedBytecode >/dev/null) \
    && cd policy-engine && cargo build --release -p policy-engine -p wallet

# A model setting so the wallet starts its pipeline child. The agent path never calls it; typed
# messages would need Ollama reachable (or pick another provider in the wallet's Preferences).
RUN mkdir -m 700 -p /home/wallet/.config/wallet /home/wallet/agent \
    && printf '{"planner":{"provider":"ollama","model":"qwen2.5:7b-instruct"},"extractor":null}\n' \
       > /home/wallet/.config/wallet/models.json \
    && chmod 600 /home/wallet/.config/wallet/models.json

ENV PIPELINE_AGENT_SOCKET=/home/wallet/agent/agent.sock \
    SKIP_UV_SYNC=1
CMD ["policy-engine/scripts/demo.sh", "anvil"]
