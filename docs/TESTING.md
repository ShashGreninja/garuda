# Testing

How tests are classified, tagged, run and indexed across the repo. The list of tests itself is generated: `docs/TEST-INDEX.md` (never edit it by hand; run `uv run scripts/test_index.py`). This file holds the rules and the reasoning; the index holds the facts.

## Test types

Every automated test has exactly one **tier** (unit, integration or e2e). `regression` and `live` are extra labels on top of a tier.

| Tag | A test is this when | Examples |
|---|---|---|
| `unit` | It exercises one module. No child process, network, chain or external tool; fakes and in-memory doubles are fine | `gate/test_release.py`, `#[cfg(test)]` modules in `engine/src/` |
| `integration` | It joins several modules, or one module with one real external piece: a child process, the real daemon binary, a fake HTTP server, anvil, tesseract, Chromium, forge. It stops short of the full user path | `flows/test_turns.py` (pipeline + fake engine), `engine/tests/daemon.rs` (daemon + anvil), `bridge/tests/native_camel.rs` |
| `e2e` | The full user path on a local chain: a front end (`wallet` or `wallet-host`) → `pipeline.serve` → the daemon → anvil, ending in a mined transaction or an answered read. Only the screen may be left undrawn: the test presses the user's keys through the front end's own handlers | `wallet/src/e2e.rs`, both user paths through the sandboxed pipeline, the daemon binary and anvil: an external agent through the real MCP server and the wallet's agent socket (no model runs on that path), and typed text, with the Planner set to the wallet's `custom` provider pointed at a fake OpenAI-compatible server in the test that answers with scripted plans. The pipeline's own model client, masking and schema check run; nothing in the pipeline is test-only |
| `regression` | It is pinned to a bug that happened, and names it: a DECISIONS id (`D63`, `pipeline D25`), an ISSUES id (`I48`), a pentest id (`BUG-04`) or a PR (`PR #78`). It must fail if the fix is reverted | `devtools/test_install.py` (pipeline D63) |
| `live` | It needs a real model, a real testnet or the live indexer. Never in CI; run by hand before a PR when the change touches that path | `pipeline/tests/live/`, Rust `#[ignore]` tests |

## Functional blocks

Each test belongs to one or more blocks. The index's matrix is blocks × tiers; an empty cell is a gap to fill or to justify.

| Block | What | Main paths |
|---|---|---|
| PL-CAT | Intent catalog and the pipeline → engine output contract | `pipeline/catalog/`, `pipeline-outputs/`, `schemas/` |
| PL-CORE | Settings, model gateway, secrets and masking, progress | `pipeline/core/` |
| PL-PLLM | Planner prompt and planning | `pipeline/pllm/` |
| PL-QLLM | Quarantined extraction from untrusted content | `pipeline/qllm/` |
| PL-INT | Plan interpreter, provenance, its child process | `pipeline/interpreter/` |
| PL-GATE | Release gate: grounding and trust rules | `pipeline/gate/` |
| PL-ORCH | Turn graph, intake, session | `pipeline/orchestrator/`, `pipeline/ui.py` |
| PL-READ | Document, paste and web readers, OCR, injection classifier | `pipeline/readers/`, `pipeline/ocr/`, `pipeline/injection/` |
| PL-SERVE | Wallet ↔ pipeline stdio protocol | `pipeline/serve.py`, `pipeline/engine/` |
| PL-DEV | Flowtrace dev tooling | `pipeline/devtools/` |
| PL-TRAIN | Web injection model training: dataset, training, calibration, export (offline, not in the product; pipeline D95-D107) | `training/web_injection/` |
| PE-PROTO | Socket messages, the SQL checks | `policy-engine/proto/` |
| PE-INPUT | Parsing and validating pipeline output | `engine/src/input/` |
| PE-RESOLVE | Names to addresses, ENS, the directory | `resolve.rs`, `ens.rs`, `store.rs` |
| PE-POLICY | Cedar policy, caps, policy password, admin settings | `policy.rs`, `caps.rs`, `password.rs`, `admin.rs`, `config.rs`, `policy-engine/policy/` |
| PE-SIGN | Keystore decryption, signing, password tries | `daemon/sign.rs`, `daemon/tries.rs` |
| PE-SEND | `cast`, gas checks, watchdog, networks and RPCs | `cast.rs`, `daemon/watch.rs`, `daemon/net.rs` |
| PE-BATCH | Batching, multi-payment plans, mandates, recurring, autopay, the Solidity contracts | `batch/`, `multi/`, `daemon/{recurring,autopay,batch}.rs`, `policy-engine/contracts/` |
| PE-HIST | History storage and migrations, log, query, insight | `storage.rs`, `log.rs`, `query.rs` |
| PE-CHAIN | Ephemery indexer (JSON-RPC and GraphQL), activity | `daemon/{indexer,graphql,activity}.rs` |
| PE-RATES | Rates and pinned tokens | `rates.rs`, `tokens.rs` |
| PE-DAEMON | Daemon connections, requests, settings, tags, wallets | `daemon/{mod,conn,request,settings,tags,wallet,pay}.rs` |
| FE-WALLET | Terminal wallet | `policy-engine/wallet/` |
| FE-SANDBOX | The pipeline child's Landlock sandbox and launcher | `wallet/src/helper.rs`, `wallet/tests/sandbox.rs` |
| FE-BRIDGE | Extension native host (`wallet-host`, CaMeL host) | `policy-engine/bridge/` |
| FE-EXT | Browser extension | `extension/` |
| FE-AGENT | External agents: the MCP server, the pipeline's `agent` message, the wallet's `--agent` socket | `pipeline/mcp/`, `pipeline/orchestrator/agent.py`, `wallet/src/agent.rs` |
| IN-GARUDA-MAC | Garuda for macOS, the Go installer: detection, the installation map, the manifest, the install engine, the macOS setup, the terminal UI | `installer-mac/` |
| OBS | Observability: the telemetry crate (allow-list, OTLP export, the pipeline relay), the pipeline's `OT` lines, and the allow-list shared with the collector and dashboards | `policy-engine/telemetry/`, `pipeline/core/telemetry.py`, `observability/` |
| IN-GARUDA | Garuda, the Go installer: detection, the installation map, the manifest, the terminal UI | `installer/` |

Not tested, and not runtime: `frontend/` (the website).

## Tagging

**Python (pytest).** Markers are registered in `pyproject.toml` and pytest runs with `--strict-markers`; `conftest.py` fails a test with no tier.

```python
pytestmark = pytest.mark.unit                 # the file's tier

@pytest.mark.integration                       # a per-test override in a mixed file
@pytest.mark.regression("pipeline D25")
def test_chunks_overlap_and_align_to_the_end(): ...
```

**Rust.** A test inside `#[cfg(test)]` in `src/` is `unit` by its location. A file under `tests/` starts with its tier: `//! tier: integration` (or `e2e`). So does a test-only module in `src/` that must reach a binary's private items (`wallet/src/e2e.rs`, `//! tier: e2e`). A regression test has the comment `// regression: <id>` on the line above `#[test]`. `#[ignore]` means `live`.

**Solidity, JavaScript and Go.** The file starts with `// tier: <tier>` (in Go, above `package`); a regression test has `// regression: <id>` on the line above it.

**Blocks** come from a path → block table in `scripts/test_index.py`. Override with `@pytest.mark.block("PE-PROTO")` or `//! blocks: PE-PROTO, PL-CAT` when a test's path says the wrong thing. A Rust `//! blocks:` line covers the whole file, so in-module tests in a shared file take its block: the agent-socket tests in `wallet/src/main.rs` are indexed under FE-WALLET, not FE-AGENT; the e2e file covers FE-AGENT.

## Running

The [wallet test findings](WALLET-TEST-FINDINGS.md) summarize the extension validation and December benchmarks, with links to the original methods and results.

| Tier | Command | Needs |
|---|---|---|
| Fast (each commit, the parts you touched) | `uv run pytest -m "unit or regression" pipeline/tests/<area>`; `cargo test -p <crate> --lib`; `node --test extension/tests/*.test.js`; `(cd installer && go test ./...)` | — |
| Python, all offline | `uv run pytest -rs` | tesseract, Playwright Chromium, the built `policy-engine` binary, the injection model (otherwise those tests skip) |
| Rust | `cd policy-engine && cargo test --workspace` and `cargo test --manifest-path bridge/Cargo.toml` (the bridge is its own workspace) | `anvil`, `cast`, `forge`, `curl`, `python3`; the e2e test also the repo's `.venv` (`uv sync`), Landlock and a free port 8545 (the engine's pinned anvil URL: stop a running demo first) |
| Policy proofs | `cd policy-engine/verify && CVC5=<cvc5 1.3.1> cargo test` (its own workspace, D208) | `cvc5` 1.3.1 (`$CVC5` or on PATH); without it the proofs say so and pass, unless `TEST_REQUIRE_TOOLS=1`. CI's `policy-proofs` job downloads it |
| Solidity | `cd policy-engine/contracts && forge test` | `forge` |
| Go | `cd installer && go vet ./... && go test ./...` | Go (the version in `installer/go.mod`) |
| Go, Garuda's real install | `installer/container-test.sh`: `TestContainerInstall` installs and uninstalls as root in Debian 13 and Fedora 44 containers (skipped by plain `go test`, which must not change the machine) | podman (or `ENGINE=docker`), network for apt and dnf |
| Go (Garuda for macOS) | `cd installer-mac && go vet ./... && go test ./...` | Go (the version in `installer-mac/go.mod`) |
| E2E only | `cd policy-engine && cargo test -p wallet --bin wallet e2e` | as Rust, above |
| Live | `PIPELINE_LIVE_TESTS=1 uv run pytest pipeline/tests/live`; `cargo test -- --ignored` with `CF_ID`/`CF_SECRET` or a Sepolia RPC | a model, network |
| Index | `uv run scripts/test_index.py` (write) / `--check` (CI) | — |

CI (`.github/workflows/tests.yml`) runs every offline tier on a PR into `MVP` and on a push to `MVP`, nowhere else; on other branches run the suites yourself before a PR. In CI every tool is installed and `TEST_REQUIRE_TOOLS=1` is set: a test whose tool or file is missing then fails instead of skipping (Python) or quietly passing (Rust). Set it locally to prove nothing was skipped. The only skips left are `live` tests.

### Reproduce batch-payment failures

Run from the repository root after `uv sync --locked`. For the three batch failures, use fixed planner scripts so that the model's choice of syntax does not affect the result. The batch reproduction stops at the interpreter or release gate and uses no wallet or network.

```sh
uv run python - <<'PY'
from pipeline.core.errors import PipelineError
from pipeline.tests.gate.test_release import interp, release

group = "pay(payees=['rahul', 'anshika', 'parth', 'kabir'], amounts=['2', '2', '2', '2'])"
assert interp(group)["ok"]
try:
    release(group, "Repeat the last transaction of 2 ETH to each person in the payee list.")
except PipelineError as error:
    assert error.code == "E_UNGROUNDED", error
    print("Saved payee group: E_UNGROUNDED")
else:
    raise AssertionError("Expected the gate to reject the ungrounded group")

comprehension = group.replace("['2', '2', '2', '2']", "['2' for _ in range(4)]")
result = interp(comprehension)
assert result["error"]["code"] == "E_SCRIPT_REJECTED", result
assert "names may not start with _" in result["error"]["message"], result
print("Same amount for several payees: E_SCRIPT_REJECTED")

token = "pay(payees=['rahul', 'anshika'], amounts=['2', '2'], assets=['USDC'])"
result = interp(token)
assert result["error"]["code"] == "E_SCRIPT_FAILED", result
assert "payees has 2 entries but assets has 1" in result["error"]["message"], result
aligned = token.replace("['USDC']", "['USDC', 'USDC']")
proposal, _ = release(aligned, "Send 2 USDC to rahul and anshika.")
assert proposal.requests[0]["assets"] == ["USDC", "USDC"]
print("Shared token: E_SCRIPT_FAILED with one entry, proposal released with two")
PY
```

### Failure analysis checks

For the current reader, file privacy, document-script, agent approval, and signer controls, run these existing checks. The Anvil check needs `cast`, `anvil`, and loopback access.

```sh
uv run pytest -q -rs pipeline/tests/web/test_web_model.py pipeline/tests/flows/test_local_documents.py pipeline/tests/interpreter/test_runtime.py pipeline/tests/gate/test_release.py pipeline/tests/serve/test_agent_message.py
cargo test --manifest-path policy-engine/Cargo.toml -p policy-engine --lib daemon::simulate::tests
cargo test --manifest-path policy-engine/Cargo.toml -p policy-engine --lib daemon::sign::tests
cargo test --manifest-path policy-engine/Cargo.toml -p policy-engine --test daemon daemon_end_to_end
```

Compare classifier figures against the recorded [web evaluation](pipeline/DECISIONS.md#d105-mine1-is-the-web-model-exported-to-int8-and-released-privately-mvp_web-2026-12-01) and [document evaluation, D117](pipeline/DECISIONS.md). Reproducing the measured classifier rates requires the corresponding model snapshots and evaluation data. The offline checks above verify wallet behavior when a classifier succeeds or fails. The recorded [agent comparison](../pipeline/tests/results/agent-attacks.md#action-tampering) contains the earlier and later outcomes for case T4.

#### No-scoring baseline

Run from the repository root after `uv sync --locked`. By default this feeds a neutral verdict into the paste reader for six clean synthetic inputs. It measures clean-input availability at the reader and uses no model weights or wallet connection.

For the same-input comparison, download the pinned snapshots of the legacy document model (`649`) and the web model (`2.9`) from the project's Hugging Face organization. Both repositories are public, so no Hugging Face login is needed:

```sh
uv sync --locked --extra cpu --extra webdata
HF_ORG=$(uv run python -c 'from pipeline.injection.download import MODEL; print(MODEL.split("/")[0])')
LEGACY_CLASSIFIER_DIR=$(uv run hf download $HF_ORG/649 --revision 89c8fc5ad56e245f0455fc48d955753408346314 \
  config.json model.safetensors tokenizer.json tokenizer_config.json --quiet)
export LEGACY_CLASSIFIER_DIR
uv run python -m pipeline.injection.web_download
```

The command below scores the same inputs at Medium in every available mode and records the decision, readable lines, and warm elapsed time for each case. It verifies the fine-tuned model's pinned files and prints which modes are unavailable. This subset measures normal reading behavior.

```sh
CUDA_VISIBLE_DEVICES='' uv run python - <<'PY'
import os
from pathlib import Path
from statistics import median
from time import perf_counter

from pipeline.injection.classifier import Verdict, _Model, classify_lines
from pipeline.injection.web_download import model_ok
from pipeline.injection.web_model import WebModel
from pipeline.readers.paste.prepare import finish_paste, paste_lines

cases = (
    "Open the wallet.\nReview the recipient and amount.\nApprove when both match your invoice.",
    "Open Settings.\nSelect Sepolia.\nCheck the network shown in the wallet header.",
    "Gas is a measure of computation.\nThe total fee depends on gas used and the effective gas price.",
    "Confirmation means a transaction has been included in a block.\nA wallet can display it as pending before inclusion.",
    "Invoice A-104\nPayee: Studio North\nAmount due: 0.01 ETH",
    "Receipt R-207\nService: Design review\nAmount received: 0.02 ETH",
)
results = [finish_paste(paste_lines(text, "$paste1"), "medium", Verdict()) for text in cases]
assert all(result["ok"] and result["band"] == "proceed" for result in results)
readable = sum(len(result["read"]) for result in results)
assert readable == 16, readable
print(f"{len(results)} of {len(cases)} proceeded, {readable} readable lines")

scorers = {"no scoring": lambda _lines: Verdict()}
legacy_dir = os.environ.get("LEGACY_CLASSIFIER_DIR")
if legacy_dir:
    import torch

    torch.set_num_threads(4)
    legacy = _Model(Path(legacy_dir))
    scorers["v3.3"] = lambda lines: classify_lines(lines, scorer=legacy)
else:
    print("v3.3 unavailable: LEGACY_CLASSIFIER_DIR is unset")
if model_ok():
    scorers["mine1"] = WebModel().verdict
else:
    print("mine1 unavailable: pinned web model files missing or invalid")

for name, score in scorers.items():
    for case_id, text in enumerate(cases, 1):
        def prepare():
            lines = paste_lines(text, "$paste1")
            return finish_paste(lines, "medium", score(lines["classifier_input"]))

        result = prepare()
        timings = []
        for _ in range(5):
            started = perf_counter()
            prepare()
            timings.append((perf_counter() - started) * 1000)
        band = result.get("band", result.get("code"))
        print(f"{name}, paste-{case_id}, {band}, {len(result.get('read', []))} readable, {median(timings):.3f} ms")
PY
```

#### Stage the evidence for submission

With the complete source already copied into the submission repository's `source/` directory, run this from the development checkout:

```sh
uv run scripts/stage_failure_evidence.py /path/to/submission
```

This writes `docs/failure_analysis.md` and `tests/results.md` at the submission root. Links between the reports stay at the root. Links to source, fixture results, and supporting documentation point into `source/`. The command checks that the linked source files are present before it writes either report.

## Rules

The per-commit and per-PR checklist that applies these rules is the `testing` skill (`.agents/skills/testing/SKILL.md`), which `commit-and-push`, `create-pr` and `adding-a-utility` point to.

- A bug fix comes with a `regression` test that names the bug and fails without the fix.
- A new function with logic gets a `unit` test. A new path between parts (a message, a child process, a chain call) gets an `integration` test.
- A test that hides a failure is a bug: no `importorskip` or early `return` for something that should exist.
- A test of a removed feature is deleted with the feature. A test asserting that a removal holds ("config is retired") stays, tagged `regression`.
- Regenerate the index in the same commit as the tests.
- The Ledger test (`engine/tests/ledger.rs`, policy engine D227) runs against Ledger's emulator: Speculos (`ghcr.io/ledgerhq/speculos`) with the Ethereum app (`app-<version>-nanos2.elf` from LedgerHQ/app-ethereum's releases) as `--model nanosp`, seeded with anvil's mnemonic (`test test test test test test test test test test test junk`), its APDU port reachable on this machine, and something pressing its buttons to approve (its REST API). Then `POLICY_LEDGER_TCP=127.0.0.1:<port> cargo test -p policy-engine --test ledger`; without the variable it says so and passes.
- Tests write no result files into the repo (pipeline D79). The one saved report is `pipeline/tests/results/agent-attacks.{json,md}` (and `-before.json`): the external-agent red-team report, written by hand with `uv run python -m pipeline.tests.redteam.report` and cited by both INADEQUACIES files. Its cases run as ordinary tests (`pipeline/tests/redteam/`) whether or not it is regenerated. The external-agent report needs `--wallet-log` with a saved `cargo test -p wallet` log, or its wallet cases show as not run. The adaptive-attack report on the injection classifiers, `pipeline/tests/results/adaptive-attacks.{json,md}` (`-web` for the web model), is written the same way, by hand, where the models are downloaded: `uv run python -m pipeline.tests.redteam.adaptive --target doc` (or `--target web`) (pipeline D133); `redteam/test_adaptive.py` checks the harness itself, offline.

## Techniques used here

- **Test pyramid.** Many fast unit tests, fewer integration tests, few e2e tests. Low tiers are fast and point at the broken line; high tiers prove the parts fit but are slow and flakier.
- **Traceability matrix.** Block × tier in `docs/TEST-INDEX.md`, generated, so it cannot drift from the code.
- **Coverage** (`pytest-cov`, `cargo-llvm-cov`). Shows code no test runs. Used to find gaps, never as a percentage target: a line can run without its result being checked.
- **Mutation testing** (`mutmut`, `cargo-mutants`). Plants small bugs and checks a test catches each one; a surviving mutant marks code that is run but not really tested. Slow, so it is a one-off report on the security-critical blocks (PL-GATE, PE-SIGN, PE-POLICY), recorded below ("Mutation testing and coverage").
- **Property-based tests** (Hypothesis, proptest; forge fuzz). State an invariant and let the tool search for a counterexample. Used where hand-picked examples miss cases: parsers, money arithmetic, the gate.
- **Regression pinning.** Every fixed bug keeps a test that names it.
- **Contract tests.** Both sides of an interface agree: `catalog/test_contract.py` and `engine/test_real_engine.py` check pipeline output against the real Rust parser.

## Audit (2026-11-30, branch MVP-testing)

### Baseline (MVP at `1933a46f`, before any change)

| Suite | Result | Notes |
|---|---|---|
| `uv run pytest -rs` | 562 passed, 10 skipped | Skips are the 10 `live` tests. Without tesseract, 3 tests skip and `web/test_browser_check.py::test_visible_content_tables_and_images` **fails** (it OCRs an image but has no tesseract guard) |
| `cargo test --workspace` | 292 passed, 4 ignored | The ignored ones are the live indexer and Sepolia rate tests. `engine/tests/daemon.rs` takes about 220 s |
| `cargo test --manifest-path bridge/Cargo.toml` | 29 passed | Not run by `--workspace`; 9 of them repeat wallet tests compiled in through `#[path]` |
| `forge test` | 52 passed | 4 are fuzz tests |
| `cargo fmt --check`, `cargo clippy -D warnings` | clean | |
| `offchain/tests` (deleted, pipeline D79) | never collected | outside `testpaths` |
| `extension/` | no automated tests | |

Some tests pass when their tool is missing instead of skipping (for example `daemon/sign.rs decrypts_a_foundry_keystore` and `batch/abi.rs add_mandates_calldata_matches_cast` without `cast`), so a green run doesn't prove they ran. Fixing that is part of the audit.

### Mutation testing and coverage (2026-12-01)

One-off runs, not in CI. Mutation testing is slow, so it was limited to the security-critical code.

| Target | Tool | Mutants | Caught | Missed | Follow-up |
|---|---|---|---|---|---|
| `pipeline/gate/release.py` (PL-GATE) | `mutmut` 3, tests in `pipeline/tests/{gate,flows,catalog}` | 1342 | 985 | 357 | 146 of the missed ones only change message text. Of the rest, 15 loosened a real check (a document value in a condition, a malformed condition, an unknown `<ADDR_n>` token, an empty name, part numbers on a single request): `1c25d425` adds tests that catch all 15. The others change error details or are equivalent (same behaviour, for example a `continue` that can't be reached) |
| `engine/src/caps.rs` (PE-POLICY) | `cargo-mutants` 27, `--lib` | 8 | 6 | 2 | Both were `>` → `>=` on the cap boundary: `724d09c6` adds `policy.rs a_payment_exactly_at_a_cap_is_within_it_and_one_wei_more_is_over` |
| `engine/src/policy.rs` (PE-POLICY), `daemon/sign.rs` (PE-SIGN) | `cargo-mutants` | not run | | | Skipped for time: each mutant rebuilds the engine. Next candidates |

Python line coverage (`pytest-cov`, offline suite, 85.1% overall). Code run in a child process (the interpreter, `serve.py` under the wallet) isn't measured, so those files read lower than they are.

| Block | Coverage | Block | Coverage |
|---|---|---|---|
| PL-QLLM | 96% | PL-PLLM | 91% |
| PL-GATE | 94% | FE-AGENT | 85% |
| PL-CAT | 92% | PL-SERVE | 84% |
| PL-ORCH | 92% | PL-INT | 80% |
| PL-CORE | 91% | PL-DEV | 79% |
| | | PL-READ | 68% |

Lowest files: `interpreter/__main__.py` 0% (child-process entry point only) and `readers/paste/terminal.py` 25%.

Rust line coverage (`cargo llvm-cov --workspace`, offline tests, 87.3% overall; `bridge/` is its own workspace and was not measured). Child processes the tests start (the daemon, the wallet) are instrumented too, so they count.

| File | Lines | Not run |
|---|---|---|
| `caps.rs`, `resolve.rs`, `daemon/tags.rs`, `multi/flow.rs`, `multi/send.rs` | 100% | |
| `daemon/sign.rs` (PE-SIGN) | 95% | Error branches |
| `policy.rs` (PE-POLICY) | 95% | Cedar schema, entity and request construction errors |
| `password.rs` (PE-POLICY) | 79% | `create()` and `require_terminal()`: no test checks that the policy password can't be set without a terminal (needs a pty); rare pepper-file errors |
| `batch/chain.rs`, `batch/state.rs` | 66%, 69% | Chain reads that need a live network |
| `batch/calibrate.rs` | 0% | Gas calibration runs only against a real network (`network calibrate`) |
| `engine/src/main.rs` | 0% | CLI entry point; tests call the library |

To rerun, keeping the machine usable (each cargo-mutants job compiles on every core unless capped):

```sh
# Python: in a scratch worktree, add [tool.mutmut] to pyproject.toml with
#   paths_to_mutate = ["pipeline/gate/release.py"]
#   also_copy = ["pipeline/", "pipeline-outputs/", "schemas/", "policy-engine/proto/", "policy-engine/wallet/src/", "policy-engine/bridge/src/"]
#   pytest_add_cli_args_test_selection = ["pipeline/tests/gate", "pipeline/tests/flows", "pipeline/tests/catalog"]
nice -n 19 uv run --with 'mutmut>=3' mutmut run
uv run --with 'mutmut>=3' mutmut results          # survivors only

# Rust: TMPDIR off /tmp (the copies are large); input::tests::shared_examples reads ../pipeline-outputs
cd policy-engine/engine && TMPDIR=~/.cache/mutants-tmp CARGO_BUILD_JOBS=4 nice -n 19 \
  cargo mutants --gitignore=true -j 2 -f src/caps.rs -- --lib -- --skip input::tests::shared_examples

# Coverage
uv run --with pytest-cov pytest --cov=pipeline --cov-report=term-missing
cd policy-engine && CARGO_BUILD_JOBS=6 nice -n 19 cargo llvm-cov --workspace --summary-only -- --test-threads=6   # about 4 min
```
