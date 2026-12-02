#!/usr/bin/env bash
# Claude Code (Pro/Max subscription) through the local masking gateway.
#
#   tools/mask-proxy/claude/run.sh proxy [--show] # terminal 1: start the gateway on 127.0.0.1:4000
#                                                 #   --show: print every swap, keep the proof log
#   tools/mask-proxy/claude/run.sh claude [ARGS]  # terminal 2: start Claude Code through it
#   tools/mask-proxy/claude/run.sh env            # print the exports, to use your own `claude`
#   tools/mask-proxy/claude/run.sh proof [-n N|--all]  # show the last exchanges, with checks
#   tools/mask-proxy/claude/run.sh try ["PROMPT"|-]  # your own prompts, offline, instant
#   tools/mask-proxy/claude/run.sh demo ["PROMPT"] # through the full gateway, fake Anthropic
#
# Private names and payees: one per line in ~/.mask-proxy/words.txt (read on every request).
# Placeholder <-> value table: ~/.mask-proxy/claude-table.json (0600, never sent anywhere).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
STATE="${MASK_STATE_DIR:-$HOME/.mask-proxy}"
KEY_FILE="$STATE/litellm-key"
PORT="${MASK_PORT:-4000}"

local_key() {
  mkdir -p "$STATE" && chmod 700 "$STATE"
  if [[ ! -s "$KEY_FILE" ]]; then
    (umask 077 && printf 'sk-local-%s\n' "$(openssl rand -hex 24)" > "$KEY_FILE")
  fi
  cat "$KEY_FILE"
}

client_env() {
  # The subscription login stays in Claude Code; only the gateway's own key is added.
  echo "unset ANTHROPIC_API_KEY ANTHROPIC_AUTH_TOKEN"
  echo "export ANTHROPIC_BASE_URL=http://127.0.0.1:$PORT"
  echo "export ANTHROPIC_CUSTOM_HEADERS='x-litellm-api-key: Bearer $(local_key)'"
}

case "${1:-}" in
  proxy)
    key="$(local_key)"
    if [[ -n "${ANTHROPIC_API_KEY:-}" ]]; then
      echo "ANTHROPIC_API_KEY is set in this shell: unset it, or requests are billed to the API key, not your subscription" >&2
      exit 1
    fi
    if [[ "${2:-}" == "--show" ]]; then
      export MASK_SHOW=1 MASK_PROOF=1
      echo "showing every swap; proof log: $STATE/proof.jsonl (0600, holds real values; delete it when done)"
    fi
    cd "$HERE"
    uv sync --quiet
    echo "mask proxy on http://127.0.0.1:$PORT (Ctrl+C to stop). Now, in another terminal: $0 claude"
    LITELLM_MASTER_KEY="$key" MASK_PORT="$PORT" exec uv run --quiet python serve.py
    ;;
  claude)
    shift
    eval "$(client_env)"
    if ! curl -fsS -o /dev/null "http://127.0.0.1:$PORT/health/liveliness"; then
      echo "the mask proxy isn't running: start it first with: $0 proxy" >&2
      exit 1
    fi
    exec claude "$@"
    ;;
  env)
    client_env
    ;;
  proof)
    shift
    cd "$HERE"
    exec uv run --quiet python proof.py "$@"
    ;;
  try)
    shift
    cd "$HERE"
    uv sync --quiet
    exec uv run --quiet python "$HERE/../claude-tests/try.py" "$@"
    ;;
  demo)
    shift
    cd "$HERE"
    uv sync --quiet
    exec uv run --quiet python "$HERE/../claude-tests/demo.py" "$@"
    ;;
  *)
    sed -n '2,13p' "$0" | sed 's/^# \{0,1\}//'
    exit 2
    ;;
esac
