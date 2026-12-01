# zkAPI anvil end-to-end test: results, fixes and state (2026-11-30 → 2026-12-01)

Tester: Claude Code. The wallet TUI was driven in a pty and its screen read with `pyte`. Results were checked against the client's management API (read-only GETs), `cast balance`, the test provider's log and the engine's prompts. All money is anvil test ETH. Throwaway demo passwords were used, and none appear here.

The work ran in two sessions. Session 1 (2026-12-01, 00:10–01:45) was cut off by the usage limit. Codex worked on the tests in between (reviewed below), then a reboot cleared anvil, the stack and the scratchpad. Session 2 (from 11:40) restarted the stack and resumed with the tests not yet run.

## 1. Product code changes (wallet + pipeline)

All are in `policy-engine/wallet/src/` unless noted.

| ID | Problem | Fix | Where | Tests |
|---|---|---|---|---|
| W1 | F7 panel sized by line count, so wrapped lines pushed key hints and errors out of the box | Height from wrapped rows (`Paragraph::line_count`, ratatui feature `unstable-rendered-line-info`). Hints drawn fixed at the bottom. On a short screen the body keeps its end (prompt, progress, error). Public balance moved to its own row | `zkpanel.rs` `draw_zk`, `wallet/Cargo.toml` | unit (TestBackend 80×40 and 80×14) + live 80×24 |
| W2 | Client omits `note_id` 0 (`omitempty`), so note #0 could not be withdrawn or topped up | `note_id()`: any phase with a note and no `note_id` means #0 | `zkpanel.rs` | unit + live |
| W3 | A withdrawal/top-up quote reserves the note; Esc left inference blocked with no in-panel recovery | Warning at the [W]/top-up prompt. Esc says the balance stays reserved and "[F] resumes it". Phases `quoted`/`waiting_funds` map to [F] "Resume withdrawal" (re-quote saved destination, then password) or "Resume top up" (destination = payment address). [W] to another address while reserved is refused clearly | `zkpanel.rs` | unit + live |
| W4 | [R] offered while a note is open; client refuses | [R] shown and allowed only when the withdrawal phase is `no_note`/`complete` and no deposit is pending; otherwise "withdraw it first" | `zkpanel.rs` `return_allowed` | unit + live |
| W5 | Panel status stale until a key press | Refresh every 5 s while F7 is open (was 15 s), one fetch at a time | `zkpanel.rs` | live |
| W6 | Old error notes stuck | Note cleared on panel open and on any new action key | `zkpanel.rs` | live |
| W7 | [F]/[M]/[N] needed a desktop terminal | No `DISPLAY`/`WAYLAND_DISPLAY` or no known terminal: run `zkapi-clientd config …` in the wallet's own terminal (TUI already suspended), then "Press Enter" | `server_manager.rs` `run_config_here` | live |
| W8 | `zkapi-mode.json` shared by the real and the test wallet | With `ZKAPI_CLIENTD_CONFIG_DIR` set, the mode is saved in `zkapi-mode-<fnv64>.json` | `zkapi.rs` | unit + live |
| P1 | zkAPI mode sent the schema only in the prompt | `_zkapi` sends `response_format: json_schema` (from `grammar_schema`) through `extra_body` | `pipeline/core/models.py` | pytest routing 7/7 + live (provider log) |
| S1 (partial) | [M] opened upstream's menu, which moves money with only Enter | [M] asks the policy password (`authorize`, "open the zkAPI wallet menu") first, then "Approved. Enter: open…". Running `zkapi-clientd config --menu` outside the wallet still bypasses it (needs the client under its own OS user, an architecture change, not done) | `zkpanel.rs` | unit + live |
| **W9** | Upstream quotes live exactly 30 s, but the panel only asked for the password if a quote had more than 30 s left, so every Enter re-quoted and **no panel money move (Fund, Withdraw, Return, Top up) could ever be approved** | Password asked on the shown quote. After it, a **fresh quote** is fetched and approved at once if it is the same move (kind, chain, contract, payment address, amount, note, destination) and covered, with a fee ≤ approved fee +25% (`checked`). Otherwise it is shown again with the reason (`ZkEv::Changed`). Top-up step 2: one Enter re-quotes and deposits. Unused `Quote.expires_at` removed. Test mocks now use 30 s quotes like upstream | `zkpanel.rs`, `zkapi_admin.rs` | unit (`a_fresh_quote_is_approved_only_for_the_same_move_and_a_close_fee`) + **verified live** |
| **W12** | Bug in the W9 fix: "return all" re-quoted the exact old amount, and fee drift of a few wei made it short, so it was never approvable. The tiny shortfall showed as "Send 0 ETH" | `Flow::Return(Quote, bool all)`: re-quote "all" and accept an amount lower by at most the allowed fee rise (`checked_amount`). `eth_shown()` prints "less than 0.000001" instead of 0 (fees, shortfalls) | `zkpanel.rs` | unit (`tiny_amounts_are_not_shown_as_zero` + return-all cases). **Not yet re-run live** |

Also: the anvil network is accepted by the wallet (`zkapi_admin::ANVIL = 31337`; verifier not required only there), in `server_manager.rs` and `zkapi_admin.rs`.

Checks after the last change: `cargo fmt --check` clean, `cargo clippy --workspace --all-targets -D warnings` clean. `cargo test -p wallet`: 121 passed, 1 ignored, 1 failed. The failure is the known, unrelated `helper::tests::the_install_must_be_owned_and_not_writable` (the checkout dir is group-writable on this machine). `uv run pytest pipeline/tests/core/test_zkapi_routing.py`: 7 passed.

The W12 fix and the W9 test update are **not committed** (made after commit `636f7ad5`).

## 2. Test-setup changes (not product)

- **Test provider** (`zkapi_test/provider/provider.py`; backup `provider.py.bak-2026-12-01`):
  - lists every installed Ollama model (adds `gemma4:e2b`);
  - answers a request for an installed model with that model (before, every request was answered by one model);
  - logs `chat requested=… ollama=… response_format=…`.
- **Major finding in the old provider:** Ollama's OpenAI endpoint ignores `num_ctx` and cut **every prompt to 4095 tokens**. The planner prompt is about 9.3k tokens, so every planner call in the earlier anvil runs was truncated. That largely explains the old P1 result (3/3 failures). The provider now calls the native `/api/chat` with `num_ctx` 16384 and the schema as `format`.
- **Test profile:**
  - `~/.config/zkapi-clientd-anvil/funding/anvil` moved aside to `anvil.old-run-2026-11-30T20` and `anvil.old-run-2026-12-01T00` on each new chain (C1). Nothing was deleted.
  - After the move into `final_product/zkapi_test/`, `config.json`'s `zkapi.binary` and `zkapi.proof_setup_dir` still pointed at `~/zkapi-anvil-test/…` ("companion is not installed"). They were repointed to `~/final_product/zkapi_test/…` (backup `config.json.bak-2026-12-01-paths`).
- `zkapi_test/run/` added to `.git/info/exclude` (local only). The stack now writes keys and databases there.
- The test wallet used its own `XDG_CONFIG_HOME` (scratchpad) so `~/.config/wallet` (models, mode) was never touched. Checksums were verified unchanged.

## 3. Review of Codex's work between the sessions

| Change | Verdict |
|---|---|
| `zkapi-walletd/crates/zkapi-clientd/src/oa_withdrawal.rs`: confirmation RPC allows `http` only on chain 31337 with a loopback IP | **Correct and well scoped.** Found the real reason the withdrawal stuck at `confirming` on anvil (C5, test build only). Its test covers the right cases. **Verified live** in session 2: the panel withdrawal passed `confirming` to `complete` |
| `zkapi-clientd/cmd/zkapi-clientd/configured_runtime.go`: let the anvil client start while a withdrawal is reserved | **Wrong direction.** It makes the test build differ from production and hides W10. Never built. Recommend discarding (patch saved: scratchpad `codex-staged-2026-12-01.patch`). The discard was blocked by permissions and is left for the user |
| `configured_runtime_test.go` | **Does not compile** (`go vet`: positional struct rows missing the new field), as Codex's report admits |
| Report `zkapi_test/TEST-REPORT-2026-12-01.md` | Accurate about its own work. The file name it quoted (`ZKAPI-ANVIL-SESSION-2026-12-01.md`) does not exist |

**Repository concern (not made by Claude):** commit `636f7ad5 "tests_done_so_far"` is **pushed** to `origin/MVP-zkapi-panel`. Besides the product changes it contains:
- ~65 MB of binaries (`zkapi-clientd-anvil`, `zkapi-indexerd`, two `zkapi-walletd-anvil`);
- `provider.py.bak-2026-12-01`;
- `zkapi_test/source` as a submodule gitlink with no `.gitmodules`.

AGENTS.md says the repo holds no zkAPI source or binaries. History was not rewritten; that is the user's decision.

## 4. Test results

### Session 1 (chain 1)

| # | Test | Result | Evidence |
|---|---|---|---|
| setup | First funding via [F] → upstream `config` in the wallet's terminal (W7) | PASS | $10 → 0.004 ETH, note #0 |
| model | Model switching, planner and extractor, qwen3:8b ↔ gemma4:e2b | PASS | header, F7 ✓, `models.json`, provider log `requested=X ollama=X` for each switch |
| pay | `pay kabir 0.01` via zkAPI (qwen3:8b) | PASS | card → approved → sent on anvil |
| pay | `pay rahul 0.01` via zkAPI (gemma4:e2b) | PASS | card → declined cleanly |
| doc | Invoice with qwen3:8b for both roles, prompt says a doc is attached | zkAPI PASS, extraction FAIL | planner read `$doc3`; Q-LLM called through zkAPI (918 tokens); extractor dropped the payee → `E_DOCUMENT`, nothing paid (model quality). With gemma4 or without naming the doc, the planner asked "which document?" |
| A1 | Panel content | PASS | running, anvil, ON, note #0, address, public, models ✓; client status has no `note_id` (W2) |
| A2/W5 | Balance updates without a key press | PASS | updated at settlement (~60 s) |
| C9 | Inference billing | PASS | key issued/used/deleted; −7466 gwei = $0.0187, equal to provider cost $0.018664 |
| A3/W1 | 80×24 terminal | PASS | wrapped 2-line error + both hint rows visible; W3 warning visible |
| A4 | [L] log | PASS | cosmetic: client line drawn above the newest panel line |
| A5/W6 | Old error cleared | PASS | gone after reopen |
| B6 | [O] off/on | PASS | off: client + companion stopped, prompt ran on local Ollama, 0 zkAPI calls; on: running again |
| B8/W8 | Mode file per profile | PASS | only `zkapi-mode-<hash>.json` changed; real config checksums unchanged |
| no-fallback | Client killed while ON | PASS | "stopped unexpectedly"; prompt → HTTP 503, no fallback |
| B7 | [S] restart | PASS | running again |
| C11 | Model not offered (`fake-model:1b`) | PASS | F7 "✗ not offered"; prompt → HTTP 400, never reached the provider |
| W4 | [R] while a note is open | PASS | hidden / refused |
| D14 | [W] quote on note #0 | PASS | quote shown; reserves immediately |
| W3 | Esc after quote | PASS | "stays reserved… [F] resumes it"; client `quoted` |
| D14b | Inference while reserved | PASS | HTTP 409, no fallback |
| D15 | [W] to another address while reserved | PASS | "already reserved; [F] resumes it" |
| W9 | Enter on quote | **BUG FOUND** | re-quoted forever, password never asked → fixed (above) |
| H22 | [M] policy password | PASS | engine card with wallet-built lines; decline → "not approved (declined)"; wrong → "2 of 3 attempts left"; correct → menu opens in the same terminal |

### Session 2 (chain 2, after reboot)

| # | Test | Result | Evidence |
|---|---|---|---|
| D16 | Withdraw, password declined | PASS | "not approved… (declined)"; dev 9 unchanged |
| D17 | Withdraw, wrong password | PASS | "2 of 3 attempts left"; dev 9 unchanged |
| D18 | Withdraw, correct password (W9 live) | **PASS** | original quote long expired; fresh quote approved → `complete`; dev 9 **+0.004000000 ETH exactly**; "the private note is closed" |
| E19 | [R] return 0.0002 ETH to dev 8 | PASS | dev 8 **+0.0002 ETH exactly**; "The public ETH was returned." |
| E19b | [R] return all | **BUG FOUND (W12)** | re-quote short by a few wei, shown as "Send 0 ETH" → fixed; **live retest pending** |
| G21 | Top up: quote → Esc → "Resume top up" → plan → password card | PASS so far | Esc → "Not approved… [F] resumes it"; label "Resume top up"; plan "withdraw 0.004 → deposit 0.006 (0.004 back + 0.002 new)"; password card lines correct. **Stopped at the password card** (user asked to stop) |

### Not run yet

- G21 rest: steps 1–2 after the password, and one password only.
- E19b live retest of return-all.
- F20: Fund from the panel (needs a running client with no note).
- H23: [N] network.
- H24: lock-out.
- I25: onboarding step 6.
- J26: wallet restart with a balance.
- W11 diagnosis.

## 5. Findings still open (not fixed)

- **W10:** the client refuses to start while a withdrawal is reserved. After a wallet restart zkAPI turns off, and recovery is only through upstream's menu.
- **W10b:** in that state [F] opens plain `config`, which refuses ("run config --menu and choose withdraw"). The panel should point to [M].
- **W11:** `config --menu` → Withdraw failed twice at approve ("withdrawal was not confirmed") when **launched from the wallet** (W7 same-terminal path). The same step succeeded when `config --menu` was started directly. Cause not found.
- **W13:** after withdrawing everything, a wallet restart leaves zkAPI off (the client won't start with no balance), so leftover public ETH can't be returned from the panel; only via [M].
- **UX:**
  - The chat shows only "HTTP 409" when inference is paused by a reserved withdrawal.
  - The "In progress" row shows upstream CLI wording ("Run zkapi-clientd withdraw…").
  - [W] is shown while the client is stopped.
  - The fee shows "about 0 ETH" on anvil (fixed by `eth_shown` in the W12 change, not yet seen live).
- **Planner timeout:** in zkAPI mode, when the provider row is "ollama", the planner uses the local 60 s timeout. qwen3:8b timed out once at 66 s and that call was still billed.
- **C5 (test build):** walletd's confirmation RPC accepted only HTTPS. Fixed by Codex for 31337 loopback.

## 6. Mistakes made while testing

- A driver timing slip sent `m` + the throwaway demo password as a chat message (`mdemo-ks-1`). zkAPI was off, so it reached only local Ollama. The drivers now check that the F7 panel or password card is on screen before typing.
- An earlier keystroke batch sent `pay the invoice in $doc1` even though the user interrupted that command.

## 7. State left running (session 2)

- **Processes:** anvil (block ~1000+), zkAPI stack (provider, feed, indexer, serverd), and the new wallet build in driver `w2` with zkAPI ON.
- **`demo.sh` (pid in scratchpad `demo.pid`) is SIGSTOPped** so anvil survives the wallet restart. `kill -CONT` it before stopping, or it won't clean up.
- **Wallet screen:** the top-up policy-password card is open. Nothing has been typed into it.
- **Client:** note #1 (0.004 ETH) is **reserved** (`quoted` to the payment address `0x1288…3Fe9`); inference is paused until the top up is approved or resumed. Stale return quote in phase `quoted`. Public balance ~0.00028 ETH.
- **Stop everything:**
  1. `kill -CONT <demo pid>`;
  2. quit the wallet (`/quit`; demo.sh then stops anvil and the daemon);
  3. `~/final_product/zkapi_test/stack/stop.sh`.
- **Demo dir:** `/tmp/wallet-demo.SKO7dZ` (KEEP=1).
