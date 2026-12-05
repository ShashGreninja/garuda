# Garuda on Linux and WSL 2

The first release targets x86-64 Ubuntu 22.04 and 24.04, Ubuntu on WSL 2, Debian 13, and Fedora 44. Each host needs glibc 2.35 or later, a running systemd manager, and Landlock ABI 4 or later. An image with an older kernel needs a kernel upgrade even if its glibc is compatible. Run Garuda from the Linux account that will own the wallet. Garuda asks for sudo when it needs to install files.

On WSL, check the distro is on WSL 2 with `wsl --list --verbose` in PowerShell. Update WSL with `wsl --update` if needed. If systemd is disabled, add `systemd=true` under `[boot]` in `/etc/wsl.conf`, run `wsl --shutdown` from PowerShell, and reopen the distro. Garuda stages the package on the Linux filesystem. WSL 1, ARM64, musl, and non-systemd hosts are outside the initial support matrix.

## Install from a published release

Run the bootstrap URL listed in the release notes. Replace `TAG` with the published release tag.

```sh
curl -fsSLo garuda-install.sh https://github.com/OWNER/PUBLIC-REPO/releases/download/TAG/install.sh && sh garuda-install.sh
```

When someone gives you the release file directly, run it with `sh ./garuda-linux-amd64.run`. If you get the file outside the release page, verify its checksum and signature with the release public key obtained from a trusted source. The file already contains the manifest, wallet, Python runtime, dependencies, and both pinned document and web classifiers. An incomplete download is rejected before extraction.

The bootstrap and distribution package installation require internet access. If selected, Ollama, local model weights, and coding clients can add downloads. Remote inference needs the provider credentials configured in the wallet. Garuda asks for the policy password and a Foundry keystore in the terminal.

For Enhanced or Maximum, Garuda checks that Tor can connect. If this fails, rerun Garuda after fixing the connection or explicitly select Regular. Maximum uses zkAPI on Sepolia. Setup and funding can be completed from the wallet. To resume agent setup, use the retry command printed for the selected client or follow the [agent connection guide](../pipeline/new/AGENT-CONNECT.md).

If an install is interrupted, run the same release file again. Garuda verifies and replays the installation steps, with progress recorded in `/opt/garuda/install.json`. Run `garuda uninstall` after installation, or `sh ./garuda-linux-amd64.run uninstall` if the launcher has not been installed yet. Uninstall keeps the policy engine’s wallet data and the owner’s wallet settings.

If you skipped the optional browser, run `sh ./garuda-linux-amd64.run --add-browser` with the same release file after the wallet is set up.

## Build and qualify a release

1. Create a `garuda-vX.Y.Z` tag from a clean commit. Configure an Ed25519 private signing key as `GARUDA_RELEASE_SIGNING_KEY` in the `garuda-release` environment. The workflow needs anonymous access to both pinned Hugging Face revisions. For a separate public release repository, set `GARUDA_PUBLIC_RELEASE_REPOSITORY` to its `owner/repo` and give `GARUDA_PUBLIC_RELEASE_TOKEN` Contents write access there.
2. Run **Build Garuda Linux release** with the tag. It verifies the generated artifact and attaches the installer, bootstrap, public key, signed checksum, and signature to a draft release. Keep the signing key outside the published artifacts.
3. Before publishing, test the draft `.run` on clean Ubuntu VirtualBox, Ubuntu WSL 2, Debian and Fedora. Verify startup and restart, wallet registration, the pipeline handshake, and a read-only testnet request. Exercise all three privacy levels, blocked Tor, deferred zkAPI, a corrupt download, a disabled systemd manager, insufficient disk, and interrupted install/retry/uninstall. Confirm that wallet state survives uninstall. Verify the HTTPS bootstrap after publication.

OpenRC is a follow-up. It needs equivalent service isolation, ownership and socket permissions, restart behavior, and verification of Tor and Sepolia zkAPI before it can advertise the same privacy options.
