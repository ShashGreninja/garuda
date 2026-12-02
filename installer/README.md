# Garuda

Garuda is the wallet's installer, a single Go binary that runs in the terminal. It reads the machine and proposes an installation map. The user can change the map, pick the privacy mode, and then install what the manifest lists for that map.

**This build is a demo.** The components aren't fixed yet, so Garuda only runs with `--demo`. That walks the whole flow and changes nothing on the machine. Until real installs land, install with [SETUP.md](../SETUP.md).

## Build and run

You need Go, at the version in `go.mod`.

```sh
cd installer
CGO_ENABLED=0 go build -o garuda .     # one static binary, runs on Debian and Fedora alike
./garuda --demo                         # the install flow
./garuda uninstall --demo               # what an uninstall removes and what it keeps
./garuda --demo --manifest other.json   # try another component list
```

Keys: arrows (or `h j k l`) move and change values, `m` shows the suggested model, `r` resets the map to the recommendation, `enter` goes on, `q` quits.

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

The user sees whether the document reader (Q-LLM) runs locally or remotely. The model stays hidden until they press `m`, which shows the model and why it was picked.

| Machine | Q-LLM |
|---|---|
| GPU with 12 GB or more | `qwen3.5:9b` on the GPU |
| GPU with 6 to 12 GB | `qwen3.5:4b` on the GPU |
| No usable GPU, 16 GB of memory and AVX2 | `qwen3.5:4b` on the processor |
| Anything weaker | remote |

Below the last tier, extraction isn't reliable enough to run locally. The user can still choose local, and the map warns them. The planner (P-LLM) stays remote unless the GPU has 32 GB, which is enough for `qwen3.8:27b` and the Q-LLM together. Thinking stays off for the Q-LLM.

NVIDIA cards use CUDA. If the driver is older than 570, Garuda asks before it falls back to CPU PyTorch. AMD cards on Ollama's ROCm list use ROCm. Any other AMD card runs the model through Vulkan and keeps PyTorch on the CPU.

Without Landlock, Garuda warns first. The screen's first choice is to quit. Going on without the sandbox takes a deliberate choice.

## The manifest

`manifest.demo.json` is built into the binary. Each component is exactly one of these:

| Kind | Fields | Install |
|---|---|---|
| A file | `url`, `sha256` | Download, then check the SHA-256 |
| A distribution package | `packages.deb`, `packages.rpm` | `apt-get install` or `dnf install` |
| A model | `model` | `ollama pull` |

`when` picks a component for a map: every key must match. The keys are `torch`, `accel`, `office`, `browser`, `family`, `ollama`, `qllm`, `pllm`, `qmodel` and `pmodel` (see `Plan.Facts` in `plan.go`). In the demo manifest the URLs, checksums and sizes are placeholders.

When the harness changes, edit the manifest. Garuda's code stays the same.

## Tests

```sh
go vet ./... && go test ./...
```

Every test file starts with `// tier: unit`. The tests are indexed under the `IN-GARUDA` block in `docs/TEST-INDEX.md`. The decisions behind Garuda are policy-engine D192, and its limits are INADEQUACIES 93 and 94.
