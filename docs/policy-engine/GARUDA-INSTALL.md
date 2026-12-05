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

### Get a private test artifact

Use a private source repository whose readers are authorized to receive both classifier weights. Configure a protected `garuda-test` environment and restrict it to the test tags. Set its `GARUDA_PRIVATE_ARTIFACT_APPROVED` variable to `true` after checking repository access. Store `GARUDA_HF_READ_TOKEN` with read access to both pins and the Ed25519 `GARUDA_RELEASE_SIGNING_KEY` as environment secrets.

Push a `garuda-test-vX.Y.Z` tag from a clean commit to start **Build Garuda Linux release**. Download `garuda-private-test-linux-amd64` from that run's Actions artifacts. It expires after 14 days. Transfer `garuda-linux-amd64.run` from the downloaded archive to the VM and run `sh ./garuda-linux-amd64.run`. The guest needs no model token or source build tools. The private run publishes neither a bootstrap nor a GitHub release. Use the trusted build run to obtain the file, or verify the detached checksum with the signing public key obtained independently.

### Build a public draft

After redistribution is approved, set `GARUDA_REDISTRIBUTION_APPROVED=true` and the signing secret in the protected `garuda-release` environment. The workflow must download both pinned revisions anonymously. For a separate public asset repository, set `GARUDA_PUBLIC_RELEASE_REPOSITORY` to its `owner/repo` and give `GARUDA_PUBLIC_RELEASE_TOKEN` Contents write access there. Push a `garuda-vX.Y.Z` tag from a clean commit. The workflow creates a draft with the installer, bootstrap, public key, checksum, and signature. Keep it in draft until qualification passes. The workflow can also be dispatched manually for an existing tag once it is on the default branch.

### Developer source build

Run `bash installer/setup-builder.sh` on an x86-64 Ubuntu or Debian **builder**. It checks RAM and disk before downloading, reuses a working Podman or Docker engine, `uv`, and the Go version in `installer/go.mod`, and installs missing tools. Run the build command it prints. The build verifies cached classifiers and may prompt once for a Hugging Face read token that can access both repositories. Alternatively, give the build `HF_TOKEN` through your shell environment. At completion use the exact printed verification command on the builder, or copy the archive at the printed absolute path to the guest.

### Record qualification

Record the commit, tag, run ID, SHA-256 of the exact `.run`, Ubuntu image and kernel, vCPU/RAM/disk settings, network and package cache state, and CLI exit status for each case. Keep these results with the draft. For VirtualBox start from a clean Ubuntu Desktop snapshot with 6 vCPUs, 4.3 GiB RAM, and 25 GiB disk. Record available disk across `/`, `/opt` and `/var/tmp` before, during, and after each install to capture peak disk use. Keep the installer timing lines for download, verification, extraction, package installation, and onboarding. Target under five minutes for the cached core phase and record cold Full installation separately.

| Case | Result to record |
| --- | --- |
| Full from a clean desktop | Signed `.run` verifies and installs without Go, Podman, `uv`, or HF credentials. Use test documents and a web page to verify Word, Excel and browser reading. Reboot to the graphical login and open the wallet. |
| Quick from the same clean snapshot | It completes without installing the optional document or browser tools. |
| Repeat Full | Working LibreOffice and the matching Chromium executable are reused. |
| Interrupted run and retry | Resume pending onboarding, then verify the setgid wallet, real policy-engine socket, sandboxed pipeline hello, and a read-only testnet request. |
| Resource constraints | Insufficient disk stops early. Under memory pressure, swap cleanup leaves active Garuda swap available and gives a retry command. |
| Build handoff and authentication | Paste the emitted command at the repo root. With a rejected shared HF token, the build stops at the named repository and prompts at most once. |

Repeat the signed installation check on Ubuntu WSL 2, Debian and Fedora. Exercise all privacy levels, slow and blocked Tor, cached sudo, case-folded wallet names, deferred zkAPI, Anvil chain ID, a corrupt bundle, a disabled systemd manager, and uninstall preserving wallet state. Verify the HTTPS bootstrap after publication.

OpenRC is a follow-up. It needs equivalent service isolation, ownership and socket permissions, restart behavior, and verification of Tor and Sepolia zkAPI before it can advertise the same privacy options.
