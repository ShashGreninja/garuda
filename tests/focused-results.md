# Focused verification

These checks ran on the submission copy. See [results.json](results.json) for the full offline profile and its blocked suites.

| Check | Environment | Outcome |
|---|---|---|
| Pipeline turn, web and paste, and release-gate tests | WSL Ubuntu | 136 passed |
| Browser extension JavaScript tests | Node on Windows | 58 passed |
| Test report runner unit tests | WSL Ubuntu | 7 passed |
| Rust bridge install ownership and permissions regression | WSL Ubuntu on the Linux filesystem | Passed. The same case failed on the Windows-mounted checkout because its permissions appeared writable by other users. |

To repeat the focused checks, run these commands from the submission root. Set up the Python environment as described in the [test instructions](README.md).

```sh
(cd source && uv run --no-sync pytest -q pipeline/tests/flows/test_turns.py pipeline/tests/flows/test_web_and_paste.py pipeline/tests/gate/test_release.py)
node --test 'source/extension/tests/*.test.js' 'source/extension/tests/*.test.cjs'
uv run --no-project python -m unittest discover -s tests
(cd source && cargo test --locked --manifest-path policy-engine/bridge/Cargo.toml --bin wallet-host the_install_must_be_owned_and_not_writable)
```
