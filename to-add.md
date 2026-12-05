# Extension feature follow-up

## Implementation status

The requested extension features are implemented in the current working tree. This includes the record picker, mixed pasted-text handling, document safety controls, filtered CSV/JSON history export, speed-up limits and controls, fallback prompts, pipeline read permissions, transaction inspection, recent request/response reads, cancellation, and pending-payment review.

The extension also has a dedicated zkAPI tab and inference route; setup, status and lifecycle controls; quoted deposit, withdrawal, return-all and top-up flows; saved destination selection; and a separately authorized upstream recovery menu. zkAPI inference does not pass ordinary provider endpoints or credentials to the pipeline and does not fall back to an ordinary provider on zkAPI failure. Administrative readiness is separate from inference readiness, so an unfunded account can be set up while inference retains its stricter checks. The host checks startup stability and reports setup/recovery guidance when the upstream process exits.

Other implemented controls include recurring actions for saved wallets, partial withdrawal, session-flag clearing, policy-password changes, adding and removing RPC providers without a model request, and local Commands help. Native-host requests use fixed actions and the engine's approval flow. Documentation has been updated in the policy-engine docs, feature list, extension README, and this checklist.

Testing resumed on 2026-12-02. Chromium connected to the real native host and policy engine on an isolated Anvil chain. Browser approvals, deposits, and a private withdrawal were exercised. The results and open checks are listed below.

## Decisions and safety constraints

- Keep zkAPI as a dedicated tab alongside Wallets, Payees, Activity, Requests, Recurring and Settings.
- Run connected checks against an isolated local Anvil stack and separate test profile. A funded Sepolia check is separate and has not been run. Only pinned testnets are permitted.
- Direct controls use validated, fixed native-host request templates and the engine's existing approval flow. Terminal-only display controls do not need browser equivalents.
- Funding is outside engine payment caps. Show the operation, network, amount, destination and fee; require the policy password; bind authorization to the reviewed quote; and require renewed approval when a quote expires or changes.
- Never pass ordinary provider endpoints or credentials to the pipeline in zkAPI mode, and never silently fall back to an ordinary provider after a zkAPI failure.
- Preserve existing working-tree changes, including unrelated edits. Follow `AGENTS.md` and the relevant skills when work resumes.

## What remains

The following validation remains:

- **Connected inference:** Repeat the connected browser request with a live model on a machine with enough memory. The local model fixture verified the real browser, native host, pipeline and zkAPI route. Automated checks cover credential isolation and refusal to fall back.
- **Setup and funding:** Complete browser-opened setup on a machine with a supported desktop terminal. Browser deposit, withdrawal, fixed-amount return, return-all, and both steps of top-up passed on Anvil.
- **Recovery parity:** Verify recovery from interrupted deposits, public returns and top-ups, saved destinations, and the upstream recovery menu. The reserved private withdrawal was resumed in Chromium and paid the original recipient on Anvil.
- **Extension behavior:** Exercise the picker, mixed paste edits and retries, safety changes, fallback decisions, export filters and downloads, read permissions in each engine access mode, transaction inspection, recurring controls, session/password settings, RPC provider controls, and Commands help. Check approvals, declines and errors in the connected browser flow.
- **Direct-command coverage:** Compare terminal commands against extension menus and chat; verify hash-based speed-up/cancellation, pending-payment review, authorization and error handling.
- **Live checks.** Resolve the three live Ollama failures listed below. The funded Sepolia check needs a configured and funded test profile.

## Validation on 2026-12-02

- All 35 extension JavaScript tests passed. The background worker test fixture now supplies Chrome's session storage API, which removes errors from the earlier run.
- All eight focused Python tests passed. They cover zkAPI routing and the test stack's seed launcher.
- The native host passed 63 unit tests and three integration tests in a copy on WSL's Linux filesystem. One live admin test was skipped by default. The ownership and pipeline gateway tests both passed with Unix file permissions and a configured Python environment.
- The policy engine integration test passed. It confirmed that authorization asks for the policy password only.
- A fresh local zkAPI stack started on Anvil chain 31337, deployed the contracts, and wrote its deployment manifest. The stack shut down after the check. Browser requests and funding were outside this run.
- `docs/TEST-INDEX.md` was regenerated and verified with `--check`. It lists 863 tests.

## Connected browser and live model follow-up

- Chromium reached the real native host and Anvil policy engine from a fresh browser profile. The setup button requested the policy password and displayed the missing terminal error after approval. This WSL environment had no supported terminal emulator.
- With the upstream client started separately, the browser could read the funding address before a private balance existed. Cancelling a deposit refused it. Another approval stopped before sending because the network fee quote changed or expired. A fresh 0.003 ETH deposit reached `active`, and a subsequent full private withdrawal reached `complete`.
- With a separately funded profile, the browser started the managed client and reported it ready. The top-up withdrawal completed and the browser showed the recommended amount for a separate deposit. Return-all reached `complete` after withdrawal. A fixed-amount return before withdrawal was blocked by the upstream client's saved transaction state.
- A fresh browser run completed a fixed-amount public return after the top-up withdrawal. The separate 0.003 ETH top-up deposit reached `active` after a first quote reported a shortfall.
- In that run, cancelling the private withdrawal left the recipient's balance unchanged. The browser's resume control reopened the saved withdrawal, requested the policy password again, and completed it. Anvil showed the original recipient received exactly 0.003 ETH.
- The first funded browser inference attempt was interrupted when WSL lost its services and Windows reported insufficient paging space. A fresh Anvil run with a lightweight local model fixture completed a funded chat request through Chromium, the native host, the sandboxed pipeline and the real zkAPI stack. The fixture received the request and its distinct reply appeared in Chromium. After stopping the managed client from the zkAPI tab, the next chat request displayed the unavailable error.
- With the client unavailable, a zkAPI chat attempt returned a visible error. The native host now directs the user to the zkAPI tab. First setup now explicitly uses Sepolia or Anvil from the engine, and setup or recovery on an existing profile checks its saved network (D177). After these changes, 63 native host unit tests and three integration tests passed. One live test remained skipped.
- The live run with Ollama's Qwen 2.5 model finished with seven passes and three failures. The greeting timed out, the planner interpreted the Ephemery network name as a wallet in the activity request, and the invoice test was blocked by the missing document safety model.
- The funded Sepolia check did not run. The environment had no configured zkAPI Sepolia profile for the test.

## Prior test evidence (before testing was deferred)

- 33 extension JavaScript tests passed; seven simulated pipeline zkAPI routing tests passed.
- Native-host compilation and focused readiness, recovery and refusal tests passed. A full native-host run had a filesystem ownership failure on the Windows-mounted workspace and a gateway failure because `uv` was missing from that process's PATH; a retry selected zero tests.
- A real Chromium smoke check confirmed the dedicated tab and route persistence. A browser-connected native host and engine approved a 0.003 ETH deposit to an active private note on isolated Anvil (chain 31337), while an upstream setup process was started separately to keep the client API running.
- That browser check did not cover opening setup from the extension, inference, withdrawal, return, top-up, disconnect, or browser-initiated recovery.
- The test launcher generates fresh test-only server seeds at runtime, starts Anvil silently, and supports isolated stack/provider state. Cached upstream source and built binaries used for local exploration are ignored artifacts, not tracked changes.

Gas calibration is available through the shared pipeline's network intent. A dedicated menu control remains optional.
