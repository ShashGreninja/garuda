# Garuda documentation follow-up

## High priority

- [ ] **Clarify which branch to check out.** The clone instructions switch to `MVP`, while the Garuda guide is on `MVP-doc1`. Tell readers which branch contains the version they are following. [Setup](../SETUP.md#2-get-the-code)
- [ ] **Clarify what the Chrome companion bundles.** `EF_RELEASE_CLASSIFIER_DIR` supplies the document model. Web pages and pasted text use a separate model. Explain which model files ship in the archive and how readers can check whether web and paste support is available. [Chrome release guide](policy-engine/EXTENSION-RELEASE.md) · [Packaging script](../scripts/package-extension.sh)

## Medium priority

- [ ] **Distinguish the two sockets.** Both the terminal wallet and Chrome's `wallet-host` connect to `engine.sock`. The terminal wallet listens on the separate external-agent socket when the inbox is enabled. Correct both introductions. [Pipeline architecture](pipeline/new/ARCHITECTURE.md) · [Agent inbox](AGENT-INBOX.md)
- [ ] **Refresh feature and branch labels.** Update the status of the packaged Chrome build and macOS installer to reflect their presence in the current checkout. Describe the current browser settings in the component guide and keep the macOS installer’s release-manifest requirement clear. [Feature inventory](FEATURES.md) · [Component guide](../documentation/components.md) · [macOS installer](../installer-mac/README.md)
