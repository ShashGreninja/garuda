# Generate the offline test report

From the submission root, run as a non-root Linux user:

```sh
uv run --no-project python tests/run.py
uv run --no-project python tests/run.py --check
```

Prepare the tools and caches once. Use the tool versions in the saved report,
including Python 3.14, Node 22, Go 1.27.4, cvc5 1.3.1, and solc 0.8.30.
Install Chromium and its system dependencies through Playwright, Tesseract,
Foundry, the Rust toolchain, uv, and the Linux `script` utility. Make `cvc5`
available on PATH or via `CVC5`. Make solc available via `FOUNDRY_SOLC` or
its standard Foundry cache. Set `FOUNDRY_SOLC` to an absolute path so it still
works when a test creates a temporary home.

```sh
cd source
uv sync --locked --extra cpu --extra webdata
uv run --no-sync playwright install --with-deps chromium
uv run --no-sync python -m pipeline.injection.download
uv run --no-sync python -m pipeline.injection.web_download
```

Use a fresh Linux environment or an isolated network with loopback available.
The wallet and Chromium E2Es need port 8545 for their own Anvil process. The
runner refuses to start those suites if a process already listens there.

The runner uses the pinned classifier digests, fixed Hypothesis and Solidity
fuzz seeds, and the existing scripted model fixtures. It writes case IDs and
verdicts to `results.json`, with tool versions and a source fingerprint that
excludes the report itself. It saves raw output, timing and diagnostics in the
directory it prints. `--logs-dir` selects the parent directory. A failed
assertion or a missing prerequisite gives a nonzero exit and an explicit
`failed` or `blocked` status. `--check` leaves the baseline in place and
writes the fresh candidate to the log directory.

Live tests, native macOS behavior and the separate security audit runs have
explicit entries under `not_run`. The offline report includes the wallet
ambiguity and Chromium approval E2Es. The [test index](../source/reference/TEST-INDEX.md)
maps the rest of the cases to product areas. Keep the historical audit
reports alongside their original model and source metadata.
