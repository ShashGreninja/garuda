# Setup

## Install with Garuda on Linux

The Garuda bundle installs the wallet and its service on x86-64 Linux. It supports Ubuntu 22.04, Debian 12, Fedora 36 and newer releases of those distributions. Those distro versions only say which binaries run. The installed wallet also needs Landlock ABI 4, which first shipped in Linux 6.7 (check with `uname -r`). On WSL 2 the kernel comes from WSL, not from the distro, so switching distros doesn't change it. See the [Linux installer guide](installer/README.md#the-offline-bundle) for how to build the bundle and what it contains.

On the Garuda website, open **Try the demo** and copy the Linux install command. It downloads the bundle, checks its SHA-256 checksum, and starts the installer.

If you already have the bundle, replace `RELEASE` with the suffix in its filename and run:

```sh
tar xf garuda-RELEASE.tar && cd garuda-RELEASE && sudo ./garuda
```

Follow the installer prompts. When setup finishes, run `wallet` and follow the [first-run instructions](#6-first-run-in-the-wallet).

## macOS

The macOS installer bundle is coming soon.

## Build from source

Follow sections 1 to 3 before running the demo or setting up the service manually. The later sections cover first run, troubleshooting, and resetting the installation.

| Way | Root needed | What it's for |
|---|---|---|
| [The demo](#4-path-a-the-demo-no-root) | No | Trying it out. Everything runs as you, in a temporary folder that is deleted when the wallet closes. |
| [The service](#5-path-b-the-service) | Yes, once | Daily use. The policy engine runs as its own OS user under systemd, so your programs can't read its store, history or keystores. |

## 1. What you need

Linux with Landlock. `setgid` mode, which Garuda installs, needs Landlock ABI 4, first in kernel 6.7 (check with `uname -r`); on an older kernel it refuses to start the pipeline. `dev` mode runs on any kernel and warns you about what the sandbox is missing: ABI 1 to 3 can't limit network connections. WSL works on the Linux filesystem.

| Tool | What for | Required |
|---|---|---|
| Rust (`cargo`, with `rustfmt` and `clippy`) | Builds the engine and the wallet | Yes |
| Foundry (`cast`, `anvil`, `forge`) | Talks to the chain, runs the local test chain | Yes |
| A C compiler (`gcc`) | Rust links with it | Yes |
| uv | Installs the Python pipeline and Python 3.14 | For the AI part. Without it the wallet answers with its rule-based mock only. |
| Ollama | Runs a local model | Used by the default extractor. Install it if either role uses a local model. |
| `tesseract` | Read attached PDFs and images | Only for attachments other than `.txt`, `.md` and `.csv` |
| `acl` (`setfacl`) | Restricts the wallet binary to you | Only for the service in `setgid` mode |

### System packages

Fedora:

```sh
sudo dnf install -y gcc git curl acl tesseract
```

Debian or Ubuntu:

```sh
sudo apt install -y build-essential git curl acl tesseract-ocr
```

### Rust

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"
rustup component add rustfmt clippy
```

### Foundry

```sh
curl -L https://foundry.paradigm.xyz | bash
source ~/.bashrc          # or open a new terminal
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
uname -r
cargo --version && cast --version && anvil --version && forge --version
uv --version
ollama --version          # if you use local models
```

## 2. Get the code

```sh
git clone https://github.com/ShashGreninja/EthereumFoundation.git
cd EthereumFoundation
git switch MVP            # the branch with the wallet described here
```

Every command below runs from this folder unless it says otherwise.

## 3. Build

### The engine and the wallet

```sh
(cd policy-engine && cargo build --release)
```

The binaries are `policy-engine/target/release/policy-engine` and `policy-engine/target/release/wallet`.

### The pipeline

```sh
uv sync
```

This downloads Python 3.14 if you don't have it and creates `.venv/` (about 420 MB; the injection classifiers run on onnxruntime, with no PyTorch). The wallet runs `.venv/bin/python` from this checkout (dev mode).

Three downloads are needed once, for attachments, pasted text and web pages:

```sh
uv run python -m pipeline.injection.download      # the document injection model, about 680 MB
uv run python -m pipeline.injection.web_download  # the web and paste model
uv run playwright install chromium                # the browser for reading web pages
```

Without the document model the pipeline blocks every attached document, and without the web model it blocks every web page and pasted text (both fail closed). Both models are private, so the downloads ask for a Hugging Face token. The document model goes in `pipeline/injection/models/` and Chromium in `~/.cache/ms-playwright/`.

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

What it does:

1. Builds the binaries and runs `uv sync`.
2. Starts anvil on `127.0.0.1:8545`. Stop anything else on that port first.
3. Makes a new keystore. You choose its password; you type it on the card to approve each payment.
4. Asks you to choose the policy password (at least 4 characters). It guards caps and settings.
5. Starts the daemon on a private socket, seeds the wallet `savings` with 100 test ETH, the payees rahul, anshika, parth and kabir, some tags and a payment history.
6. Prints a checklist of things to try, and opens the wallet when you press Enter.

The first time the wallet opens it asks which models to use (see [section 6](#6-first-run-in-the-wallet)).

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

The script asks whether to install optional zkAPI support (default: No). If selected, it builds only `zkapi-clientd` from commit `32b97d19c6ceb2c2c1b5ef99a9ecac2266467255` (v0.1.6) and installs it under `~/.local/bin`. This requires Go and Git. It does not configure or start zkAPI. The default No skips the zkAPI checkout and build.

The setup then:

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
add wallet savings ~/.foundry/keystores/savings
```

It asks for the policy password, then the keystore password, and copies the keystore to the engine still encrypted. Keep your own copy as a backup.

### After pulling changes

| What changed | Run |
|---|---|
| Rust code | `(cd policy-engine && cargo build --release)`, then `sudo policy-engine/scripts/setup-engine-user.sh` |
| Pipeline code, `dev` mode | `uv sync` (the wallet runs this checkout directly) |
| Pipeline code, `setgid` mode | `sudo policy-engine/scripts/setup-engine-user.sh` (reinstalls `/opt/ef-pipeline`) |

## 6. First run in the wallet

The first time `wallet` starts, it walks you through:

1. **Models.** Open Preferences with F6. The planner (P-LLM) defaults to OpenRouter with `meta-llama/llama-3.3-70b-instruct`, and the extractor (Q-LLM) defaults to Ollama with `qwen2.5:7b-instruct` for reading files and pages locally. Enter your OpenRouter key in the planner's API key row to save and use these choices. If `OPENROUTER_API_KEY` is already set, press Enter on the Planner Provider row to save the choices. You can change either provider. The wallet saves model choices in `~/.config/wallet/models.json` and a key entered in Preferences in `~/.config/wallet/openrouter.key` (both mode `0600`).
2. **Onboarding.** Your wallets, payees, caps and network.

Later, F6 opens Preferences and `/onboard` reruns onboarding. In `dev` mode type `/allow reads` once so questions like "how much did I spend" work. `/help` lists everything.

## 7. Where things live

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
| Flow trace (only with `FLOWTRACE=1`, `dev` mode) | `~/.local/state/ethereum-wallet/flowtrace/run-*.jsonl` and `.html` | same |
| Model settings and API keys | `~/.config/wallet/models.json`; keys in `~/.config/wallet/<provider>.key` | same |
| Store of `policy-engine password set` / `access-mode` run without `--store` | `~/.config/policy-engine/` | not used: the service's store is under `/var/lib/policy-engine` |
| History exports (`export history`) | `~/wallet-exports/history-*.csv` / `.json` | same |

## 8. When something goes wrong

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
| You don't understand what the wallet did with a message | Nothing shows what each part sent the next | Trace the run: [section 10](#10-trace-a-run-see-what-each-part-sends) |

## 9. Start over with a clean slate

Pick the smallest level that fixes your problem. Each level lists exactly what it deletes.

> **Back up your keystores first.** If you deleted your own copy after `add wallet`, the engine's copy in `/var/lib/policy-engine/.foundry/keystores/` is the only one. Deleting it loses those funds for good.
>
> ```sh
> sudo cp -a /var/lib/policy-engine/.foundry/keystores ~/pe-keystores-backup
> sudo chown -R "$USER": ~/pe-keystores-backup
> ```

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

If the service is installed, run `sudo policy-engine/scripts/setup-engine-user.sh` afterwards so it picks up the new binaries.

### Level 3: the engine's data (keeps the install)

Deletes the store, the pepper, the policy password, payees, caps, settings, RPCs and the history. Keeps the service, the user and the keystores.

```sh
sudo systemctl stop policy-engine
sudo rm -rf /var/lib/policy-engine/.config/policy-engine /var/lib/policy-engine/.local
sudo policy-engine/scripts/setup-engine-user.sh       # recreates the folders, asks for a new policy password, starts the service
```

The keystores are still in the engine's home, but the new store doesn't know them. Add each one again with `add wallet <name> <file>`, from your backup. Under a name that the old store used, the engine renames the old copy to `<name>.orphan-<time>` and keeps it.

On a Mac installed with Garuda, the engine's home is `/var/db/policy-engine` and launchd runs it:

```sh
sudo cp -a /var/db/policy-engine/.foundry/keystores ~/pe-keystores-backup && sudo chown -R "$USER": ~/pe-keystores-backup
sudo launchctl bootout system/org.ethereumfoundation.policy-engine
sudo rm -rf /var/db/policy-engine/.config/policy-engine /var/db/policy-engine/.local
./garuda --manifest <your manifest>   # Garuda again (it asks for sudo): recreates the folders, asks for a new policy password, starts the engine
```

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

Check that nothing is left:

```sh
systemctl status policy-engine              # could not be found
getent passwd policy-engine                 # nothing
getent group pe-clients pe-submit           # nothing
ls /usr/local/bin/{policy-engine,wallet,pe} /var/lib/policy-engine /opt/ef-pipeline /etc/policy-engine 2>&1
```

Then start again from [section 3](#3-build).

### Level 5: a fresh checkout

When the checkout itself is in a bad state. First see what would go, then delete it:

```sh
git status
git clean -xdn                   # dry run: lists every untracked and ignored file
git clean -xdf                   # deletes them, including .venv, target/ and the classifier
git reset --hard origin/MVP      # drops local commits and changes on this branch
```

Both `git clean -xdf` and `git reset --hard` permanently delete work, so read the dry run first. If in doubt, clone again into a new folder (section 2) and delete the old one once you've copied what you need.

## 10. Trace a run: see what each part sends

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

Put `watch(...)` lines in a file under `pipeline/devtools/flowtrace/hooks/`. All of these do nothing while `FLOWTRACE` is off. `uv run pytest pipeline/tests/devtools` fails if a hooked function was moved or renamed, so fix the hook in the same change. The full guide is `docs/pipeline/new/FLOWTRACE.md`.

### If it doesn't work

| Symptom | Fix |
|---|---|
| No `Flowtrace is on:` line | `FLOWTRACE` wasn't set for the wallet, or the wallet runs in `setgid` mode. Use `--mode dev` |
| `No runs in ...` from the viewer | You haven't run the wallet with `FLOWTRACE=1` yet, or it used another `XDG_STATE_HOME` |
| The trace has wallet and engine events but no pipeline stages | The pipeline child isn't running (the mock answers). Fix that first: see section 8 |
| `flowtrace: cannot hook ...` in `pipeline.log` | A hooked function was moved. Update the hook in `pipeline/devtools/flowtrace/hooks/` |
