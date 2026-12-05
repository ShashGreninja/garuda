# Browser extension and CaMeL

The Chrome extension sends a chat turn to `wallet-host` over native messaging. The host starts the same `pipeline.serve` child as the terminal wallet, using the shared sandbox launcher. The child gets the current engine context and can ask for grounding reads. The host submits released requests to the policy engine, which validates them and owns transaction approvals and signing. The host sends outcome codes back to CaMeL for follow-up turns.

## Model settings

The extension host reads `${XDG_CONFIG_HOME:-$HOME/.config}/wallet-extension/models.json` on the Linux or WSL side. For example:

```json
{
  "planner": {"provider": "openrouter", "model": "meta-llama/llama-3.3-70b-instruct"},
  "extractor": {"provider": "ollama", "model": "qwen2.5:7b-instruct"}
}
```

`extractor: null` uses the Planner settings for both roles. Fresh settings use OpenRouter with `meta-llama/llama-3.3-70b-instruct` for the Planner and local Ollama with `qwen2.5:7b-instruct` for the Extractor. The installer's `--local-model` option replaces the default Extractor model until model preferences are saved. Provider credentials use the same lookup as the terminal wallet, with provider key files in the extension-specific directory and provider environment variables taking precedence. The extension Settings page can update either role. The host validates these fixed operations, saves the key separately, never returns it, and starts a new pipeline peer on the next turn after a successful change.

The extension saves onboarding progress, chosen wallet and appearance in profile-local extension storage. Setup opens with wallet and network, then shows the editable Planner and Extractor forms and Filtering. The third screen previews privacy modes and applies the selected routing on request. Setup supports skipping and can be restarted from Settings. Resetting extension data starts setup again but does not remove host model configuration or engine wallets. Clearing ordinary website cookies is not an extension-data reset.

The gear opens Payments, Wallet, Analytics, Privacy, and Settings. Payments shows the saved batching mode and recurring method under Payment defaults. Both defaults require the policy password to change. In Privacy, Regular uses direct routes, Enhanced enables both Tor settings, and Maximum also selects zkAPI inference. The browser worker records an interrupted mode change so the user can retry it before sending another chat request. Turning Chain Tor off still requires the policy password. Model Tor is stored in the native host's extension model settings and applies to remote provider calls. The zkAPI route uses its Unix socket and clears the model proxy, ordinary provider credentials, and model fallback when the host configures the pipeline.

Switching networks during setup uses the engine's confirmation window. The setup page shows that it is waiting and can reopen the confirmation; a declined switch leaves the current network unchanged. A panel running against an older worker or native host reports that the extension or host needs to be reloaded or updated.

Removing an RPC provider uses the engine's confirmation. The native host submits the validated provider name and network without opening a second confirmation.

## Running the host

The [user guide](EXTENSION-RELEASE.md) covers the packaged companion and Chrome's **Load unpacked** flow. The companion registers the extension ID derived from the packaged manifest key. The steps below apply when building from source.

1. In the Linux or WSL checkout, run `uv sync` (the injection classifiers need their downloaded models, not PyTorch: without the models every attached document is blocked) and build the native host with `cargo build --manifest-path policy-engine/bridge/Cargo.toml --bin wallet-host`.
2. Register the rebuilt binary with `extension/native-host/install.sh --mode demo --host /absolute/path/to/wallet-host`. The demo launcher selects the newest demo engine socket. In setgid mode the host uses the root-owned pipeline installed by `policy-engine/scripts/setup-engine-user.sh`.
3. Reload the extension and open its side panel. Registration derives the extension ID from the manifest key.

In dev mode `EF_PIPELINE_DIR` can point the host to a different checkout containing the pipeline's `.venv`. The native host writes startup errors to `${XDG_STATE_HOME:-$HOME/.local/state}/ef-wallet/wallet-host.log`.

## UI handoff

- Browser chat keeps context in a CaMeL session while that session is open. Switching chats resets the session. Stored browser transcripts stay available in the panel.
- The panel tracks typed and pasted spans across textarea edits. The host checks the segments against the submitted text before forwarding them. When origin information is missing on recall or retry, the panel treats the text as pasted.
- Settings and setup save Filtering in the browser profile. Regular, Enhanced and Maximum map to the existing pipeline levels `easy`, `medium` and `hard`. Settings also saves an optional local Ollama fallback. Changing either starts a fresh pipeline session on the next turn. A failed primary can prompt for a single use, permission for the session, or refusal.
- When zkAPI inference becomes unavailable, the host closes that pipeline peer so a retry after reconnecting gets a new Unix socket. Failed funding approvals tell the user when to request a fresh quote or check status and recover an operation before retrying.
- Analytics can inspect a transaction, the latest 20 requests and the latest 20 responses. It can download up to 1000 history rows as CSV or JSON with since, tag and payee filters. These reads return directly to the panel. Chat can request read-permission changes through the settings intent. In setgid mode reads stay open by engine design.
- Privacy can select zkAPI inference, check components and funding status, open interactive setup or the upstream recovery menu in a desktop terminal, and start or stop the configured client. Opening either terminal requires policy-password authorization. The panel remains usable while that terminal is open (D170). Verified stale sockets do not prevent opening the terminal; live or unsafe sockets do (D168). The host can also connect to an already running Sepolia or Anvil client. Selecting zkAPI starts a new pipeline session on the next turn. Startup and inference failures surface in chat.
- First setup uses the engine's network, which must be Sepolia or Anvil. Existing profiles must already use one of those networks (D177).
- Deposits, whole-note withdrawals and public returns use client quotes. Destinations may be entered as addresses or selected from saved wallets and active payees (D176). A return can specify an amount or request all public ETH after fees; in either case the reviewed quote fixes the amount and destination. The approval window shows exact quoted amounts and asks for the policy password (D174). An expired quote requires another review. A reserved withdrawal can be re-quoted to its saved destination from Privacy when the client administration API is available (D166). Top-up withdraws to the funding address and shows the total for a separately approved deposit once the withdrawal completes. Status includes the public and private balances and any saved withdrawal destination.
- CaMeL yes/no checks use the existing confirmation popup. The pipeline question is shown in chat, and the popup uses fixed wording. Record choices use the approval window and return the selected index or a cancellation to the pipeline. The separate engine approval card remains the path for authorizing a transaction.
- Press Esc in the side panel while the assistant is working to cancel the current prompt. The panel shows “Request cancelled.” and starts a fresh pipeline session on the next prompt. Files belong to the prompt they were sent with. Use the approval window to answer any open confirmation or transaction card.
- Wallet controls expose provider management, the speed-up fee limit, pipeline read permissions when reported by the engine, and speed-up or cancellation by transaction hash. Provider URLs go directly to the host without a model request (D175). Settings can clear a session flag or change the policy password through the engine's approval flow (D172–D173). The host validates fixed actions and the engine handles authorization; read permissions remain subject to its access mode.
- The Commands shortcut opens local help listing chat and menu capabilities without starting a model request.
- The host uses the released reply's attachment handles to associate accepted documents with payments. The current release gate emits attachment mappings for top-level requests.
