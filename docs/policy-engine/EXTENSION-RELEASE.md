# AI Wallet extension setup and support

AI Wallet uses Chrome for chat and approval windows. An Ubuntu companion runs the policy engine and pipeline. Use Ubuntu 24.04 amd64, or Windows Chrome with an Ubuntu 24.04 amd64 WSL 2 distribution. Enable systemd inside WSL before installing the companion.

## Install and upgrade

1. Install Chrome, `uv`, Foundry's `cast`, and the Ubuntu `acl`, `curl`, and `tesseract-ocr` packages. Install the Chromium system libraries using the pinned Playwright CLI's `install-deps chromium` command. Install and start Tor if you use the default Chain Tor setting with a remote RPC.
2. Verify the companion archive against the release checksum. Extract it on Ubuntu's filesystem and run `bash companion.sh install`. Pass an absolute path to `cast` as the second argument if it lives outside `~/.foundry/bin/cast`. The installer uses sudo, prompts for the CPU or GPU setup, and asks for a policy password on a fresh installation. Keep `N` for zkAPI unless you want to install the upstream tools separately.
3. Install AI Wallet from the Chrome Web Store, pin it, and open its side panel. On WSL, the installer registers the host with Windows Chrome for the current Windows user. On native Ubuntu it registers with Chrome for the current Linux user.
4. In Settings, choose a wallet and network. Configure an OpenRouter API key for the default planner and run Ollama locally with `qwen2.5:7b-instruct` for the default extractor. Choose other providers in Settings if you already use them.
5. To upgrade, close the side panel and finish any open approvals. Extract the new companion and rerun the install command. The installer replaces the runtime and restarts the engine using the existing store. Reopen the side panel once Chrome has updated the extension.

The wallet supports pinned test networks only. Use the terminal wallet for external-agent access and pre-approved automatic note-expiry withdrawals.

## Connection and funding support

- If Chrome cannot reach the wallet, check `systemctl status policy-engine.service` in Ubuntu and reopen the side panel. In WSL, check that Windows Chrome is running under the same Windows user who installed the companion. Re-run the companion installer if Chrome lost its native host registration.
- If remote chain traffic fails with Chain Tor enabled, start the local Tor SOCKS service. Turning Chain Tor off requires the policy password and exposes your direct connection to the RPC and indexer. Model Tor is separately controlled in Settings.
- If a document is blocked because the classifier cannot load, check the companion installation and pinned classifier files. Web reading requires the pinned Headless Shell and its Ubuntu libraries.
- For zkAPI, select Sepolia or Anvil, then open setup in a supported Linux desktop terminal or use the Ubuntu terminal wallet. Keep the setup terminal open for first funding. If the client disconnects, reconnect and check status before requesting another funding quote. Review a new quote when fees change or the quote expires. Check status and use the recovery menu for an interrupted or reserved operation.
- To remove the companion, run `bash companion.sh uninstall` from the extracted package. Remove the extension separately in Chrome. The companion uninstall keeps engine wallets, history, and model settings for reinstall. Export conversation history you need before removing the extension. Chrome manages the extension's local storage.

## Release build and reviewer setup

From a committed checkout on Ubuntu 24.04 amd64, run `bash scripts/package-extension.sh <store-extension-id>`. Get the item ID from the Store dashboard. For a first upload, build with `--draft` and use the draft ZIP to create the unpublished item. Draft artifacts use the development ID. Increase the manifest version after uploading a draft, then rebuild with the actual item ID before final package testing. Official companion builds require access to, and distribution rights for, the pinned classifier. Set `EF_RELEASE_CLASSIFIER_DIR` to the absolute path of an authorized local copy of that exact revision if it is already available. The Store ZIP contains browser runtime files and assets. The matching companion contains native binaries, pipeline source, locked dependencies metadata, the classifier, and Playwright's pinned Headless Shell. The release filenames and companion build record identify the source commit.

Give reviewers the matching companion and checksum, installation steps above, and a dedicated funded test profile or isolated Anvil setup. Ask them to open the side panel, confirm the native host is connected, review and decline a test payment, then approve a separate test payment and check Activity. Provide the test environment and the model setup needed for these steps in the reviewer notes.

[Chrome Web Store publishing guide](https://developer.chrome.com/docs/webstore/publish) · [Extension ID and public key](https://developer.chrome.com/docs/extensions/reference/manifest/key)

## Store listing draft

**Name** AI Wallet

**Short description** Manage Ethereum testnet wallets from Chrome. Review and approve transactions through your Ubuntu companion.

**Description** Use the side panel to ask about your wallet, prepare payments, and manage saved payees and recurring payments. Review the details in a dedicated approval window. AI Wallet requires a companion on Ubuntu or Windows with Ubuntu WSL and supports test networks only.

**Permission justifications**

| Permission | Use |
| --- | --- |
| `sidePanel` | Opens the wallet's chat and controls beside the current tab. |
| `nativeMessaging` | Sends wallet requests to the locally installed Ubuntu companion and receives confirmations and results. |
| `storage` | Saves browser-profile preferences, onboarding progress, and conversations. |

## Privacy disclosure draft

AI Wallet uses the information you enter in chat, paste, attach, or select to process wallet requests. The browser profile stores settings and conversations. The companion stores wallet records, history, and model settings on Ubuntu. Provider API keys are saved by the native host. Wallet passwords entered in the approval window go to the companion for authorization. The extension does not save those passwords in its conversation history.

If you select a remote model provider, the companion sends the model input needed for the request to that provider. The configured planner and extractor have different roles. The planner receives the prompt with addresses masked and sees document handles. A remote extractor can receive prepared content from the documents or pages you ask it to read. If you enable zkAPI, inference goes to the configured zkAPI service through its local client. Requests for chain data and broadcasts go to the configured RPC or indexer. Transactions broadcast on a public testnet are visible on that network. If you ask the wallet to fetch a public page, the companion requests it from that site.

Delete conversations from Settings. Removing the extension clears the browser's extension data. Companion uninstall preserves local wallet data and configuration for reinstall. Third-party model providers, RPC services, indexers, and sites have their own data practices. AI Wallet's use of information received from Google APIs adheres to the Chrome Web Store User Data Policy, including its Limited Use requirements.

Publish the privacy disclosure at the release's public privacy-policy URL and use that URL in the Store dashboard. Complete the dashboard disclosures for the release settings and data flows above.

[Chrome Web Store user data policies](https://developer.chrome.com/docs/webstore/program-policies/policies) · [Dashboard privacy fields](https://developer.chrome.com/docs/webstore/cws-dashboard-privacy)
