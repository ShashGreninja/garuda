# Garuda

Garuda is the wallet's installer, a single Go binary that runs in the terminal. It reads the machine and proposes an installation map. You can change the map and pick a privacy level. Then Garuda installs what the manifest lists for that map.

**A real install comes from an offline bundle.** `build-bundle.sh` puts Garuda, its manifest and our files in one folder, plus a `.tar` of that folder. You can hand the `.tar` over without hosting anything (see below). The built-in manifest is a demo with placeholder URLs and checksums, so it runs only with `--demo`. Demo mode walks through the whole flow and changes nothing.

## Build and run

You need Go, at the version in `go.mod`.

```sh
cd installer
CGO_ENABLED=0 go build -o garuda .     # one static binary, runs on Debian and Fedora alike
./garuda --demo                         # the install flow, changing nothing
sudo ./garuda                           # in an unpacked bundle: uses the manifest.json beside it
./garuda --manifest release.json        # a real install from any manifest: asks sudo, then installs
./garuda uninstall --demo               # what an uninstall removes and what it keeps
./garuda uninstall                      # removes Garuda, after a yes
```

A real install needs root, so Garuda re-runs itself under `sudo` first. The person who ran it becomes the wallet's owner.

Keys: arrows (or `h j k l`) move and change values, `m` shows the suggested model, `r` resets the map to the recommendation, `enter` goes on, `q` quits.

## The offline bundle

```sh
uv run python -m pipeline.injection.download        # the document model (private: needs a Hugging Face token)
uv run python -m pipeline.injection.web_download    # the web and paste model (the same)
installer/build-bundle.sh                           # makes installer/dist/garuda-RELEASE/ and its .tar
```

The 1.1 GB bundle includes `garuda`, `manifest.json`, the policy engine, the wallet and its native host, `wallet-mcp`, cast and zkAPI. It also includes Python, the pipeline and its wheels, both injection models, and the headless browser. Unpack and run it on the target machine:

```sh
tar xf garuda-RELEASE.tar && cd garuda-RELEASE && sudo ./garuda
```

Garuda checks each bundled file against the manifest's SHA-256, as it does for a download. During the install, only Ollama, its models and the distribution's packages come from the internet.

To build it you need podman (or `ENGINE=docker`), Go, uv and git. The build checks Python and Foundry's stock cast against the publishers' checksums and checks the wheels against `uv.lock`. It compiles the Rust binaries in Ubuntu 22.04 and selects wheels for glibc 2.35. The bundle runs on glibc 2.35 and newer, including Ubuntu 22.04, Debian 12, and Fedora 36 and later. Anyone who gets the bundle also gets copies of both private models.

To host the same files later, run `build-bundle.sh --base-url https://...`. The manifest then downloads each of our files from that URL, so upload the bundle's files there.

## Your own agent (MCP)

Garuda installs `wallet-mcp`, the wallet's MCP server, for agents such as Claude Code, Codex or Antigravity. Start the wallet with `wallet --agent`, then register the server with your agent. With Claude Code:

```sh
claude mcp add --scope user -e PIPELINE_MCP_WALLETS=savings ef-wallet -- /usr/local/bin/wallet-mcp
```

`PIPELINE_MCP_WALLETS` tells the agent your wallets' names. The agent writes a script, and the wallet runs it as if you had typed the request. It goes through the same checks and the same approval card, which asks for your password. The first plan from an agent asks you in the wallet whether to allow it. See [MCP.md](../docs/pipeline/new/MCP.md) and [AGENT-INBOX.md](../docs/AGENT-INBOX.md).

## What it reads

| What | From |
|---|---|
| Distribution and family (deb or rpm) | `/etc/os-release` |
| Processor, AVX2 | `/proc/cpuinfo` |
| Memory | `/proc/meminfo` |
| NVIDIA cards, video memory, driver | `nvidia-smi` |
| AMD cards, video memory, ROCm target | `/sys/class/drm/*/device/mem_info_vram_total`, the KFD topology |
| Free disk | `/opt` |
| Landlock | the kernel itself (`landlock_create_ruleset`) |
| LibreOffice, Ollama, the headless browser | `PATH` and `/opt/garuda/browsers` |

## The installation map

The user sees whether the extractor runs locally or remotely. The model stays hidden until they press `m`, which shows the model and why it was picked.

| Machine | Extractor |
|---|---|
| GPU with 12 GB or more | `qwen3.5:9b` on the GPU |
| GPU with 6 to 12 GB | `qwen3.5:4b` on the GPU |
| No usable GPU, 16 GB of memory and AVX2 | `qwen3.5:4b` on the processor |
| Anything weaker | remote |

Below the last tier, extraction is not reliable enough to run locally. The user can still pick local, and the map warns them. The planner stays remote unless the GPU has 32 GB, which is enough to hold `qwen3.8:27b` and the extractor together. Thinking stays off for the extractor.

The wallet and the extension use Garuda's own Ollama, on port 11435. They never use the one the user may already run on 11434. They start it while they run and stop it when they exit, so it holds no memory the rest of the time. The first turn after a start waits for it.

NVIDIA cards use CUDA. AMD cards on Ollama's ROCm list use ROCm, and other AMD cards run the model through Vulkan. Garuda installs no PyTorch. Both injection models run on onnxruntime.

Without Landlock, Garuda warns first. The screen's first choice is to quit. Going on without the sandbox takes a deliberate choice.

## Privacy levels

Garuda installs Tor from your distribution at every level. The privacy screen has three levels:

| Level | Model requests | Chain traffic |
|---|---|---|
| Regular | Straight to the provider | Straight to the RPC and the indexer |
| Enhanced (the default) | Through Tor | Through Tor |
| Maximum | Through zkAPI, over Tor | Through Tor |

Maximum requires zkAPI, which runs only on x86_64. To change the level later, run Garuda again. You can also turn Tor on or off in the wallet's Preferences (F6).

## What an install does

1. Installs each component in the manifest that matches the map, in the manifest's order. A file is downloaded and kept only if its SHA-256 matches. It is then unpacked into its `dest`, and its `run` command runs. A package goes through `apt-get` or `dnf`. A model is pulled by a private Ollama that Garuda starts and stops again.
2. Runs the system setup that `policy-engine/scripts/setup-engine-user.sh` performs in setgid mode: the `policy-engine` user and the `pe-clients` group, the engine and its service, `wallet` and `wallet-host` setgid to `pe-clients` with an ACL so only the owner can run them, and `/opt/ef-pipeline` and `/opt/garuda` owned by root.
3. Sets up the owner's files. That covers the extension's native host for each Chromium-family browser they have, whether zkAPI is on (Maximum) in `~/.config/wallet/zkapi-mode.json`, and the model settings from the map in `~/.config/wallet/models.json` and `~/.config/wallet-extension/models.json`. Settings the owner already has are kept. A remote extractor uses the planner's provider, so a single API key covers both.
4. Writes `/opt/garuda/install.json`, the record that uninstall reads.
5. Once the screens close, you type the policy password in the terminal. Garuda saves the level's Tor setting in the engine's store, starts Tor unless you picked Regular, and starts the engine. Then it makes sure the owner has a cast wallet. The owner either picks one of their keystores in `~/.foundry/keystores`, makes a new one, imports one from a private key, or imports a keystore file. cast asks for the key and the passwords itself, so Garuda never sees them. It never asks for a seed phrase; export the account's private key from your wallet app instead. Garuda then adds the wallet to the engine through `wallet add-wallet`, which asks for the policy password and the wallet's password.
6. With Enhanced or Maximum, Garuda then waits up to two minutes for Tor to connect. If Tor doesn't connect, the network may be blocking it, and Garuda says so. With Maximum, it skips zkAPI's setup and shows the command to run later. If Tor does connect and you picked Maximum, zkAPI is set up next. Its traffic, including the deposit, goes through Tor. Garuda asks which network to use (Sepolia by default, or mainnet) and whether to fund now or later. To fund now, it also asks for a deposit in USD. zkapi-clientd then takes over the same terminal. It asks for the Sepolia password and creates the private wallet in `~/.config/zkapi-clientd`, so back up that folder. To fund now, it shows an address and a QR code, waits for the ETH, and asks you to approve the deposit. To fund later, press Ctrl+C when it asks for an amount, then fund it from the wallet's zkAPI panel (F7). The privacy screen lists these steps while Maximum is highlighted, before you choose.

You set the network and the remote model's API key on the wallet's first run. When a step fails, Garuda stops and reports the reason; it does not roll back. Re-running the install is safe, and so is `garuda uninstall`.

## The manifest

`manifest.demo.json` is built into the binary. Each component is exactly one of these:

| Kind | Fields | Install |
|---|---|---|
| A file | `url` (http(s), or a file name beside the manifest), `sha256`, then `dest` or `run` (or both) | Download or copy from the bundle, check the SHA-256, unpack into `dest` (`.tar.gz`, `.tgz`, `.tar.zst`, `.zip`; other files are copied), and run `run` with `{file}` and `{dest}` filled in |
| A distribution package | `packages.deb`, `packages.rpm`; `new\|old` names alternatives | `apt-get install` or `dnf install`, using the first alternative the distribution has |
| A model | `model` | `ollama pull` |

`when` selects a component for a map, and every key must match. The keys are `accel`, `office`, `browser`, `family`, `ollama`, `qllm`, `pllm`, `qmodel` and `pmodel` (see `Plan.Facts` in `plan.go`). A real manifest (`"demo": false`) also needs `extension_id`, the ID the Chrome Web Store assigned to the extension. The native host accepts only that ID. An archive entry that would land outside `dest` stops the install.

When the harness changes, edit the manifest. Garuda's code stays the same.

## Tests

```sh
go vet ./... && go test ./...
./container-test.sh            # a real install and uninstall as root, in Debian and Fedora containers (podman)
```

`go test` never changes the machine. The real install test, `TestContainerInstall`, runs only inside the containers that `container-test.sh` starts. Each test file opens with its tier comment (`// tier: unit` or `// tier: integration`). The tests are indexed under the `IN-GARUDA` block in `docs/TEST-INDEX.md`. The decisions behind Garuda are policy-engine D192 to D211. Its known limits are in INADEQUACIES 94, 95 and 98.
