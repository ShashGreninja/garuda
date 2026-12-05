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

Use the prebuilt artifact for VirtualBox testing. The installation map defaults to **Full**, which adds LibreOffice for Word and Excel and the pinned headless Chromium for web reading. Garuda reuses LibreOffice with Writer and Calc and any already installed copy of the matching Garuda Chromium revision. Choose **Quick** on the **Install profile** row to skip both installations and keep any existing copies. Local model downloads are opt-in with either profile. Garuda prints timings for the install steps. The source build checks tools and storage up front and uses one Cargo job below 8 GiB RAM by default. `CARGO_BUILD_JOBS` overrides it.

On smaller guests, Garuda limits concurrency and lowers its own CPU and disk scheduling priority. Below 6 GiB RAM, when memory is tight, there is little or no swap, and the disk has room, it can add 1 GiB of temporary swap on the guest's ext filesystem. The source builder uses it only if already running as root or `sudo -n` succeeds. Garuda tries to remove the file after the install or build. If the VM still needs the swap, Garuda prints its path and a cleanup command. Retry after freeing RAM. Garuda only manages the files it creates under `/var/tmp/garuda-swap.*`.

Enter your Linux account password only if sudo prompts for it. The policy password authorizes administration and policy changes. The Foundry keystore password unlocks the selected encrypted wallet file. Garuda accepts wallet names regardless of case when one keystore matches and uses the engine’s lowercase name for connected clients.

Enhanced and Maximum wait for Tor. If Tor is still connecting, choose whether to keep waiting or resume later. Maximum uses the shared zkAPI Sepolia test-access password issued by the zkAPI team. You can defer zkAPI, leaving remote inference pending while you use local wallet commands. Configure or fund zkAPI in the wallet’s F7 panel. To resume agent setup, use the printed retry command or the [agent connection guide](../pipeline/new/AGENT-CONNECT.md).

If onboarding is pending, run `garuda --resume` or add `--resume` to the original bundle command. Garuda checks the installed files and wallet startup before continuing. For an interruption earlier in the install, run the same release file normally. Garuda checks the digest of any remaining staged archives before reusing them. The progress record is `/opt/garuda/install.json`. Run `garuda uninstall` after installation, or `sh ./garuda-linux-amd64.run uninstall` if the launcher has not been installed yet. Uninstall keeps the policy engine’s wallet data and the owner’s wallet settings.

The bundle includes both `cast` and Anvil. Run `garuda anvil` in a separate terminal as your regular user, then select `/network anvil` in the wallet. The local node runs in the foreground on `127.0.0.1:8545`, chain ID `31337`. Stop it with Ctrl+C. The default wallet network stays Sepolia.

If you skipped the optional browser, run `sh ./garuda-linux-amd64.run --add-browser` with the same release file after the wallet is set up.

## Build and qualify a release

1. Create a `garuda-vX.Y.Z` tag from a clean commit. Configure an Ed25519 private signing key as `GARUDA_RELEASE_SIGNING_KEY` in the `garuda-release` environment. The workflow needs anonymous access to both pinned Hugging Face revisions. For a separate public release repository, set `GARUDA_PUBLIC_RELEASE_REPOSITORY` to its `owner/repo` and give `GARUDA_PUBLIC_RELEASE_TOKEN` Contents write access there.
2. Push the `garuda-vX.Y.Z` tag to trigger **Build Garuda Linux release**, including when the workflow lives on the installer branch. Once the workflow is on the default branch, you can also run it manually for an existing tag. It verifies the generated artifact and attaches the installer, bootstrap, public key, signed checksum, and signature to a draft release. Keep the signing key outside the published artifacts.
3. Before publishing, test the draft `.run` on clean Ubuntu VirtualBox, Ubuntu WSL 2, Debian and Fedora. On the 6 vCPU, 4.3 GiB RAM, 25 GiB VirtualBox profile, record download time, core install time, peak disk use, and Tor wait separately. Target under five minutes for the core install with the artifact and distro packages already cached. Verify startup and restart, wallet registration, the pipeline handshake, and a read-only testnet request. Exercise all three privacy levels, slow and blocked Tor, cached sudo, `TESTS` versus `tests`, deferred and rejected zkAPI access, Anvil chain ID, invalid optional agent config, a corrupt download, a disabled systemd manager, insufficient disk, and interrupted install/retry/uninstall. Confirm that wallet state survives uninstall. Verify the HTTPS bootstrap after publication.

OpenRC is a follow-up. It needs equivalent service isolation, ownership and socket permissions, restart behavior, and verification of Tor and Sepolia zkAPI before it can advertise the same privacy options.
