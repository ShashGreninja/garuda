# Plan: the engine as a daemon behind a socket, with a wallet TUI

**Branch:** `f03_engine_refactor` (parent `f03`; was `f03_cli_test`) · **Status:** implemented (2026-11-11); multi-payee, recurring and packaging are next (I38, I39); the real pipeline is I36, I40.

Background: [DECISIONS.md](DECISIONS.md) (D69-D74) · [ARCHITECTURE.md](ARCHITECTURE.md) ("The daemon and `engine.sock`") · [../ENGINE-SOCKET.md](../ENGINE-SOCKET.md) · [../PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md) (3.2, 8) · [INADEQUACIES.md](INADEQUACIES.md) (#40-#44)

## Goal

A CLI-based, AI-assisted wallet: the user types a request, and the next thing they see is the approval card. No sudo, no spool. The engine stays in its own OS user, so nothing the user runs can tamper with its store, history or keys.

## Answers (2026-11-11)

| Question | Answer |
|---|---|
| Who does the isolation defend against? | The LLM. Pipeline code is trusted; the socket admits the user's group; caps are the backstop |
| How does the pipeline reach the engine? | `engine.sock`, JSON lines, one request at a time ([../ENGINE-SOCKET.md](../ENGINE-SOCKET.md)) |
| Passwords on a payment | The keystore password on the approval card, every time (D74). The policy password only over a cap or to loosen policy |
| Where is the key? | Encrypted on disk; decrypted only inside the daemon's signing call, then wiped |
| Admin | Over the socket too; no sudoers rule at all |
| WinSol | Dropped, with the spool (D73) |
| Front end | `wallet` (Rust, ratatui) with a rule-based mock pipeline |
| Packaging | Not in this branch (I39); `setup-engine-user.sh` installs a hardened systemd service, `demo.sh` runs everything on anvil |
| Can the pipeline change config? | Only by proposing a `config` request the user approves (D71) |
| How does the pipeline read data? | `query`, behind a switch that stays on until turned off (D70) |

## Tasks

| Task | Status |
|---|---|
| Merge `f03` (WinSol `serve`), renumber this branch's decisions to D69-D71 | Done |
| `query.rs`, `config.rs`, `input/config.rs`, `payee add` needs the policy password | Done (D69-D71) |
| `engine-proto` crate; workspace at `policy-engine/` | Done |
| `daemon/`: socket, prompts, pay flow, config approval, admin, query | Done (D72) |
| `daemon/sign.rs`: Foundry keystore decryption, in-process signing, signed-transaction check | Done (D74) |
| Remove WinSol, the spool, `next`, `serve`, `pe`, the sudoers rule | Done (D73) |
| `wallet` TUI and mock pipeline | Done |
| `setup-engine-user.sh` + `policy-engine.service`, `demo.sh` | Done (the setup script is not run in CI: it needs root) |
| `tests/daemon.rs` on anvil | Done |
| Groq as the wallet's model for testing (sees everything, dummy data) | Done (D75) |
| Tags, `log`, `tx`, reconcile and clear pending on the socket; hashes recorded before the receipt wait | Done (D76, D77) |
| Several pipeline outputs from one prompt (`sequence`) | Done (D78) |
| Attachments: stored with a payment after approval, text ones read by the model | Done (D79) |
| Tags: an unknown tag is refused; the model suggests a new one and adds it with `tag_add` only if the user agrees | Done (D80) |
| Move recurring, multi-payee, tags, reconcile onto the daemon | Open, I38 (tags, reconcile: D76, D77; multi-payee and BatchPayer batching: D81) |
| Nonce check on clear pending; stop publishing at the first refused transaction | Done (D82) |
| Watchdog for stuck transactions: `speed up`, `cancel`, `watchdog on\|off` | Done (D83) |
| Side panel in the wallet: the card and the history, toggleable | Done (D84) |
| Fix the daemon pentest (BUG-01 to BUG-12 on `policy-engine-daemon-pentest`); re-tested by `exploits/retest_fixes.py` on `policy-engine-daemon-pentest-fixes` | Done (D90) |
| RPM / .deb | Open, I39 |
| Real pipeline in place of the mock | Open, I36, I40 |
| Tell the other branch owners about the shared files and the WinSol removal | Open, I37 |
