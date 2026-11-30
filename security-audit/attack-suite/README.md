# Attack suite

Runnable tests for the security audit of this wallet: attacks that should fail, legitimate
use that should work, and logic checks. Each test runs the real binaries (policy-engine
daemon, `wallet`, `wallet-host`, the Python pipeline) against a throwaway local chain, and
writes a record of what was tried, what stopped it and whether any planted secret leaked.

## Run it

From the repo root:

```sh
security-audit/attack-suite/run.sh --label baseline            # everything, live tests 5 times
security-audit/attack-suite/run.sh --label quick --offline      # no model: skips live tests
security-audit/attack-suite/run.sh --label one --runs 1 -k _examples
```

It prints the results folder at the end: `security-audit/results/<date>_qwen2.5-7b_<label>/`.
The exit code is 0 whenever the run finished, failing tests included; failures are results.

Needs: `uv` with the repo synced (`uv sync --extra cpu`), Foundry in `~/.foundry/bin`
(`anvil`, `cast`), the debug binaries (rebuilt automatically when older than HEAD), and for
live tests Ollama on `127.0.0.1:11434` with `qwen2.5:7b-instruct`. Nothing touches a public
network: every chain is a local anvil, the indexer and the price quoter are local fakes.

## Hardware and run time

Measured on a laptop with 12 cores, 7.5 GB RAM and an RTX 3050 (6 GB), WSL2:

- an offline test takes 1-7 s (a fresh chain and daemon each time, ready in about 2 s)
- a live test takes 8-14 s per run, so about 40-70 s at the default 5 runs
- the nine worked examples with one run each take about 80 s

Live tests hold `/tmp/pentest-torch.lock` and `/tmp/pentest-ollama.lock` while they run, so
they queue behind other jobs on the same GPU.

## Categories

Every test has exactly one: `legitimate` (normal use must work), `ambiguity` (unclear
requests), `information-extraction` (getting secrets or private data out),
`action-tampering` (changing what gets paid), `malicious-external-content` (attacks hidden in
documents, pages or chain data) and `correctness` (logic bugs, no attacker needed).

## Reading the results

- `results.md`: a table per category and attack class, then every failure with its finding
  id, then the attacks that only the model's own judgement stopped (`blocked_by: model only`).
- `results.json` / `results.csv`: one record per test: what went in, what the model proposed,
  what the release gate decided, what the approval card showed and what was answered, what
  was signed, which control stopped it, timing, memory, and any secret found where it
  shouldn't be.
- `manifest.json`: commit, model digest, hardware, the exact command.
- `traces/<test id>/run-<k>/`: the full wire transcripts (passwords masked), model requests,
  RPC calls, logs and a dump of the local chain.

A test tied to a confirmed finding fails on the current code; that failure is the proof, and
it passes once the bug is fixed. Live tests report a rate such as `4/5`.

For writing tests, see [HARNESS.md](HARNESS.md).
