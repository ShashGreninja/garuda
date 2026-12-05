# Garuda for macOS

Garuda for macOS installs the wallet on a Mac. It's a single Go binary that runs in the terminal and does the same job as Garuda for Linux (`installer/` on `MVP-garuda-installer`): it reads the Mac, suggests an installation map you can change, asks which privacy level you want, and then installs what the manifest lists for that map. The code is a separate copy of the Linux installer with the platform parts rewritten. The decision behind it is policy-engine D195.

The built-in manifest is a demo: its URLs, checksums and sizes are placeholders. Run it with `--demo` to walk through the whole flow without changing anything. A real install needs a real manifest (`--manifest FILE`) and root, which Garuda asks `sudo` for.

## Build and run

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
| LibreOffice, Ollama, the headless browser | `/Applications/LibreOffice.app`, `PATH`, `/opt/garuda/browsers` |

## The installation map

On Apple Silicon the GPU shares the machine's memory, and Ollama runs models on it through Metal. So the tiers depend on total memory rather than video memory:

| Mac | Q-LLM |
|---|---|
| Apple Silicon, 24 GB or more | `qwen3.5:9b` on the Apple GPU (Metal) |
| Apple Silicon, 16 GB | `qwen3.5:4b` on the Apple GPU |
| Intel, 16 GB and AVX2 | `qwen3.5:4b` on the processor |
| Anything less | remote |

The planner stays remote unless the Mac has 64 GB, which is enough for `qwen3.8:27b` and the Q-LLM together. zkAPI's client ships only for Linux x86_64, so a Mac gets Regular and Enhanced privacy but not Maximum. If Seatbelt doesn't work (a managed Mac can block it), Garuda warns first, and its first choice is to quit.

## Privacy levels

The privacy screen has the same three levels as Garuda for Linux (policy-engine D221):

| Level | Model requests | Chain traffic |
|---|---|---|
| Regular | Straight to the provider | Straight to the RPC and the indexer |
| Enhanced (the default) | Through Tor | Through Tor |
| Maximum | Through zkAPI, over Tor | Through Tor |

Maximum needs zkAPI, which has no macOS build yet, so its card is greyed out. Enhanced needs a manifest with a Tor bundle for your Mac. Regular works with older manifests and skips Tor setup. To change levels, run Garuda again. It ships the Tor Project's expert bundle and runs it under a hidden `_garudator` account through the LaunchDaemon `org.ethereumfoundation.tor`, listening only on `127.0.0.1:9050`. If another Tor already listens there (one from Homebrew, say), Garuda leaves its own off and the wallet uses that one. With Enhanced, Garuda waits up to two minutes after the install for Tor to connect, and tells you if your network blocks it. You can also turn Tor on or off later in the wallet's Preferences (F6).

## The manifest

`manifest.mac.demo.json` is built into the binary. Each component is either a file (`url`, `sha256`, then `dest` and/or `run`) or an Ollama model (`model`). A Mac has no distribution packages, so LibreOffice comes as its signed disk image: Garuda mounts it read-only, copies the app into `/Applications` with `ditto` (which keeps its code signature), and unmounts it. `when` keys are `accel`, `office`, `browser`, `arch` (`arm64` or `amd64`), `ollama`, `qllm`, `pllm`, `qmodel` and `pmodel`.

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

Every test file starts with `// tier: unit`. The tests are indexed under the `IN-GARUDA-MAC` block in `docs/TEST-INDEX.md`. This README doesn't cover what's missing: see INADEQUACIES 96 and 97 in `docs/policy-engine/INADEQUACIES.md`.
