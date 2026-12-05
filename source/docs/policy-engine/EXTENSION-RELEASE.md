# AI Wallet user guide

AI Wallet uses Chrome for chat and approval windows. An Ubuntu companion runs the policy engine and pipeline. Use Ubuntu 24.04 amd64, or Windows Chrome with an Ubuntu 24.04 amd64 WSL 2 distribution. Enable systemd inside WSL before installing the companion.

Share the extension folder, companion archive, and checksums through the private submission channel. Keep the submission private until the results are announced.

## Match the files before installing

Use the unpacked extension ZIP, companion archive, and checksum file with the same version and commit in their names. In Ubuntu or WSL, run `sha256sum -c *-SHA256SUMS` from a folder containing those three files for one build. After extracting the companion, its `BUILD` file lists the version, full commit, and expected Chrome extension ID. Compare that ID with the one shown on the extension card in `chrome://extensions`.

## Install and upgrade

1. Install Chrome, `uv`, and the Ubuntu `acl`, `curl`, and `tesseract-ocr` packages. Install the Chromium system libraries using the pinned Playwright CLI's `install-deps chromium` command. Install and start Tor if you use the default Chain Tor setting with a remote RPC.
2. Verify the companion archive against the release checksum. Extract it on Ubuntu's filesystem and run `bash companion.sh install`. The installer uses sudo, prompts for the CPU or GPU setup, and asks for a policy password on a fresh installation. Keep `N` for zkAPI unless you want to install the upstream tools separately. The companion includes Foundry and starts the local Anvil network automatically whenever Ubuntu starts.
3. Extract the extension ZIP into its own folder. In Chrome, go to `chrome://extensions`, turn on **Developer mode**, click **Load unpacked**, and select the folder containing `manifest.json`. In a source checkout, select `extension/`. Pin AI Wallet and open its side panel. The companion registers the unpacked extension ID with Chrome on Ubuntu or with Windows Chrome from WSL.
4. In setup, choose the wallet and network, then review the configured models and privacy mode. Use the chat header to switch wallets or networks later. To reopen setup, go to **Settings → Onboarding**. For a local demo, run Ollama in Ubuntu and pull `qwen2.5:7b-instruct`. In the model forms at the top of **Settings**, set the planner to Ollama and the extractor to **Same as planner**.
5. To upgrade, finish any open approvals and close the side panel. Extract the new companion and rerun the install command. The installer replaces the runtime and restarts the engine using the existing store. Replace the files in the unpacked extension folder, click **Reload** on its card in `chrome://extensions`, and reopen the side panel.

The wallet supports pinned test networks only. Use the terminal wallet for external-agent access and pre-approved automatic note-expiry withdrawals.

## Open from the local Garuda site

In `frontend`, run `npm ci` and `npm run dev -- --host localhost --port 4321`. Load or reload the extension in Chrome, then visit `http://localhost:4321/demo/` and click **Open Chrome wallet**. Chrome opens the same side panel as the toolbar icon. If the button shows setup help, use AI Wallet in Chrome's Extensions menu. Hosted copies also use the Extensions menu.

## Connection and funding support

- If Chrome cannot reach the wallet, check `systemctl status policy-engine.service` in Ubuntu and reopen the side panel. In WSL, check that Windows Chrome is running under the same Windows user who installed the companion. Re-run the companion installer if Chrome lost its native host registration.
- If remote chain traffic fails with Tor enabled, start the local Tor SOCKS service. In Privacy, Enhanced and Maximum enable Tor for chain traffic and remote models. Applying Regular turns off both settings. Turning off Chain Tor requires the policy password and exposes your direct connection to the RPC and indexer.
- If Privacy asks for a companion update while the wallet is connected, install current builds of both the policy engine and `wallet-host`, restart the engine service, and reopen the extension.
- Choose **Anvil** in the network menu to use the local test chain. Wallets need local test ETH before they can send. If Anvil stays unavailable after reopening the wallet, reinstall or update the companion. If the installer reports a port conflict, close the other app using port 8545 and rerun the installer. Public testnets are available independently.
- Wallet controls and regular chat work without classifier weights. The installed document classifier lives in `/opt/ef-pipeline/models`. Web pages and pasted text use a separate model in `/opt/ef-pipeline/web_models`. Check that the web model is installed there before trying those features. Web reading also requires the pinned Headless Shell and its Ubuntu libraries.
- For zkAPI, select Sepolia or Anvil, then open setup in a supported Linux desktop terminal or use the Ubuntu terminal wallet. Keep the setup terminal open for first funding. If the client disconnects, reconnect and check status before requesting another funding quote. Review a new quote when fees change or the quote expires. Check status and use the recovery menu for an interrupted or reserved operation.
- To remove the companion, run `bash companion.sh uninstall` from the extracted package. Remove the extension separately in Chrome. The companion uninstall keeps engine wallets, history, local Anvil chain state, and model settings for reinstall. Export conversation history you need before removing the extension. Chrome manages the extension's local storage.

## Build and rehearse the private demo

From a committed checkout on Ubuntu 24.04 amd64 with Foundry 1.9.0 on `PATH`, run `bash scripts/package-extension.sh --unpacked`. If Foundry is installed elsewhere, set `EF_RELEASE_FOUNDRY_DIR` to the directory containing `anvil` and `cast`. The extension ZIP preserves the manifest key that Chrome uses to assign the extension ID. The companion contains the native binaries, both Foundry tools, the pipeline, its dependency lockfile, and Playwright's pinned Headless Shell. The filenames and companion build record identify the source commit. Set `EF_RELEASE_CLASSIFIER_DIR` to the absolute path of an authorized copy of the pinned document snapshot to bundle it. The web and paste model is installed separately and requires authorized Hugging Face access.

Rehearse on the companion's isolated Anvil. In the extension, select **Anvil** and create a fresh test-only wallet. Fund its public address with `/usr/local/bin/cast rpc --rpc-url http://127.0.0.1:8545 anvil_setBalance <public-address> 0x56bc75e2d63100000`. Review and decline a test payment in Chrome, then approve a separate test payment and check Analytics.

## Chrome permissions

| Permission | Use |
| --- | --- |
| `sidePanel` | Opens the wallet's chat and controls beside the current tab. |
| `nativeMessaging` | Sends wallet requests to the locally installed Ubuntu companion and receives confirmations and results. |
| `storage` | Saves browser-profile preferences, onboarding progress, and conversations. |
| Localhost demo content script | Opens the Chrome side panel on a click at `http://localhost:4321/demo/`. The message carries only the launch command. |

## Data handling

AI Wallet uses the information you enter in chat, paste, attach, or select to process wallet requests. The browser profile stores settings and conversations. The companion stores wallet records, history, and model settings on Ubuntu. Provider API keys are saved by the native host. Wallet passwords entered in the approval window go to the companion for authorization. The extension does not save those passwords in its conversation history.

If you select a remote model provider, the companion sends the model input needed for the request to that provider. The configured planner and extractor have different roles. The planner receives the prompt with addresses masked and sees document handles. A remote extractor can receive prepared content from the documents or pages you ask it to read. If you enable zkAPI, inference goes to the configured zkAPI service through its local client. Requests for chain data and broadcasts go to the configured RPC or indexer. Transactions broadcast on a public testnet are visible on that network. If you ask the wallet to fetch a public page, the companion requests it from that site.

Delete conversations under **Settings → Conversations**. Removing the extension clears the browser's extension data. Companion uninstall preserves local wallet data and configuration for reinstall. Third-party model providers, RPC services, indexers, and sites have their own data practices.
