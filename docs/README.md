# Garuda

[Quick demo](#try-it) · [Installation](#install) · [Resource usage](#resource-usage) · [Troubleshooting](#10-when-something-goes-wrong) · [Tests](#tests)

[Components](components.md) · [Architecture diagram](../diagram/5709_architecture.svg) · [Failure analysis](failure_analysis.md) · [Test results](../tests/results.md)

Unlisted demo video link : https://youtu.be/fI3EflxqhDE

An AI-assisted wallet for Ethereum testnets. Ask for a payment in the terminal wallet or Chrome side panel, or send a proposal from an external agent through the MCP harness. The harness uses the terminal wallet for pairing and approval. The local policy engine checks the payment against your spending rules, builds the approval card, and signs a one-off payment after you enter the keystore password or confirm on a Ledger.

It runs on Sepolia, Ephemery, Hoodi, and a local Anvil chain.

## How it works

```
 you ──▶ wallet (TUI) ──▶ /commands: the wallet's parser
             │
             ├──stdin/stdout──▶ pipeline (Python, sandboxed child)
             │                    P-LLM plans · Q-LLM reads files and pages
             │                    interpreter runs the plan · release gate checks it
             │
             └──engine.sock──▶ policy engine daemon (Rust + Cedar, own OS user)
                                  names → addresses · caps · approval card
                                  signs in its own process · sends with cast
```

| Part | What it does |
|---|---|
| `wallet` | The terminal front end. A command that starts with `/`, such as `/pay rahul 0.01`, runs in the wallet itself. Anything else you type goes to the pipeline. |
| The browser extension | The second front end: a Chrome side panel for the chat and a separate window for approvals. Its native host, `wallet-host`, starts the same sandboxed pipeline and talks to the engine for it. See [extension/README.md](../source/extension/README.md). |
| The pipeline | Follows the CaMeL design. The P-LLM plans from your words and never sees untrusted content. The Q-LLM reads attached files and web pages and returns typed values, but it cannot cause anything to happen. An interpreter runs the plan, and a release gate checks every request before it leaves. Each front end starts the pipeline as a sandboxed child process: Landlock on Linux, Seatbelt on macOS. It can write only to a private session folder. It can connect only to port 443, the local model's port, a remote model endpoint you run on this machine, and the Tor port while model calls go through Tor. It never sees the engine socket, a prompt or a password. |
| The policy engine | Runs as a daemon under its own OS user. It resolves names from your payer and payee lists, enforces per-payment and weekly caps (going over one needs the policy password), and asks you through the wallet. A keystore key is decrypted only inside its signing call and wiped when the call returns; a Ledger key never leaves the device. |

The model output is untrusted from start to finish, and the approval card never shows model text.

## Models

The pipeline uses two models. The Planner (P-LLM) works out what each message asks for. The Extractor (Q-LLM) reads attached files and web pages. You choose both in the wallet's Preferences card (F6).

For each model, set:

- Provider: `ollama` for a model on this machine, or `groq`, `openai`, `openrouter` or `custom` (any OpenAI-compatible URL) for a remote one.
- Model and API key: type them in the card. The key is saved to `~/.config/wallet/<provider>.key`, or read from the provider's env var.

The Extractor can use the Planner's settings or its own. A remote provider receives your prompts, with names and addresses masked first. The status line shows both models and turns red when one of them is remote. Until both models can run, Home shows a Getting started list that begins with the models. Only `/` commands work until then. After that, the wallet walks you through adding your wallets, payees, caps and network.

## Try it

You need Linux, Rust, [Foundry](https://getfoundry.sh) and [uv](https://docs.astral.sh/uv/). For local models you also need [Ollama](https://ollama.com).

From the submission checkout, run:

```sh
(cd source && bash policy-engine/scripts/demo.sh)
```

This runs everything as your own user, with no root. It builds the binaries, runs `uv sync` for the pipeline, starts anvil and the daemon in a temporary folder, seeds a wallet with 100 test ETH, a few payees and a payment history, and opens the wallet. If `uv` is missing, `/` commands still work. Follow the [local demo walkthrough](#4-path-a-the-demo-no-root) for model setup and the approval flow.

![Garuda terminal wallet on the demo chain, showing the first-run checklist and a savings wallet](../source/reference/images/wallet-home.png)

A payment stops at an approval card first, and the wallet reports the result once the engine has signed and sent it.

![Approval card for a 0.01 ETH transfer from savings to Rahul](../source/reference/images/wallet-approval.png)

![Terminal wallet reporting the sent payment and its transaction hash](../source/reference/images/wallet-anvil-result.png)

To send one real payment on Sepolia from a funded Foundry keystore:

```sh
(cd source && KEYSTORE=~/.foundry/keystores/<name> bash policy-engine/scripts/demo.sh sepolia)
```

[policy-engine/README.md](../source/policy-engine/README.md) covers the wallet's commands, the model and onboarding steps, and the demo in detail.

[Browser extension](../source/extension/README.md)

![Garuda extension side panel with the savings wallet, Anvil network, and quick actions](../source/reference/images/extension-side-panel.png)

## Install

- [Linux and WSL bundle](#install-with-garuda-on-linux)
- [macOS bundle and source installer](#install-with-garuda-on-macos)
- [Build from source](#build-from-source) and [run the non-root demo](#4-path-a-the-demo-no-root) or [install the service](#5-path-b-the-service)
- [First run](#7-first-run-in-the-wallet), [MCP setup](#8-connect-a-coding-agent-mcp), [troubleshooting](#10-when-something-goes-wrong), and [reset and uninstall](#11-start-over-with-a-clean-slate)

## Install with Garuda on Linux

The Garuda bundle installs the wallet and its service on x86-64 Linux. It supports Ubuntu 22.04 and 24.04, Debian 13, Fedora 44 and newer releases of those distributions. Those distro versions only say which binaries run. The installed wallet needs glibc 2.35 or later, a running systemd manager, and Landlock ABI 4, which first shipped in Linux 6.7 (check with `uname -r`). On WSL 2 the kernel comes from WSL, not from the distro, so switching distros doesn't change it. See the [Garuda installation guide](../source/reference/policy-engine/GARUDA-INSTALL.md) for how to build the bundle and what it contains.

Prebuilt Linux, WSL 2 and macOS bundles are in the project's [Google Drive folder](https://drive.google.com/drive/folders/1OUiukhj0dNJEmPnmirVoKvlBHhdFwNo3?usp=sharing). To download one without opening the folder in a browser, take the file's Drive ID from its share link and run:

```sh
curl -L "https://drive.usercontent.google.com/download?id=<FILE_ID>&export=download&confirm=t" -o garuda-bundle.tar
```

Download the [macOS arm64 Maximum archive](https://drive.google.com/file/d/1deg908jAhdHg6whAUHECcLFD2qAiXa8g/view) from Drive or run:

```sh
curl -fL "https://drive.usercontent.google.com/download?id=1deg908jAhdHg6whAUHECcLFD2qAiXa8g&export=download&confirm=t" -o garuda-20261205-6890ee53-darwin-arm64-maximum.tar
```

Unpack the archive and run `sudo ./garuda` from inside the folder.

On the Garuda website, open **Get Garuda** and copy the Linux install command. It downloads the bundle, checks its SHA-256 checksum, and starts the installer.

If you already have the bundle, replace `RELEASE` with the suffix in its filename and run:

```sh
tar xf garuda-RELEASE.tar && cd garuda-RELEASE && sudo ./garuda
```

Follow the installer prompts. When setup finishes, run `wallet` and follow the [first-run instructions](#7-first-run-in-the-wallet).

## Install with Garuda on macOS

From a clone on macOS with Xcode Command Line Tools, Git, Go, Rust, and `uv`, run this from the checkout root to build and install Garuda:

```sh
(cd source && installer-mac/install.sh)
```

It downloads the pinned classifiers, builds and verifies the bundle, and starts `sudo ./garuda`. Pass `--build-only` to save the archive and its `.sha256` checksum in `installer-mac/dist/` without installing.

All three macOS setup paths ([setup-mac.md](../source/reference/setup-mac.md) and [section 6](#6-macos)):

| Way | What you need | What to run |
|---|---|---|
| Installer script (`installer-mac/install.sh`) | A clone on macOS with Xcode Command Line Tools, Git, Go, Rust, and `uv` | `installer-mac/install.sh` (or `--build-only` to build the bundle without installing) |
| Finished bundle | A `garuda-RELEASE.tar` archive for `arm64` or `amd64`, and an administrator account | `tar xf garuda-RELEASE.tar && cd garuda-RELEASE && sudo ./garuda` |
| Build from scratch (dev run) | Same build tools as above | [Sections 1 to 3](#1-what-you-need), then the three terminals in [section 6](#6-macos) |

After Garuda finishes, open a new terminal and run `garuda`.

## Build from source

Follow sections 1 to 3 before running the demo or setting up the service manually. The later sections cover first run, troubleshooting, and resetting the installation.

| Way | Root needed | What it's for |
|---|---|---|
| [The demo](#4-path-a-the-demo-no-root) | No | Trying it out. Everything runs as you, in a temporary folder that is deleted when the wallet closes. |
| [The service](#5-path-b-the-service) | Yes, once | Daily use. The policy engine runs as its own OS user under systemd, so your programs can't read its store, history or keystores. |
| [macOS](#6-macos) | No for the dev run, yes once for Garuda | Build from scratch for a dev run, or install the setgid launchd setup with `installer-mac/install.sh` or a finished bundle. |

## 1. What you need

Linux with Landlock. `setgid` mode, which Garuda installs, needs Landlock ABI 4, first in kernel 6.7 (check with `uname -r`); on an older kernel it refuses to start the pipeline. `dev` mode runs on any kernel and warns you about what the sandbox is missing: ABI 1 to 3 can't limit network connections. macOS needs Seatbelt, which it calls through `sandbox_init`; every supported macOS version has it. WSL works on the Linux filesystem.

| Tool | What for | Linux | macOS |
|---|---|---|---|
| Rust (`cargo`, with `rustfmt` and `clippy`) | Builds the engine and the wallet | Yes | Yes |
| Foundry (`cast`, `anvil`, `forge`) | Talks to the chain, runs the local test chain | Yes | Yes |
| A C compiler | Rust links with it | `gcc` | `xcode-select --install` |
| uv | Installs the Python pipeline and Python 3.14 | For the AI part. Without it the wallet answers with its rule-based mock only. | Same |
| Ollama | Runs a local model | Used by the default extractor. Install it if either role uses a local model. | Same |
| `tesseract` | Read attached PDFs and images | Only for attachments other than `.txt`, `.md` and `.csv` | `brew install tesseract`; same attachments only |
| `acl` (`setfacl`) | Restricts the wallet binary to you | Only for the service in `setgid` mode | Not needed: Garuda uses `chmod +a` |

### System packages

Fedora:

```sh
sudo dnf install -y gcc git curl acl tesseract
```

Debian or Ubuntu:

```sh
sudo apt install -y build-essential git curl acl tesseract-ocr
```

macOS:

```sh
xcode-select --install
brew install tesseract        # install Homebrew from brew.sh first if you don't have it
```

`curl` and `git` come with the Command Line Tools.

The Rust, Foundry, uv and Ollama installers below are the same on both systems.

### Rust

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"
rustup component add rustfmt clippy
```

### Foundry

```sh
curl -L https://foundry.paradigm.xyz | bash
source ~/.bashrc          # macOS: source ~/.zshrc; or open a new terminal
foundryup
```

### uv

```sh
curl -LsSf https://astral.sh/uv/install.sh | sh
```

### Ollama (for local models)

Install it from [ollama.com](https://ollama.com), then pull the default model and check that it answers:

```sh
ollama pull qwen2.5:7b-instruct
curl -s http://127.0.0.1:11434/api/tags | head -c 200; echo
```

The wallet only talks to Ollama on this machine (`127.0.0.1` or `localhost`).

### Check

```sh
uname -r                  # Linux: the kernel
sw_vers                   # macOS: the version
cargo --version && cast --version && anvil --version && forge --version
uv --version
ollama --version          # if you use local models
```

## 2. Get the code

```sh
git clone --branch MVP-real-real https://github.com/ShashGreninja/EthereumFoundation.git
cd EthereumFoundation/source
```

If you already have the submission checkout, enter its `source/` directory. Run the remaining source commands from `source/` unless a section says otherwise. On WSL, keep the checkout on the Linux filesystem for Unix sockets.

## 3. Build

### The engine and the wallet

```sh
(cd policy-engine && cargo build --release)
```

The binaries are `policy-engine/target/release/policy-engine` and `policy-engine/target/release/wallet`.

### The pipeline

```sh
uv sync --locked
```

This downloads Python 3.14 if you don't have it and creates `.venv/` (about 420 MB; the injection classifiers run on onnxruntime, with no PyTorch). The wallet runs `.venv/bin/python` from this checkout (dev mode). On macOS the pipeline runs in a Seatbelt sandbox, so there is nothing else to install for it.

Three downloads are needed once, for attachments, pasted text and web pages:

```sh
uv run python -m pipeline.injection.download      # the document injection model, about 680 MB
uv run python -m pipeline.injection.web_download  # the web and paste model
uv run playwright install chromium                # the browser for reading web pages
```

Without the document model the pipeline blocks every attached document, and without the web model it blocks every web page and pasted text (both fail closed). Both pinned classifiers are available from public Hugging Face repositories and download without a token. The document model goes in `pipeline/injection/models/` and Chromium in `~/.cache/ms-playwright/`.

### Check

```sh
cd policy-engine && cargo test --workspace && cd ..   # needs anvil and forge on PATH
cargo test --manifest-path policy-engine/bridge/Cargo.toml   # the extension's host, a separate workspace
uv sync --extra cpu --extra webdata                   # the full suite also collects training/ tests (PyTorch)
uv run pytest                                         # offline, fake models
```

## 4. Path A: the demo (no root)

```sh
policy-engine/scripts/demo.sh
```

The demo script runs on Linux. On macOS, use the dev run in [section 6](#6-macos).

What it does:

1. Builds the binaries and runs `uv sync`.
2. Starts anvil on `127.0.0.1:8545`. Stop anything else on that port first.
3. Makes a new keystore. You choose its password; you type it on the card to approve each payment.
4. Asks you to choose the policy password (at least 4 characters). It guards caps and settings.
5. Starts the daemon on a private socket, seeds the wallet `savings` with 100 test ETH, the payees rahul, anshika, parth and kabir, some tags and a payment history.
6. Prints a checklist of things to try, and opens the wallet when you press Enter.

The first time the wallet opens it asks which models to use (see [section 7](#7-first-run-in-the-wallet)).

Everything lives in a folder under `/tmp` (`wallet-demo.XXXXXX`) that is deleted when you quit. `KEEP=1 policy-engine/scripts/demo.sh` keeps it, and the daemon's log is `daemon.log` inside it. The model settings are the one thing that outlives the demo: they are saved in `~/.config/wallet/models.json`.

To send one real payment on Sepolia (or `ephemery`, `hoodi`) from a funded keystore:

```sh
KEYSTORE=~/.foundry/keystores/<name> policy-engine/scripts/demo.sh sepolia
```

Test ETH: see the faucets in the [eth-clients/sepolia README](https://github.com/eth-clients/sepolia).

## 5. Path B: the service

### Pick a mode

| Mode | Who can reach the engine | Where the pipeline runs from | Use it when |
|---|---|---|---|
| `dev` | You and anything you run (your login joins `pe-clients`). Reads wait for `/allow reads`. | This checkout's `.venv` | You work on the code |
| `setgid` | Only the `wallet` binary, which only you may run | A root-owned copy in `/opt/ef-pipeline` | You want the stronger separation |

### Install

Build first (section 3), then:

```sh
sudo policy-engine/scripts/setup-engine-user.sh --mode dev
```

If `cast` isn't in `~/.foundry/bin`, pass its path last: `sudo policy-engine/scripts/setup-engine-user.sh --mode dev "$(command -v cast)"`.

The script asks whether to install optional zkAPI support (default: No). If selected, it builds the zkAPI client and wallet daemon from the pinned source bundled under `source/vendor/zkapi/`. This requires the build tools listed in the [installer docs](../source/installer/README.md). It does not configure or start zkAPI. The default No skips the zkAPI checkout and build.

The setup script:

1. Creates the `policy-engine` user and the `pe-clients` group.
2. Creates `/var/lib/policy-engine` (the engine's home: store, history, keystores), readable only by that user.
3. Copies `cast`, `policy-engine` and `wallet` into `/usr/local/bin` and installs `/etc/systemd/system/policy-engine.service`.
4. Creates an empty `/etc/policy-engine/env`.
5. Asks you to choose the policy password, unless one is already set.
6. Sets the access mode (in `setgid` mode it also installs the pipeline under `/opt/ef-pipeline`, which needs `uv` and network access and takes a while).
7. Starts the service.

It is safe to run again. It only creates what is missing and replaces the binaries and the unit. Without `--mode` it keeps the mode you installed last.

### Log out and back in

The group change applies only to new sessions. In `dev` mode log out and back in. In `setgid` mode log out of every session, or reboot, because older sessions still hold the group.

Check:

```sh
id -nG                                 # dev: includes pe-clients. setgid: doesn't
systemctl status policy-engine         # active (running)
ls -l /run/policy-engine/engine.sock
```

### Network and RPC

The service starts on Sepolia with a public RPC. To change that, edit `/etc/policy-engine/env`:

```sh
sudo tee /etc/policy-engine/env >/dev/null <<'EOF'
POLICY_NETWORK=sepolia
POLICY_RPC_URL=https://your-rpc.example/your-key
EOF
sudo systemctl restart policy-engine
```

`POLICY_NETWORK` is one of `sepolia`, `ephemery`, `hoodi` or `anvil`. A network you pick later in the wallet (`/network hoodi`) wins over this file, including after a restart. Never commit an RPC URL that holds an API key.

### Add a wallet

Make a keystore if you don't have one. Never pass `--private-key`:

```sh
cast wallet new savings      # or: cast wallet import savings --interactive
```

Then open the wallet:

```sh
wallet
```

```text
/add wallet savings ~/.foundry/keystores/savings
```

It asks for the policy password, then the keystore password, and copies the keystore to the engine still encrypted. Keep your own copy as a backup.

### After pulling changes

| What changed | Run |
|---|---|
| Rust code | `(cd policy-engine && cargo build --release)`, then `sudo policy-engine/scripts/setup-engine-user.sh` |
| Pipeline code, `dev` mode | `uv sync` (the wallet runs this checkout directly) |
| Pipeline code, `setgid` mode | `sudo policy-engine/scripts/setup-engine-user.sh` (reinstalls `/opt/ef-pipeline`) |

## 6. macOS

The wallet, the engine and `wallet-host` build and run on macOS. The pipeline's sandbox is Seatbelt instead of Landlock, the daemon runs from a LaunchDaemon instead of systemd, and the engine's account is made with `dscl`. Apple Silicon and Intel Macs both work. Apple Silicon supports Regular, Enhanced (Tor), and Maximum (zkAPI over Tor, when Seatbelt works and the bundle includes zkAPI); Intel Macs support Regular and Enhanced.

### Garuda for macOS

`installer-mac/` is the macOS installer ([installer-mac/README.md](../source/installer-mac/README.md)). It reads the Mac, suggests an installation map you can change, asks which privacy level you want, and installs the same setgid setup as the Linux service:

| Linux | macOS |
|---|---|
| `policy-engine` user, `pe-clients` group | `_policyengine` user and group, `pe-clients`, made with `dscl` |
| `/var/lib/policy-engine` | `/var/db/policy-engine` |
| systemd unit | LaunchDaemon `org.ethereumfoundation.policy-engine` |
| `/run/policy-engine/engine.sock` | `/usr/local/var/policy-engine/engine.sock` |
| `setfacl` on `wallet` | `chmod +a` on `wallet` and `wallet-host` |
| Native host under `~/.config/<browser>/NativeMessagingHosts` | `/Library/Google/Chrome/NativeMessagingHosts/com.ef.wallet.json` and `~/Library/Application Support/<browser>/NativeMessagingHosts` |

There are three ways to set up macOS (the full bundle and custom-asset walkthrough is in [setup-mac.md](../source/reference/setup-mac.md)):

1. Build and install from a clone with `installer-mac/install.sh`. On a Mac of the target architecture with Xcode Command Line Tools, Git, Go, Rust, and `uv`, run from `source/`:

   ```sh
   installer-mac/install.sh                # downloads classifiers, builds the bundle, verifies SHA-256, runs sudo ./garuda
   installer-mac/install.sh --build-only   # saves the verified archive and .sha256 in installer-mac/dist/ without sudo
   ```

   Set `GARUDA_BUNDLE_DIST` to write the build output to another directory. To supply your own release archives or a local zkAPI checkout on Apple Silicon, use `installer-mac/build-bundle.sh` as shown in [setup-mac.md](../source/reference/setup-mac.md#build-with-custom-assets). To dry-run the installer screens without changing the machine, run:

   ```sh
   cd installer-mac && go build -o garuda . && ./garuda --demo
   ```

2. Install from a finished bundle (no Git checkout, Homebrew, Go, Rust, `uv`, or Hugging Face token needed). Unpack the `garuda-RELEASE.tar` archive for your Mac (`arm64` or `amd64`), open Terminal in the folder holding `garuda` and `manifest.json`, and run:

   ```sh
   tar xf garuda-RELEASE.tar && cd garuda-RELEASE && sudo ./garuda
   ```

   Run it from the administrator account that will use the wallet. When setup finishes, open a new terminal and run `garuda`.

3. Build from scratch (the checkout dev run below) after following [sections 1 to 3](#1-what-you-need).

### A dev run from the checkout

This is the demo's layout on macOS: everything runs as you, the engine included. Use it on testnets, to try the wallet, not for daily use.

Build first ([section 3](#3-build)). In one terminal, run anvil:

```sh
anvil
```

In a second, make a keystore, set the policy password and start the daemon:

```sh
mkdir -p ~/ef-demo
cast wallet new savings                  # choose a password; you'll type it to approve payments
policy-engine/target/release/policy-engine --store ~/ef-demo/store.json password set
policy-engine/target/release/policy-engine --store ~/ef-demo/store.json \
  --db ~/ef-demo/history.db daemon --socket ~/ef-demo/engine.sock --network anvil
```

And the wallet in a third:

```sh
policy-engine/target/release/wallet --socket ~/ef-demo/engine.sock --pipeline "$PWD"
```

With more than one wallet in the engine, start it with `--payer <name>`.

The first run asks which models to use (F6), then walks you through onboarding: add the `savings` keystore, a payee and a cap. You can also type `add wallet savings ~/.foundry/keystores/savings` as in [section 5](#5-path-b-the-service). In dev mode type `/allow reads` once so questions about spending work.

Everything lives in `~/ef-demo`, so `rm -rf ~/ef-demo` starts the dev run over. The model settings are the one thing outside it, in `~/.config/wallet/models.json`.

### On an installed Mac

The installed wallet is at `/usr/local/bin/wallet` and finds the daemon on its own; `garuda` opens it. The LaunchDaemon fixes the network at `sepolia`; pick another with `/network` in the wallet, and add an RPC with `rpc add sepolia <name> <url>`. There is no `/etc/policy-engine/env` as on Linux.

```sh
sudo launchctl print system/org.ethereumfoundation.policy-engine   # state
sudo launchctl kickstart -k system/org.ethereumfoundation.policy-engine   # restart
sudo tail -50 /var/db/policy-engine/daemon.log                     # the daemon's log
```

`sudo garuda uninstall` removes the service, the binaries, `/opt/garuda`, `/opt/ef-pipeline`, Tor and the native-host registrations. It keeps the engine's home, its account and your wallet settings. [Section 11](#11-start-over-with-a-clean-slate) covers the rest.

## 7. First run in the wallet

The first time `wallet` starts, it walks you through:

1. **Models.** Open Preferences with F6. The planner (P-LLM) defaults to OpenRouter with `meta-llama/llama-3.3-70b-instruct`, and the extractor (Q-LLM) defaults to Ollama with `qwen2.5:7b-instruct` for reading files and pages locally. Enter your OpenRouter key in the planner's API key row to save and use these choices. If `OPENROUTER_API_KEY` is already set, press Enter on the Planner Provider row to save the choices. You can change either provider. The wallet saves model choices in `~/.config/wallet/models.json` and a key entered in Preferences in `~/.config/wallet/openrouter.key` (both mode `0600`).
2. **Onboarding.** Your wallets, payees, caps and network.

Later, F6 opens Preferences and `/onboard` reruns onboarding. In `dev` mode, type `/allow reads` once to enable spending questions. Type `/help` for the command list.

On an installed Mac, Garuda writes `~/.config/wallet/models.json` for you, so the first run only asks for the API key if the planner is remote.

## 8. Connect a coding agent (MCP)

Optional. Your own agent (Claude Code, Codex, Antigravity, Gemini CLI, any MCP client) can write the request instead of the wallet's planner and send it to the running wallet. The wallet checks it against your words and asks one question about the whole plan, then the engine shows its approval card, and you type your keystore password there. The agent gets back what happened, never a balance or an address. The full guide is [AGENT-CONNECT](../source/reference/pipeline/new/AGENT-CONNECT.md).

### What you do yourself

1. Let Garuda connect it. The Linux installer offers agent setup after the policy password: pick the clients you use and it registers the `ef-wallet` MCP server through `/usr/local/bin/wallet-mcp`, installs the bundled `garuda` skill, and passes your wallet name as `PIPELINE_MCP_WALLETS`.

2. Keep `wallet --agent` open in a terminal for the approvals. The server can also open the wallet itself when a desktop terminal is available.

3. Skipped the setup during install, or adding another agent later? See [Adding an agent after the install](#adding-an-agent-after-the-install).

4. With no install, register the server by hand. The CLI example is Claude Code; the other clients use the same command and environment in their own config:

   ```sh
   claude mcp add --scope user -e PIPELINE_MCP_WALLETS=savings ef-wallet -- /usr/local/bin/wallet-mcp
   ```

   From a checkout, run the server with `uv run --directory <repo> python -I -m pipeline.mcp` and the same environment, and start the wallet with `--agent`. The server and the wallet use the same default socket, or set `PIPELINE_AGENT_SOCKET` on both.

5. Ask in your own words: "send 0.01 eth to rahul for rent using the ef-wallet tools". The first request from an agent asks you to allow it, showing its name, the connecting process and a key fingerprint. Then answer the plan's one approval and type your keystore password on the payment card.

### Adding an agent after the install

If you skipped the agent step during setup, or want to connect another client later, run the helper as the wallet owner. Give it the client and the wallet the agent should use:

```sh
/opt/ef-pipeline/venv/bin/python -I /opt/ef-pipeline/app/installer/connect-agent.py claude --wallet savings
```

Replace `claude` with `codex`, `antigravity` or `gemini`. The helper backs up the client's settings, adds the `ef-wallet` server with `PIPELINE_MCP_WALLETS` set to your wallet, installs the `garuda` skill, and prints the files it changed plus the command to disconnect.

Restart the client, then check that it sees the server: `claude mcp list`, `codex mcp list`, `agy mcp list` or `gemini mcp list`.

### Change the wallet an agent uses

The wallet the agent may use is set in the MCP server's environment, as `PIPELINE_MCP_WALLETS`. To point an agent at a different wallet, disconnect it first and connect it again with the new name:

```sh
/opt/ef-pipeline/venv/bin/python -I /opt/ef-pipeline/app/installer/connect-agent.py claude --remove
/opt/ef-pipeline/venv/bin/python -I /opt/ef-pipeline/app/installer/connect-agent.py claude --wallet main
```

The helper reports a different `ef-wallet` configuration instead of overwriting it, which is why the remove comes first.

If you registered the server by hand, remove it and add it again with the new name:

```sh
claude mcp remove ef-wallet
claude mcp add --scope user -e PIPELINE_MCP_WALLETS=main ef-wallet -- /usr/local/bin/wallet-mcp
```

`PIPELINE_MCP_WALLETS` takes a comma-separated list, such as `savings,main`. With more than one name, the agent is shown both and names the payer in the request.

Restart the client after the change; the first request from the new setup asks you in the wallet to allow the agent. From a checkout, change the environment where you registered `uv run --directory <repo> python -I -m pipeline.mcp`.

### What an agent may ask for

It can pay, request a payment, set up or change a recurring payment, handle mandates, and read status, history, activity and rates. It cannot change payees or tags, the network, settings or the deposit.

It can't open a web link, read an attachment, or use an `if` condition or an `insight`/SQL question. It also can't use an address from earlier in your wallet chat: put the address in your message, or save it as a payee first.

It gets the outcome (`sent`, `partial`, `denied`, `cancelled`, `busy` or `error`) and one code per request, never a balance, history or other read result. Each agent process gets a new key when it starts, so restarting the agent asks you again, and closing the wallet forgets every agent. `/agent` lists and revokes them, `/agent off` and `/agent on` pause them, and `/agent log` shows what they sent.

On macOS, Garuda offers the same coding-client setup during installation (`claude`, `codex`, `antigravity`, and `gemini`), or you can run `/opt/ef-pipeline/venv/bin/python -I /opt/ef-pipeline/app/installer/connect-agent.py claude --wallet=savings --install-client` afterwards and run `garuda --agent`. In a dev run from the checkout, start the wallet with `--agent` yourself and register `uv run --directory <repo> python -I -m pipeline.mcp` as above.

## 9. Where things live

| What | Demo | Service |
|---|---|---|
| Store: payers, payees, caps, policy password hash, network, RPCs | `/tmp/wallet-demo.*/engine/store.json` | `/var/lib/policy-engine/.config/policy-engine/store.json` |
| Pepper (part of the password hash; keep it with the store) | next to the store | `/var/lib/policy-engine/.config/policy-engine/pepper` |
| History database | `/tmp/wallet-demo.*/engine/history.db` | `/var/lib/policy-engine/.local/state/policy-engine/policy-engine.db` |
| Keystores the engine signs with | your own file (the demo passes its path) | `/var/lib/policy-engine/.foundry/keystores/` |
| Socket | `/tmp/wallet-demo.*/engine.sock` | `/run/policy-engine/engine.sock` |
| Daemon log | `/tmp/wallet-demo.*/daemon.log` (with `KEEP=1`) | `journalctl -u policy-engine` |
| Service settings | none | `/etc/policy-engine/env`, `/etc/systemd/system/policy-engine.service` |
| Binaries | `policy-engine/target/release/` | `/usr/local/bin/{policy-engine,wallet,cast}` |
| Pipeline | this checkout's `.venv` | `.venv` (`dev`) or `/opt/ef-pipeline` (`setgid`) |
| Pipeline log | `pipeline.log` in the wallet's session folder `/tmp/wallet-<pid>-*`, removed when the wallet exits | same |
| Agent socket (`wallet --agent`) | the path in `PIPELINE_AGENT_SOCKET`; the socket is off without `--agent` | the path in `PIPELINE_AGENT_SOCKET`, or `$XDG_RUNTIME_DIR/ef-wallet/agent.sock` |
| Flow trace (only with `FLOWTRACE=1`, `dev` mode) | `~/.local/state/ethereum-wallet/flowtrace/run-*.jsonl` and `.html` | same |
| Model settings and API keys | `~/.config/wallet/models.json`; keys in `~/.config/wallet/<provider>.key` | same |
| Store of `policy-engine password set` / `access-mode` run without `--store` | `~/.config/policy-engine/` | not used: the service's store is under `/var/lib/policy-engine` |
| History exports (`export history`) | `~/wallet-exports/history-*.csv` / `.json` | same |

### On macOS

| What | Garuda install | Dev run |
|---|---|---|
| Store | `/var/db/policy-engine/.config/policy-engine/store.json` | `~/ef-demo/store.json` |
| Pepper | next to the store | next to the store |
| History database | `/var/db/policy-engine/.local/state/policy-engine/policy-engine.db` | `~/ef-demo/history.db` |
| Keystores the engine signs with | `/var/db/policy-engine/.foundry/keystores/` | `~/.foundry/keystores/` |
| Socket | `/usr/local/var/policy-engine/engine.sock` | `~/ef-demo/engine.sock` |
| Daemon log | `/var/db/policy-engine/daemon.log` | the terminal you started it in |
| Service settings | `/Library/LaunchDaemons/org.ethereumfoundation.policy-engine.plist` (and the Tor daemon's) | none |
| Binaries | `/usr/local/bin/{garuda,policy-engine,wallet,wallet-host,cast}` | `policy-engine/target/release/` |
| Pipeline | `/opt/ef-pipeline` | this checkout's `.venv` |
| Model settings and API keys | `~/.config/wallet/models.json` | same |
| Extension and native host | `/opt/garuda/chrome`; `/Library/Google/Chrome/NativeMessagingHosts/com.ef.wallet.json` (and `~/Library/Application Support/<browser>/NativeMessagingHosts/com.ef.wallet.json`) | not installed |

The pipeline log, flow trace and history exports are where the table above says. The agent socket is the path you set in `PIPELINE_AGENT_SOCKET`.

## 10. When something goes wrong

| Symptom | Cause | Fix |
|---|---|---|
| `connecting to the policy engine at /run/policy-engine/engine.sock` | The service is down, or your session doesn't have `pe-clients` yet | `systemctl status policy-engine`; `journalctl -u policy-engine -n 50`; in `dev` mode, `id -nG` must list `pe-clients` (log out and in) |
| `Something already answers on 127.0.0.1:8545` (demo) | An old anvil is still running | `pkill anvil`, or find it with `ss -ltnp \| grep 8545` |
| `no .../.venv/bin/python: run uv sync` | The pipeline isn't installed | `uv sync` in the checkout |
| The wallet says the pipeline stopped, and the mock answers | The pipeline crashed or isn't installed | Read the `pipeline.log` it names; check `uv sync` worked |
| `I couldn't get an answer from a model` | The model backend isn't reachable | Open Preferences (F6 or `/prefs`) and check the provider, model and API key; for a local model, `ollama list` |
| Every attached document is blocked | The injection classifier isn't downloaded | `uv run python -m pipeline.injection.download` |
| Reading a web page fails | Chromium isn't installed, or the system lacks libraries it needs | `uv run playwright install chromium`; if it still can't start, `sudo .venv/bin/python -m playwright install-deps chromium` |
| Every web page or pasted text is blocked | The web and paste model isn't downloaded | `uv run python -m pipeline.injection.web_download` |
| `pipeline reads are off` | `dev` mode keeps reads closed until you open them | `/allow reads` in the wallet |
| The agent says `the wallet isn't listening for agents` | The wallet isn't running with `--agent`, or the two sides use different socket paths | Start the wallet with `--agent` or `--agent-socket PATH`, and give the server the same `PIPELINE_AGENT_SOCKET` |
| The agent says the socket's directory isn't private | The folder holding the socket has group or other permissions | `chmod 700` that folder |
| The agent gets `agents are paused in this wallet` | You ran `/agent off` | `/agent on` in the wallet |
| The agent's plan is refused with `E_PLAN_REJECTED` | It asked for something outside its list, or used a web link, an `if` or an `insight` question | Ask for that in the wallet instead |
| `Landlock ABI 3 has no network rules` or `Landlock is not enforced on this kernel` | `setgid` mode needs Landlock ABI 4 (kernel 6.7 or newer) | Use a newer kernel, or `--mode dev` |
| The wallet refuses to start the pipeline in `setgid` mode (ownership) | Something under `/opt/ef-pipeline` isn't root-owned | `sudo policy-engine/scripts/setup-engine-user.sh` |
| `missing .../target/release/...` from the setup script | Not built | `(cd policy-engine && cargo build --release)` |
| `cast not found at ...` from the setup script | `cast` isn't in `~/.foundry/bin` | Pass its path as the last argument |
| `stale` | More than 10 minutes between your message and the engine receiving it | Ask again |
| A provider is refused with a chain ID mismatch | The RPC URL is for another network | Fix `POLICY_RPC_URL` or `rpc add` with the right URL |
| Forgot the keystore password | Nobody can recover it | Use another keystore; the old one's funds are stuck |
| Forgot the policy password | It can't be reset in place | Reset the engine's data (level 3 below) |
| Odd Rust build errors after a pull | Stale build | `(cd policy-engine && cargo clean && cargo build --release)` |
| Odd Python errors after a pull | Stale environment | Reset the pipeline (level 2 below) |
| You don't understand what the wallet did with a message | Nothing shows what each part sent the next | Trace the run: [section 12](#12-trace-a-run-see-what-each-part-sends) |

### On macOS

| Symptom | Cause | Fix |
|---|---|---|
| `connecting to the policy engine at /usr/local/var/policy-engine/engine.sock` | The LaunchDaemon is down | `sudo launchctl print system/org.ethereumfoundation.policy-engine`; `sudo tail -50 /var/db/policy-engine/daemon.log`; `sudo launchctl kickstart -k system/org.ethereumfoundation.policy-engine` |
| The wallet refuses the pipeline and names Seatbelt | A managed Mac blocks `sandbox_init` | Garuda warns before it installs and quits by default. Use a Mac that allows it, or the dev run, which warns and runs without the sandbox |
| A build fails in `cc` or the linker | The Command Line Tools are missing | `xcode-select --install` |
| `garuda` says the built-in manifest is a demo | Ran `garuda` outside an unpacked bundle without a real manifest | Run `sudo ./garuda` from an unpacked bundle, or build and install with `installer-mac/install.sh` |
| Forgot the policy password | It can't be reset in place | Reset the engine's data (level 3 below) |

## 11. Start over with a clean slate

Pick the smallest level that fixes your problem. Each level lists exactly what it deletes.

> **Back up your keystores first.** If you deleted your own copy after `/add wallet`, the engine's copy in `/var/lib/policy-engine/.foundry/keystores/` is the only one. Deleting it loses those funds for good.
>
> ```sh
> sudo cp -a /var/lib/policy-engine/.foundry/keystores ~/pe-keystores-backup
> sudo chown -R "$USER": ~/pe-keystores-backup
> ```
>
> On macOS the engine's copy is in `/var/db/policy-engine/.foundry/keystores` (the level 3 commands below back it up).

### Level 1: model settings

Deletes your model choices and the API keys you saved in Preferences. A key in an env var such as `OPENROUTER_API_KEY` still applies. The next `wallet` start keeps the pipeline off until you pick models in Preferences (F6).

```sh
rm -f ~/.config/wallet/models.json ~/.config/wallet/*.key
```

To change models without deleting anything, open Preferences with F6 or `/prefs`.

### Level 2: the build and the pipeline

Deletes the Rust build, the Python environment and the downloaded models, then rebuilds.

```sh
pkill anvil; pkill -f 'daemon --socket /tmp/wallet-demo'   # leftover demo processes, if any
rm -rf /tmp/wallet-demo.*                                     # demo folders kept with KEEP=1
(cd policy-engine && cargo clean && cargo build --release)
rm -rf .venv pipeline/injection/models
uv sync
uv run python -m pipeline.injection.download
uv run python -m pipeline.injection.web_download
uv run playwright install chromium
```

If the service is installed, run `sudo policy-engine/scripts/setup-engine-user.sh` afterwards so it picks up the new binaries. On macOS, rerun `sudo ./garuda` from the bundle (or rerun `installer-mac/install.sh`) so it updates the binaries under `/usr/local/bin`. The first two lines are for the Linux demo; on macOS, stop the dev run's terminals and delete `~/ef-demo` instead.

### Level 3: the engine's data (keeps the install)

Deletes the store, the pepper, the policy password, payees, caps, settings, RPCs and the history. Keeps the service, the user and the keystores.

```sh
sudo systemctl stop policy-engine
sudo rm -rf /var/lib/policy-engine/.config/policy-engine /var/lib/policy-engine/.local
sudo policy-engine/scripts/setup-engine-user.sh       # recreates the folders, asks for a new policy password, starts the service
```

The keystores are still in the engine's home. Add each one to the new store from your backup with `/add wallet <name> <file>`. If you reuse a wallet name, the engine keeps the old copy as `<name>.orphan-<time>`.

On a Mac installed with Garuda, the engine's home is `/var/db/policy-engine` and launchd runs it:

```sh
sudo cp -a /var/db/policy-engine/.foundry/keystores ~/pe-keystores-backup && sudo chown -R "$USER": ~/pe-keystores-backup
sudo launchctl bootout system/org.ethereumfoundation.policy-engine
sudo rm -rf /var/db/policy-engine/.config/policy-engine /var/db/policy-engine/.local
sudo ./garuda                        # from the unpacked bundle (or installer-mac/install.sh): recreates the folders, asks for a new policy password, starts the engine
```

In the dev run, delete `~/ef-demo` and start the three terminals again.

### Level 4: uninstall everything

Removes the service, the engine user, its data, the installed binaries, the `setgid` pipeline and your wallet settings. Back up the keystores first (above). It also removes what older setups left behind: the `pe` wrapper, the sudo rule and the `pe-submit` group.

```sh
# The service
sudo systemctl disable --now policy-engine
sudo rm -f /etc/systemd/system/policy-engine.service
sudo systemctl daemon-reload

# Installed files
sudo rm -f /usr/local/bin/policy-engine /usr/local/bin/wallet /usr/local/bin/cast /usr/local/bin/pe
sudo rm -f /etc/sudoers.d/policy-engine
sudo rm -rf /etc/policy-engine /opt/ef-pipeline

# The engine's home: store, history, keystores (back them up first)
sudo rm -rf /var/lib/policy-engine

# The user and groups
sudo userdel policy-engine
for g in pe-clients pe-submit policy-engine; do getent group "$g" >/dev/null && sudo groupdel "$g"; done

# Your own settings and the command-line store
rm -rf ~/.config/wallet ~/.config/policy-engine ~/.local/state/policy-engine
```

`/usr/local/bin/cast` is the script's copy. Your own `cast` in `~/.foundry/bin` stays. Log out and back in so your session drops the groups.

On macOS, `sudo garuda uninstall` removes the service, the Tor daemon, the binaries, `/opt/garuda`, `/opt/ef-pipeline` and the native-host registrations, and keeps your data. Add these to remove everything:

```sh
sudo rm -rf /var/db/policy-engine /var/db/garuda-tor
sudo dscl . -delete /Users/_policyengine
sudo dscl . -delete /Groups/_policyengine
sudo dscl . -delete /Users/_garudator
sudo dscl . -delete /Groups/_garudator
sudo dscl . -delete /Groups/pe-clients
rm -rf ~/.config/wallet ~/.config/wallet-extension ~/.local/state/policy-engine
```

Check that nothing is left:

```sh
systemctl status policy-engine              # could not be found
getent passwd policy-engine                 # nothing
getent group pe-clients pe-submit           # nothing
ls /usr/local/bin/{policy-engine,wallet,pe} /var/lib/policy-engine /opt/ef-pipeline /etc/policy-engine 2>&1
```

On macOS:

```sh
sudo launchctl print system/org.ethereumfoundation.policy-engine   # nothing
sudo launchctl print system/org.ethereumfoundation.tor             # nothing
dscl . -list /Users | grep -E "policyengine|garudator"             # nothing
ls /usr/local/bin/garuda /var/db/policy-engine /opt/garuda /opt/ef-pipeline 2>&1
```

Then start again from [section 3](#3-build).

### Level 5: a fresh checkout

When the checkout itself is in a bad state. First see what would go, then delete it:

```sh
git status
git clean -xdn                   # dry run: lists every untracked and ignored file
git clean -xdf                   # deletes them, including .venv, target/ and the classifier
git reset --hard origin/MVP-real-real  # drops local commits and changes on this branch
```

Both `git clean -xdf` and `git reset --hard` permanently delete work, so read the dry run first. If in doubt, clone again into a new folder (section 2) and delete the old one once you've copied what you need.

## 12. Trace a run: see what each part sends

The flow trace records every message that crosses a boundary while you use the real wallet: wallet to pipeline, pipeline to its interpreter child, wallet to engine and back, the model prompts and replies, and what the wallet showed you. Use it when you want to know why the wallet answered the way it did. It is for developers and only works in `dev` mode. The `setgid` wallet ignores it.

### Turn it on

Start the wallet with `FLOWTRACE=1`. Use the wallet as usual.

```sh
FLOWTRACE=1 policy-engine/scripts/demo.sh
```

For the service in `dev` mode, set it on the `wallet` command instead:

```sh
FLOWTRACE=1 wallet
```

On macOS, the Garuda install is `setgid`, so trace the dev run instead:

```sh
FLOWTRACE=1 policy-engine/target/release/wallet --socket ~/ef-demo/engine.sock --pipeline "$PWD"
```

The wallet prints `Flowtrace is on:` and the file it writes. Nothing else changes, and nothing is traced when `FLOWTRACE` is not set.

### Read it

Run these in the checkout, in another terminal if you like:

```sh
uv run python -m pipeline.devtools.flowtrace --open     # HTML report of the latest run
uv run python -m pipeline.devtools.flowtrace --follow   # watch events live in the terminal
uv run python -m pipeline.devtools.flowtrace --term     # print the latest run in the terminal
uv run python -m pipeline.devtools.flowtrace list       # all runs
uv run python -m pipeline.devtools.flowtrace -n 2       # the run before the latest
```

`--open` writes `run-<time>.html` next to the trace and opens it in your browser. On WSL, open the file path it prints from Windows if no browser starts. The report has one section per message you typed. Each section lists the events in time order: what the wallet and the pipeline exchanged, the P-LLM's prompt, its script and its schemas, each interpreter line, the Q-LLM calls, the gate's final payloads, and every `engine.sock` message.

### What it keeps, and what it leaves out

| Item | In the trace |
|---|---|
| Addresses, amounts, document and web page text | Yes, in full |
| What you typed | Yes, but only after the pipeline's secret scan accepted it. A rejected message shows as rejected |
| Passwords (keystore and policy) | Never. A password answer to the engine is noted, not logged |
| API keys and anything named like a secret | Masked |
| Large base64 attachments | Cut short |

Files are in `~/.local/state/ethereum-wallet/flowtrace/`. The folder is `0700` and each file `0600`. They hold real data, so keep them on your machine and don't attach them to an issue. Delete old runs with `rm ~/.local/state/ethereum-wallet/flowtrace/run-*`.

### Log new code

When you add a function, intent, tool or reader, make sure it shows up in the trace. New intents and interpreter tools (`_tool_*` methods) are logged already. For anything else, add one line:

```python
from pipeline.devtools.flowtrace import trace, point, watch

@trace("gate", "Cap check")               # logs the arguments, the result, the time and any error
def cap_check(amount): ...

point("gate", "Chosen route", {"route": r})   # logs a value from inside a function

watch("pipeline.x.y:Class.method", "qllm")    # logs a function without editing it
```

Put `watch(...)` lines in a file under `pipeline/devtools/flowtrace/hooks/`. All of these do nothing while `FLOWTRACE` is off. `uv run pytest pipeline/tests/devtools` fails if a hooked function was moved or renamed, so fix the hook in the same change. The full guide is `reference/pipeline/new/FLOWTRACE.md`.

### If it doesn't work

| Symptom | Fix |
|---|---|
| No `Flowtrace is on:` line | `FLOWTRACE` wasn't set for the wallet, or the wallet runs in `setgid` mode. On Linux use `--mode dev`; on macOS use the dev run |
| `No runs in ...` from the viewer | You haven't run the wallet with `FLOWTRACE=1` yet, or it used another `XDG_STATE_HOME` |
| The trace has wallet and engine events but no pipeline stages | The pipeline child isn't running (the mock answers). Fix that first: see section 10 |
| `flowtrace: cannot hook ...` in `pipeline.log` | A hooked function was moved. Update the hook in `pipeline/devtools/flowtrace/hooks/` |

## Resource usage

The local demo uses Anvil on loopback port 8545. The pipeline environment has historically used about 420 MB of disk space. Allow extra space for Rust build output, the classifier weights, Chromium and OCR tools. The example 7B Ollama model occupied about 4.7 GB on disk in the test environment.

In four historical WSL invoice spot checks, summed application RSS peaked at 3,353–4,994 MiB and device GPU memory at 4,211–4,223 MiB. Summed RSS can count shared pages more than once. See the [resource samples and measurement method](../source/reference/OBSERVABILITY-TEST-REPORT-2026-12-04.md#cpu-ram-and-gpu-spot-checks).

## Tests

Run the [submission test profile](../tests/README.md) from the checkout root. For individual suites, run these commands from `source/`:

```sh
cd policy-engine && cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace && cd ..
cargo test --manifest-path policy-engine/bridge/Cargo.toml   # the extension's host, a separate Cargo workspace
(cd policy-engine/contracts && forge test)                    # the Solidity contracts
uv sync --extra cpu --extra webdata                           # the full suite also collects training/ tests
uv run pytest                                                 # pipeline, offline with fake models
node --test extension/tests/*.test.js                         # the extension's JavaScript
PIPELINE_LIVE_TESTS=1 uv run pytest pipeline/tests/live       # real models
```

[reference/TESTING.md](../source/reference/TESTING.md) explains the test types and their tags, what each suite needs, and the rules for adding tests.

See the [wallet test findings](../source/reference/WALLET-TEST-FINDINGS.md) for extension validation, live Anvil results, and observability checks.

## Layout

| Path | What |
|---|---|
| [`policy-engine/`](../source/policy-engine/README.md) | Cargo workspace: the engine and daemon, the socket messages, the `wallet` TUI, the Cedar policy, Solidity batch contracts and the setup scripts. `bridge/` holds `wallet-host`, the extension's native host, in a Cargo workspace of its own |
| [`extension/`](../source/extension/README.md) | The Chrome extension: the side panel and the approval window |
| [`pipeline/`](../source/pipeline/) | The CaMeL pipeline: planner, Q-LLM, interpreter, release gate, document readers, injection checks |
| [`schemas/`](../source/schemas/) | JSON Schemas internal to the pipeline |
| [`pipeline-outputs/`](../source/pipeline-outputs/) | Example requests the engine must accept (`valid/`) or reject (`invalid/`) |
| [`reference/`](../source/reference/) | The contracts between the parts, [FEATURES.md](../source/reference/FEATURES.md), and each component's architecture, decisions, issues and known limits |

The parts talk through three documented contracts: the request format ([PIPELINE-OUTPUT.md](../source/reference/PIPELINE-OUTPUT.md)), the engine socket ([ENGINE-SOCKET.md](../source/reference/ENGINE-SOCKET.md)) and the wallet ↔ pipeline protocol ([PIPELINE-STDIO.md](../source/reference/PIPELINE-STDIO.md)). What isn't protected yet is written down in each `INADEQUACIES.md`.
