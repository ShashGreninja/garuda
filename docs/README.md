# Run Garuda locally

Use a non-root Linux account. On WSL, put the checkout on the Linux filesystem for builds and Unix sockets. The wallet uses Rust and Foundry, and its Python environment is managed by uv. Use the versions in the [historical test report](../tests/historical-results.json) when reproducing that run.

The packaged Linux wallet requires x86-64, glibc 2.35 or later, a running systemd manager, and Landlock ABI 4 (Linux 6.7 or later). The local Anvil demo below runs without the system service. See the [Linux and WSL installer guide](../source/reference/policy-engine/GARUDA-INSTALL.md) and [macOS setup](../source/reference/setup-mac.md) for packaged and source installs.

```sh
cd source
uv sync --locked
cargo build --locked --manifest-path policy-engine/Cargo.toml -p policy-engine -p wallet
```

Install Tesseract for OCR and Playwright Chromium for web pages. From `source/`, fetch the two pinned classifiers, which download anonymously from public Hugging Face repositories: `uv run python -m pipeline.injection.download` and `uv run python -m pipeline.injection.web_download`. Browser setup and dependencies are described in the [source setup guide](../source/SETUP.md). See the [test instructions](../tests/README.md) for the extra dependencies needed by the offline suite.

## Run the demo

The recording belongs at `demo/5709_demo.webm` or `demo/5709_demo.mp4`.

Start Ollama and load a local model such as `qwen2.5:7b-instruct`. From `source/`, run `bash policy-engine/scripts/demo.sh` to start Anvil and a wallet backed by a temporary test keystore. Use a saved payee seeded by the demo. Ask to pay the payee without giving an amount, supply the amount when prompted, and inspect the approval card. Check the resulting Anvil receipt against the approved amount and recipient. Use a synthetic invoice or web fixture to show how external content is handled. Show the model proposal, approval decision, signed result, and any data visible in logs or on the chain. Use synthetic data throughout.

## Resource usage

The demo uses loopback port 8545. The pipeline environment has historically used about 420 MB of disk space. Budget separately for Rust build output, Chromium, OCR tools, classifier weights, and the chosen Ollama model. The 7B model listed above occupies about 4.7 GB on disk in the test environment.

In four historical WSL invoice spot checks, summed application RSS peaked at 3,353–4,994 MiB and device GPU memory peaked at 4,211–4,223 MiB. Summed RSS can count shared memory more than once. The [resource measurements](../source/reference/OBSERVABILITY-TEST-REPORT-2026-12-04.md#cpu-ram-and-gpu-spot-checks) record the workloads and method.

See the [component roles](components.md), [architecture diagram](../diagram/5709_architecture.svg), [failure analysis](failure_analysis.md), and [security flow reference](../source/reference/SECURITY-FLOWS.md).
