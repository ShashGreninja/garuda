# Garuda for macOS

Garuda for macOS installs the wallet on a Mac. It's a single Go binary that runs in the terminal and does the same job as Garuda for Linux (`installer/` on `MVP-garuda-installer`): it reads the Mac, suggests an installation map you can change, asks which privacy level you want, and then installs what the manifest lists for that map. The code is a separate copy of the Linux installer with the platform parts rewritten. The decision behind it is policy-engine D195.

## Install from a bundle

1. Unpack the archive, open its folder in Terminal, and run `sudo ./garuda`. Garuda reads `manifest.json` from that folder. Use `--manifest FILE` to select a different manifest.
2. Review the model choices and pick a privacy level. Garuda verifies each component's SHA-256 before installing it.
3. Set a policy password if prompted. Choose, create, or import a Foundry keystore. Garuda starts the policy engine and registers the keystore through `wallet add-wallet`.
4. Optionally select Claude Code, Codex, Antigravity, or Gemini CLI. Garuda adds its skill and MCP server to the selected clients. Run `garuda --agent` in a new terminal for agent requests, or run `garuda` to open the wallet.
5. For Chrome, open `chrome://extensions`, turn on **Developer mode**, and choose **Load unpacked**. Select `/opt/garuda/chrome`. Garuda registers the native host under `/Library/Google/Chrome/NativeMessagingHosts`.

## Build a bundle

Build on a Mac of the target architecture with Go, Rust, Xcode Command Line Tools, Git, and uv. From the repo root, run `installer-mac/install.sh --build-only` to download the pinned classifiers and save the verified archive and its SHA-256 file without sudo. Both files go in `installer-mac/dist/` by default. Set `GARUDA_BUNDLE_DIST` to change the location. Run `installer-mac/install.sh` to build and install on this Mac.

For a custom build, download the classifiers first using [the macOS setup guide](../reference/setup-mac.md#build-with-custom-assets), then run the builder from the repo root. The builder downloads Python, Foundry, Tor, and Ollama for the build Mac and checks them against pinned publisher checksums. It caches the original archives in `~/.cache/garuda-bundle-mac` and repairs invalid Tor code signatures in the bundle copy.

Apple Silicon builds include zkAPI for Maximum privacy. The builder fetches the pinned zkAPI source unless you pass a local checkout. Intel builds support Regular and Enhanced.

```sh
installer-mac/build-bundle.sh
```

To use your own release archives, put these files in one folder. Add a `<filename>.sha256` sidecar for each file, with its trusted release digest in the first field.

| File | Contents |
|---|---|
| `python.tar.gz` | Python 3.14 standalone install-only archive |
| `foundry.tar.gz` | Foundry release archive containing `cast` |
| `tor.tar.gz` | Signed macOS Tor expert bundle |
| `Ollama-darwin.zip` | Ollama release archive containing `Ollama.app` |

```sh
installer-mac/build-bundle.sh /path/to/verified-assets
# On Apple Silicon, use a local checkout of the pinned zkAPI source.
installer-mac/build-bundle.sh /path/to/verified-assets /path/to/zkapi-source
```

The archive and its checksum go in `installer-mac/dist`. Set `GARUDA_BUNDLE_CACHE` or `GARUDA_BUNDLE_DIST` to use a different cache or output directory. The builder also downloads the locked wheels and Chromium headless shell. Users can install the bundled Python and wheels without Homebrew or uv.

## Try the demo

You need Go, at the version in `go.mod` (`GOTOOLCHAIN=auto` downloads it).

```sh
cd installer-mac
go build -o garuda .              # for this Mac; GOARCH=amd64 builds the Intel one
./garuda --demo                   # the install flow, changing nothing
./garuda uninstall --demo         # what an uninstall removes and what it keeps
./garuda --manifest real.json     # a real install (asks sudo)
```

After installation, run `garuda` from a new terminal to open the wallet.

Keys: arrows (or `h j k l`) move and change values, `m` shows the suggested model, `r` resets the map to the recommendation, `enter` goes on, `q` quits.

## What it reads

| What | From |
|---|---|
| macOS version | `sw_vers` |
| Chip, Apple Silicon or Intel, AVX2 | `sysctl machdep.cpu.brand_string hw.optional.arm64 hw.optional.avx2_0` |
| Memory (unified on Apple Silicon) | `sysctl hw.memsize` |
| Free disk | `/opt` |
| The sandbox (Seatbelt) | runs `/usr/bin/true` under a deny-by-default `sandbox-exec` profile |
| Ollama, the headless browser | `PATH`, `/opt/ef-pipeline/browsers` |

## The installation map

On Apple Silicon the GPU shares the machine's memory, and Ollama runs models on it through Metal. So the tiers depend on total memory rather than video memory:

| Mac | Q-LLM |
|---|---|
| Apple Silicon, 24 GB or more | `qwen3.5:9b` on the Apple GPU (Metal) |
| Apple Silicon, 16 GB | `qwen3.5:4b` on the Apple GPU |
| Intel, 16 GB and AVX2 | `qwen3.5:4b` on the processor |
| Anything less | remote |

The planner stays remote unless the Mac has 64 GB, which is enough for `qwen3.8:27b` and the Q-LLM together. If macOS blocks Seatbelt, Garuda asks whether to quit or continue.

## Privacy levels

The privacy screen has the same three levels as Garuda for Linux (policy-engine D221):

| Level | Model requests | Chain traffic |
|---|---|---|
| Regular | Straight to the provider | Straight to the RPC and the indexer |
| Enhanced (the default) | Through Tor | Through Tor |
| Maximum | Through zkAPI, over Tor | Through Tor |

Maximum requires Apple Silicon, working Seatbelt, and a bundle built with zkAPI. With Enhanced or Maximum, Garuda waits up to two minutes for Tor. If Tor connects and you chose Maximum, you can set up zkAPI on Sepolia and defer funding until later in the wallet's zkAPI panel (F7). Regular skips Tor setup. To change levels, run Garuda again.

Garuda runs its bundled Tor as `_garudator` through the `org.ethereumfoundation.tor` LaunchDaemon. It listens on `127.0.0.1:9050`. If Tor is already listening there, Garuda uses it. You can turn Tor on or off in the wallet's Preferences (F6).

## The manifest

`manifest.mac.demo.json` is built into the binary. Each component is a file (`url`, `sha256`, and either `dest` or `run`) or an Ollama model (`model`). File URLs can be HTTP(S) URLs or names of files beside the manifest. For a custom `.dmg` component, Garuda mounts the image read-only, copies the app into `dest` with `ditto` to preserve its signature, then unmounts it. A component can select on `accel`, `browser`, `arch`, `ollama`, `qllm`, `pllm`, `qmodel`, `pmodel`, or `privacy`.

Word (`.docx`) and Excel (`.xlsx`) files are unsupported attachments.

## The system setup

This is the same setgid setup as Linux, done with macOS tools:

| Linux | macOS |
|---|---|
| `useradd`/`groupadd` `policy-engine`, `pe-clients` | `dscl`: a hidden service account `_policyengine` with its own group, and `pe-clients`, numbered 200–400 |
| `/var/lib/policy-engine` | `/var/db/policy-engine` |
| systemd unit, `systemctl enable --now` | LaunchDaemon `/Library/LaunchDaemons/org.ethereumfoundation.policy-engine.plist`, `launchctl bootstrap system` |
| socket in `/run/policy-engine` (systemd makes it) | `/usr/local/var/policy-engine/engine.sock` (macOS clears `/var/run` at boot) |
| POSIX ACL so only the owner runs `wallet` | `chmod +a "user:<owner> allow read,execute"` |
| `gpasswd -d` | `dseditgroup -o edit -d` |
| the distribution's `tor` and `tor.service` | Tor's expert bundle in `/opt/garuda/tor`, run by the LaunchDaemon `org.ethereumfoundation.tor` as `_garudator` |
| `~/.config/<browser>/NativeMessagingHosts` | `~/Library/Application Support/<browser>/NativeMessagingHosts` |

The wallet itself runs on macOS (D195). The pipeline child's sandbox is Seatbelt instead of Landlock, with the same rules: read and run the `--ro` trees, write the `--rw` ones, and open TCP connections only to the allowed ports. The engine reads its peer with `getpeereid` and refuses debuggers with `PT_DENY_ATTACH`.

## Tests

```sh
go vet ./... && go test ./...
```

Every test file starts with `// tier: unit`. The tests are indexed under the `IN-GARUDA-MAC` block in `reference/TEST-INDEX.md`. This README doesn't cover what's missing: see INADEQUACIES 96 and 97 in `reference/policy-engine/INADEQUACIES.md`.
