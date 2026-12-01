# Browser extension and CaMeL

The Chrome extension sends a chat turn to `wallet-host` over native messaging. The host starts the same `pipeline.serve` child as the terminal wallet, using the shared sandbox launcher. The child gets the current engine context and can ask for grounding reads. The host submits released requests to the policy engine, which validates them and owns transaction approvals and signing. The host sends outcome codes back to CaMeL for follow-up turns.

## Model settings

The extension host reads `${XDG_CONFIG_HOME:-$HOME/.config}/wallet-extension/models.json` on the Linux or WSL side. For example:

```json
{
  "planner": {"provider": "ollama", "model": "qwen2.5:7b-instruct"},
  "extractor": {"provider": "ollama", "model": "qwen2.5:7b-instruct"}
}
```

`extractor: null` uses the Planner settings for both roles. The default is local Ollama with `qwen2.5:7b-instruct`. Provider credentials use the same lookup as the terminal wallet, with provider key files in the extension-specific directory and provider environment variables taking precedence. Reopen the native connection after editing the file.

## Running the host

1. In the Linux or WSL checkout, run `uv sync --extra cpu` (without a PyTorch extra the injection classifier can't run and every attached document is blocked; `--extra cuda` for CUDA) and build the native host with `cargo build --manifest-path policy-engine/bridge/Cargo.toml --bin wallet-host`.
2. Register the rebuilt binary with `extension/native-host/install.sh --mode demo --host /absolute/path/to/wallet-host`. The demo launcher selects the newest demo engine socket. In setgid mode the host uses the root-owned pipeline installed by `policy-engine/scripts/setup-engine-user.sh`.
3. Reload the extension and open its side panel. Registration derives the extension ID from the manifest key.

In dev mode `EF_PIPELINE_DIR` can point the host to a different checkout containing the pipeline's `.venv`. The native host writes startup errors to `${XDG_STATE_HOME:-$HOME/.local/state}/ef-wallet/wallet-host.log`.

## UI handoff

- Browser chat keeps context in a CaMeL session while that session is open. Switching chats resets the session. Stored browser transcripts stay available in the panel.
- The host accepts a `pasted: true` flag on `user_text` for a whole pasted message. The existing panel sends a plain text turn.
- CaMeL yes/no checks use the existing confirmation popup. The pipeline question is shown in chat, and the popup uses fixed wording. A picker response is declined until the extension supports pipeline choices. The separate engine approval card remains the path for authorizing a transaction.
- The host uses the released reply's attachment handles to associate accepted documents with payments. The current release gate emits attachment mappings for top-level requests.
