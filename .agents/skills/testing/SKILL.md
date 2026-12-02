---
name: testing
description: The testing habit for every commit and every PR in the EthereumFoundation repo. Use whenever code changes (a feature, a bug fix, a refactor, a removal), before proposing a commit with `commit-and-push`, and before opening a PR with `create-pr`. Covers which tests to add and how to tag them (tier, block, regression id), what to run per commit and per PR, regenerating `docs/TEST-INDEX.md`, and the Tests section every PR body needs. The rules and the reasoning are in `docs/TESTING.md`; this skill is the checklist.
---

# Testing (EthereumFoundation repo)

> **`docs/TESTING.md` is the rulebook** (tiers, blocks, tags, commands). **`docs/TEST-INDEX.md` is generated** from the tags in the code: never edit it by hand. Where this skill and TESTING.md disagree, TESTING.md wins; fix this file in the same change.

> **CI fails a PR into MVP** when a test fails, when a tool is missing (`TEST_REQUIRE_TOOLS=1` turns skips into failures) or when the committed index is stale. Run the same checks locally first.

## Per commit

1. **Write or change the tests with the code**, in the same commit:
   - **Bug fix:** a `regression` test that names the bug (a DECISIONS id such as `pipeline D25`, an ISSUES id such as `I48`, a pentest id such as `BUG-04`, or `PR #78`). Check that it fails with the fix reverted.
   - **New function with logic:** a `unit` test.
   - **New path between parts** (a message, a child process, a chain call, a socket): an `integration` test.
   - **New user-visible flow on a front end:** extend the e2e test (`policy-engine/wallet/src/e2e.rs`) or say in the PR why it can't be covered there yet.
   - **Removed feature:** delete its tests. Keep, as `regression`, any test that asserts the removal holds.
   - **Pipeline capability** (intent, tool, reader): also the table in `adding-a-utility` section 7.
2. **Tag every new test** with exactly one tier, and a regression id where it applies (syntax in TESTING.md, "Tagging"):
   - Python: `pytestmark = pytest.mark.unit` per file, or a per-test marker; `@pytest.mark.regression("<id>")`.
   - Rust: in-module `#[cfg(test)]` in `src/` is `unit`; a file under `tests/` starts with `//! tier: integration` (or `e2e`); `// regression: <id>` on the line above `#[test]`.
   - Forge and JS: `// tier: <tier>` at the top; `// regression: <id>` above the test.
   - Block: the path decides it. Add `@pytest.mark.block("...")` or `//! blocks: ...` only when the path says the wrong thing; add a row to `BLOCKS` in `scripts/test_index.py` when you create a new top-level area.
3. **Never hide a failure:** no `importorskip`, early `return` or bare `skip` for something that should exist. Missing tools go through the existing `TEST_REQUIRE_TOOLS` guards.
4. **Run the fast tier for what you touched:**
   ```
   uv run pytest -m "unit or regression" pipeline/tests/<area>
   (cd policy-engine && cargo test -p <crate> --lib)
   node --test extension/tests/*.test.js            # when extension/ changed
   (cd policy-engine/contracts && forge test)       # when contracts/ changed
   ```
   Also run any integration test that sits on the path you changed. Under `policy-engine/`, the `commit-and-push` fmt, clippy and test step still applies.
5. **Regenerate the index whenever a test file changed**, even if only a line moved (the index records line numbers), and stage it in the same commit:
   ```
   uv run scripts/test_index.py
   ```
6. **Report** in the commit proposal: which tests were added, changed or removed, and what ran.

## Per PR

1. **Run every offline tier** on the branch, after merging its base in:
   ```
   TEST_REQUIRE_TOOLS=1 uv run pytest -rs
   cd policy-engine && cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && TEST_REQUIRE_TOOLS=1 cargo test --workspace
   TEST_REQUIRE_TOOLS=1 cargo test --manifest-path bridge/Cargo.toml
   (cd contracts && forge test)
   cd .. && node --test extension/tests/*.test.js
   uv run scripts/test_index.py --check
   ```
   The e2e test needs a free port 8545: stop a running demo first. The only skips allowed are `live` tests. If a suite can't run on this machine, say which one and why in the PR body; CI will still run it.
2. **Live tests** (`PIPELINE_LIVE_TESTS=1 uv run pytest pipeline/tests/live`, `cargo test -- --ignored`) when the change touches a model, a testnet or the indexer path. Say in the body whether they ran.
3. **A `Tests` section in the PR body**, before the `Merger:` line:
   - New, changed and removed tests, by file, with their tier and any regression id.
   - What ran locally (the commands above) and the result.
   - Gaps left on purpose, with the reason (an empty cell in the index's matrix needs one).
4. The real testnet transaction from `create-pr` is separate and still required.
