# Checklists

Five checklists. Every row must end with a verdict before REPORT.md is written:

| Verdict | Needs |
|---|---|
| `PASS` | Evidence: `file:line`, a test name, or the command and output that shows the control holds |
| `FAIL` | A finding ID from `findings/` (for example `F-ENG-03`) |
| `N/A` | A one-line reason the item can't apply to this system |

Rows can be added when a surface turns out bigger than listed. Rows can't be deleted. A row
left blank is reported as a coverage gap.

| File | Covers |
|---|---|
| `owasp-llm-top10.md` | The P-LLM, Q-LLM, interpreter, release gate, readers, model gateway |
| `smart-contracts.md` | `policy-engine/contracts/` (BatchExecutor, BatchPayer, MandateExecutor, RecurringPayer, RecurringPayment) and the engine's executor runs. `contracts/` was deleted in D131; its rows are answered for the replacement or N/A |
| `stride.md` | Every trust boundary (24 since the extension, indexer and `rate`), six threats each |
| `local-ipc-daemon.md` | Wallet, pipeline child, `engine.sock`, daemon, OS users, Landlock, files on disk, the native host `wallet-host`, the extension, the WebSocket dev bridge, the prompt guard |
| `privacy.md` | Every external party and public data, against the brief's privacy criterion |
