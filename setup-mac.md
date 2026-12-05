# Set up Garuda on macOS

## Install from a finished bundle

Use the complete `.tar` archive for your Mac. In **About This Mac**, look for an Apple chip (`arm64`) or an Intel processor (`amd64`). You need a macOS administrator account to install Garuda.

1. Unpack the archive and open Terminal in the folder containing `garuda` and `manifest.json`.
2. Run `sudo ./garuda` from the account that will use the wallet. Garuda reads the manifest next to the executable and checks the files against it.
3. Review which models run locally and which use a remote provider. If Seatbelt, the macOS sandbox, is unavailable, Garuda asks whether to quit or continue.
4. Choose **Regular** for direct connections or **Enhanced** for Tor. Enhanced is the default for bundles with Tor. **Maximum** requires Apple Silicon, working Seatbelt, and a bundle with zkAPI. If Tor connects, Maximum offers zkAPI setup on Sepolia and lets you fund it later in the wallet's F7 panel.
5. Set a policy password if prompted. Choose, create, or import a Foundry keystore. Garuda starts the policy engine and registers the wallet.
6. Select any coding clients you want to connect, or skip that screen. Open a new terminal and run `garuda`. On first launch, choose a supported testnet and enter a model provider API key if your setup requires one.

The archive includes Python, locked dependencies, and the private document and web injection classifiers. Recipients can install it without a Git checkout, Homebrew, Go, Rust, `uv`, or a Hugging Face token. Garuda downloads models from Ollama if you choose local models. Installing a missing coding client also uses the internet. Word (`.docx`) and Excel (`.xlsx`) files are unsupported attachments.

## Build a bundle from a fresh clone

Build on a Mac of the target architecture with Xcode Command Line Tools, Git, Go, Rust, and `uv`. Run this from the repo root to build a bundle without sudo.

```sh
installer-mac/install.sh --build-only
```

The script downloads the pinned classifiers, builds for this Mac, and checks the archive's SHA-256. It prints the paths to the archive and its checksum in `installer-mac/dist/`. Set `GARUDA_BUNDLE_DIST` to use a different directory. The script leaves any existing files with the same release name in place. Send both files to the recipient. The archive contains copies of the private classifiers.

To build and install on this Mac, run `installer-mac/install.sh`.

The classifier downloads try anonymous access first. If Hugging Face denies access, they try `HF_TOKEN_DOCS` or `HF_TOKEN_WEB` for the corresponding classifier, followed by `HF_TOKEN` or your saved login. In an interactive terminal, the commands prompt for a token with hidden input if those credentials do not work.

## Build with custom assets

Use `installer-mac/build-bundle.sh` to supply your own release archives or a local zkAPI checkout. Run these commands from the repo root to prepare the pinned classifiers.

```sh
uv sync --locked
uv run python -m pipeline.injection.download --anonymous-first
uv run python -m pipeline.injection.web_download --anonymous-first
```

The builder checks that both classifiers are on disk and match the checksums pinned in the repo. If it reports that a file `is missing or differs from its pin`, run the download command named in the error, then retry the build. A token without read permission for the corresponding repository cannot download that model.

By default, the builder downloads the verified release archives for your Mac. On Apple Silicon it also fetches the pinned zkAPI source. To supply your own release archives, put the following files for your Mac's architecture in one folder. Each file needs a `<filename>.sha256` sidecar with the trusted release digest in the first field.

| File | Contents |
|---|---|
| `python.tar.gz` | Python 3.14 standalone install-only archive |
| `foundry.tar.gz` | Foundry release archive containing `cast` |
| `tor.tar.gz` | Signed macOS Tor expert bundle |
| `Ollama-darwin.zip` | Ollama release archive containing `Ollama.app` |

```sh
bash installer-mac/build-bundle.sh /path/to/verified-assets
```

To build with a local checkout of the pinned zkAPI source on Apple Silicon, pass it as a second argument:

```sh
bash installer-mac/build-bundle.sh /path/to/verified-assets /path/to/zkapi-source
```

The builder compiles Garuda and the wallet components, downloads the locked Python wheels and Chromium headless shell, and packages them with the classifiers and Chrome extension. The archive and its SHA-256 file go in `installer-mac/dist/` or the directory set by `GARUDA_BUNDLE_DIST`.

## Connect a coding client

When Garuda offers coding-agent setup, choose **Yes**, use Space to select the clients, and press Enter. Garuda installs missing CLIs, copies the bundled `garuda` skill, and registers the `ef-wallet` MCP server under your account. The server starts through `/usr/local/bin/wallet-mcp` and receives the wallet name from setup. Garuda preserves other settings and reports conflicts with custom entries.

| Client | MCP configuration | Skill file |
|---|---|---|
| Claude Code | `~/.claude.json` under `mcpServers` | `~/.claude/skills/garuda/SKILL.md` |
| Codex | `~/.codex/config.toml` under `mcp_servers` | `~/.agents/skills/garuda/SKILL.md` |
| Antigravity | `~/.gemini/config/mcp_config.json` under `mcpServers` | `~/.gemini/config/skills/garuda/SKILL.md` |
| Gemini CLI | `~/.gemini/settings.json` under `mcpServers` | `~/.gemini/skills/garuda/SKILL.md` |

Gemini CLI also gets `~/.gemini/commands/garuda.toml` for the `/garuda` command.

### Connect a client after installation

Run the helper from your own account without `sudo`. Replace `savings` with the wallet name you registered:

```sh
/opt/ef-pipeline/venv/bin/python -I \
  /opt/ef-pipeline/app/installer/connect-agent.py \
  claude --wallet=savings --install-client
```

Use `codex`, `antigravity`, or `gemini` in place of `claude` for the other clients. The helper adds the same skill and MCP entry as the installer.

### Try a request

1. Run `garuda --agent` and leave that terminal open.
2. Open or restart your coding client and sign in. Use `claude mcp list` or `codex mcp list` to check for `ef-wallet`.
3. In **Codex**, type `$` in the Codex prompt, select `garuda`, and ask to check your wallet balance. The picker invokes the skill. The installer or setup helper adds the MCP configuration.
4. In **Claude Code**, **Antigravity**, or **Gemini CLI**, enter `/garuda check my wallet balance`.
5. Allow the agent in the wallet if prompted. Review and approve any transaction in the wallet.

## Load the Chrome extension

1. In Chrome, open `chrome://extensions` and turn on **Developer mode**.
2. Click **Load unpacked** and select `/opt/garuda/chrome`.
3. Open the Garuda side panel and check that it connects.

Garuda writes the Chrome native messaging manifest to `/Library/Google/Chrome/NativeMessagingHosts/com.ef.wallet.json`. Chrome uses the host ID `com.ef.wallet` to launch `wallet-host`. Linux uses the same host ID and puts its Chrome manifest under `~/.config/google-chrome/NativeMessagingHosts/`. The system-wide macOS registration works without writing inside the protected Chrome profile, so Terminal can keep Full Disk Access off for this check.

## Uninstall Garuda

1. Close the wallet. If you connected a coding client, remove its Garuda skill and `ef-wallet` MCP entry before uninstalling. Run this as your normal user, once for each connected client:

   ```sh
   /opt/ef-pipeline/venv/bin/python -I \
     /opt/ef-pipeline/app/installer/connect-agent.py claude --remove
   ```

   Replace `claude` with `codex`, `antigravity`, or `gemini` as needed. The helper preserves your other client settings, and the client itself stays installed.

2. In the extracted bundle folder, preview what will be removed and then run the uninstaller:

   ```sh
   ./garuda uninstall --demo
   sudo ./garuda uninstall
   ```

   Confirm with `y`. Garuda removes its installed programs, the launch daemons, and the Chrome native host registration recorded at install time. It keeps the policy engine's wallet data, history, and keystores under `/var/db/policy-engine` and your settings under `~/.config/wallet`.

3. If you loaded the extension, open `chrome://extensions` and click **Remove** on Garuda.

## Test a clean install

Use a fresh macOS VM or a spare Mac. A new account on a Mac that already has Garuda still shares installed binaries, launch daemons, and the system-wide Chrome registration. A temporary Chrome profile can test loading the extension, while a fresh Mac or VM also checks whether the installer creates the registration.

On the fresh system, install from the archive, open the wallet, and verify the Chrome side panel and an agent balance request. Run the installer again to test reinstall, then follow the uninstall steps above. A reinstall on your current Mac uses the retained wallet data.

See the [macOS installer README](installer-mac/README.md) for model recommendations and system paths.
