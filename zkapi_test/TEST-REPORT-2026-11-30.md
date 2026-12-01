# zkAPI end-to-end test on anvil — 2026-11-30 (evening)

Tester: Claude Code session, driving the real wallet TUI through a pty + `pyte` screen
emulator (no tmux on the machine). Wallet: `policy-engine/scripts/demo.sh anvil` via
`~/final_product/zkapi_test/wallet-anvil.sh`, built from branch `MVP-zkapi-panel` **with the two
uncommitted anvil changes** (`server_manager.rs`, `zkapi_admin.rs`). Stack:
`stack/start.sh` reusing the demo's anvil, provider forwarding to Ollama `qwen3:8b`
(`OLLAMA_MODEL=qwen3:8b PROVIDER_EXTRA_MODELS=qwen3:8b`).

**No product code was changed in this session.** Everything below is findings plus
test-only workarounds.

## 1. What was tested and the result

| # | Feature | Result |
|---|---|---|
| 1 | Wallet start with zkAPI mode ON and an unfunded profile | ✅ Turns mode off, shows client's last error line. (Also writes `~/.config/wallet/zkapi-mode.json` = off — shared with the real wallet.) |
| 2 | F7 panel, client stopped | ⚠️ Works, but key hints hidden (issue W1) |
| 3 | First funding (`zkapi-clientd config`, what [F] opens) | ✅ After workaround for C1. $10 → 0.004 ETH note, QR + URI shown, deposit confirmed |
| 4 | [O] turn zkAPI on | ✅ Client + walletd start, panel shows balance, models ✓ |
| 5 | Inference through zkAPI from the pipeline (P-LLM) | ✅ Transport: requests go wallet → clientd → walletd → server → provider; keys issued, reused within 60 s, auto-settled, cost deducted (≈0.0000045 ETH/session) |
| 6 | A payment prompt end to end through zkAPI | ❌ 3/3 failed in the model step (issue P1): 2× `E_SCRIPT_REJECTED`, 1× `E_MODEL_UNAVAILABLE` (schema) |
| 7 | [F] Top up on note #0 | ❌ Blocked (issue W2: `note_id` 0 omitted) |
| 8 | [W] Withdraw on note #0 | ❌ Blocked (W2) |
| 9 | [R] Return public ETH while a note is active | ❌ Refused by client "recover the saved transaction…" (issue W4) |
| 10 | Fresh vault, throwaway profile took note #0, wallet profile got note #1 | ✅ Panel shows "(note #1)" |
| 11 | [F] Top up on note #1: plan display | ✅ Plan correct (withdraw 0.004, add 0.002, deposit 0.006, fee shortfall line) |
| 12 | Esc on the top-up plan | ❌ Leaves the note **reserved**; inference returns 409 `withdrawal_pending` (issue W3) |
| 13 | [F] / [W] after that | ❌ [F] offers a new "Deposit how much ETH?"; [W] fails — no in-panel recovery (W3) |
| 14 | Recovery via upstream `config --menu` → Withdraw (what [M] opens) | ✅ Withdrawal submitted, finalized on chain; 0.004 ETH back on the payment address (public 0.003001 → 0.006995). Asked no policy password (issue S1) |

**Not reached (still to test):** the policy-password `authorize` prompt for zkAPI (never got
to it because of W2/W3), decline/wrong password/lock-out from the panel, in-panel Fund
deposit, Top up step 2, a successful [R] return after withdrawal, Resume deposit/withdrawal/
return, [N] network, [L] log, [S] restart, onboarding step 6.

## 2. Issues found

### Wallet (product code, `policy-engine/wallet/src/`) — real bugs

- **W1 — F7 panel cuts off its own content.** `draw_zk` sizes the box as `lines.len() + 2`
  (`zkpanel.rs` ~line 900) but the paragraph wraps. Any long line (payment address + public
  balance, "Last client line", "In progress" message, quote description) pushes the bottom
  rows out: the key hints (`[O] [F] [W] [R]`, `[N] [M] [L] [S] Esc`), the "Enter: approve…"
  line, "Send X ETH to …", the busy line and error notes all disappear. In practice the user
  often cannot see what to do next or what went wrong. *Fix:* compute height from wrapped
  lines (`Paragraph::line_count(width)`), or shorten rows (e.g. put "public … ETH" on its own row).
- **W2 — note #0 can never be withdrawn or topped up.** The client serialises
  `NoteID uint64 json:"note_id,omitempty"` (`zkapi-clientd/internal/zkapi/address_withdrawal.go:36`),
  so note 0 has no `note_id` field. `quote_withdrawal` (`zkpanel.rs:1006`) treats a missing
  `note_id` as "no note" and fails with the client's status message as the error (reads like
  info, is actually the failure). Same code in the production client. Hits every fresh anvil
  vault; on mainnet/Sepolia only the deployment's first note. *Fix (wallet):* when
  `phase == "ready"` and `private_balance > 0`, treat a missing `note_id` as 0; also show
  "(note #0)". *Or (client):* drop `omitempty`.
- **W3 — quoting a withdrawal/top up is irreversible, and the panel can't recover.** POST
  `/admin/withdrawal/quote` reserves the note (`phase: quoted`), and the client has no cancel
  endpoint. The wallet requests this quote *before* the policy password and lets Esc close
  it. After Esc: inference is blocked (409 `withdrawal_pending`), `zk_fund_label` doesn't know
  phase `quoted` → [F] shows "Fund" and asks for a new deposit, `quote_withdrawal` requires
  `ready` → [W] fails. Only upstream `config --menu` ([M], a GUI terminal) recovers.
  *Fix:* (a) before quoting, warn "this reserves your whole balance and pauses zkAPI until
  the withdrawal finishes"; (b) treat `quoted`/`withdrawal_pending` as "Resume withdrawal"
  (re-quote for the saved destination, then authorize); (c) on Esc of a reserved flow say how to resume.
- **W4 — [R] return is offered while a note is active.** Upstream keeps the confirmed deposit
  in `pending` until a withdrawal starts (`address_withdrawal.go:282`), and
  `ensureAddressReturnAllowed` refuses with "recover the saved transaction before returning
  public ETH". Panel shows that raw text. *Fix:* only offer [R] when there is no active note,
  or explain "Return is for leftover ETH after a withdrawal".
- **W5 — panel status is stale.** After a settlement the panel kept showing the old balance and
  "waiting_settlement" until a key was pressed (known item: no auto-refresh/auto-watch).
- **W6 — old error notes stick.** An error note from a previous action/vault stays under the
  next prompt (e.g. still visible after a stack restart).
- **W7 — [F]/[M]/[N] need a desktop terminal.** They spawn `gnome-terminal`/
  `x-terminal-emulator`. Fine on a desktop; impossible over SSH/headless (and not scriptable).
  Worth a fallback: suspend the TUI and run the command in the same terminal.
- **W8 — zkAPI on/off state is global.** The anvil test wallet writes the real
  `~/.config/wallet/zkapi-mode.json` (it was left ON after the earlier test; this run's start
  turned it OFF). Test runs change the real wallet's setting.

### Pipeline

- **P1 — no constrained decoding in zkAPI mode.** `_zkapi` (`pipeline/core/models.py:124`)
  builds a plain `ChatOpenAI`: schema only in the prompt, no `response_format`, and
  `max_retries=0`. The local path uses Ollama `format=grammar_schema(schema)`. With an 8B
  model behind zkAPI, the planner output failed the schema or the interpreter 3/3 times.
  Mostly a test-setup effect (real zkAPI models are larger), but sending
  `response_format: {type: json_schema, …}` when the provider supports it would help, and
  every failed attempt is still paid for.

### Anvil test build / stack (test-only)

- **C1 — test profile breaks on every stack restart.** `funding/anvil/address-funding.json`
  and `pending-deposit.json` are per *network*, not per deployment; a new vault →
  `withdrawal: payment recovery deployment or native units mismatch; preserve the recovery file`.
  The stack README's claim "client keeps a separate wallet state per run" is only true for
  `zkapi/anvil/<deployment_id>/`. *Workaround used:* `mv funding/anvil funding/anvil.old-…`
  (fake ETH, dead chains). *Fix:* have `stack/start.sh` (or `wallet-anvil.sh`) move
  `funding/anvil` aside when the deployment id changes, and correct the README.
- **C2 — fresh vault always gives the wallet note #0** (→ W2). *Workaround used:* a throwaway
  profile (`/run/user/1000/zk-dummy`) deposits first.
- **C3 — "Transport: direct HTTPS" printed on anvil**, where it is plain loopback HTTP (cosmetic).
- **C4 — `run/e2e_fund.py` (last session) looped forever** because it answered `y`; upstream's
  "Press Enter to continue with this deposit, or type cancel" accepts only Enter/`cancel` and
  re-asks without saying why. Not a product bug; the driver was wrong.
- Fees drift between blocks with 1 s interval mining, so upstream re-asks "Network fees
  increased; review the updated maximum" — expected.

### Security / design notes

- **S1 — zkAPI money moves bypass the policy password outside the panel.** [M] (upstream
  menu) and running `zkapi-clientd config --menu` directly withdraw/return with just Enter;
  the management key + token are readable by the same OS user. The `authorize` gate only
  covers the panel's own flows. Same root as open item "socket access" (option A: client
  under its own OS user).

## 3. Workarounds applied (no code changes)

- `~/.config/zkapi-clientd-anvil/funding/anvil` → moved to `funding/anvil.old-run-2026-11-30T16`
  and later `funding/anvil.old-vault-1796047917` (kept, not deleted).
- Throwaway profile `/run/user/1000/zk-dummy` deposited $1 to take note #0 on vault
  `zkapi-native-eth-anvil-1796048901`.
- Test drivers (scratchpad, session-only): `tui.py` (pty + pyte, control socket in
  `/run/user/1000/tui-*.sock`), `render.py`, `adm.sh` (read-only management GETs).

## 4. Test client vs production client

| | Production (`~/.local/bin/zkapi-clientd`, `zkapi-walletd`) | Anvil test build (`~/final_product/zkapi_test/bin/*-anvil`) |
|---|---|---|
| Source | Orphan branch `zkapi-source` @ `ae9e8653`, built by `install-zkapi-clientd.sh` | Separate clone of the same commit, local branch `anvil-test`, no remote, uncommitted diff (12 files modified + `anvil.go`, `anvil_loopback.go`) |
| Networks | mainnet, sepolia (built-in deployments) | + `anvil` (chain 31337) |
| Deployment | Compiled in, fixed | Read at runtime from `ZKAPI_ANVIL_MANIFEST` (0600, owner-only), changes every stack start |
| Endpoints | HTTPS only, public hosts | Plain HTTP to loopback IPs only (`relay/anvil_loopback.go`) |
| OA verifier / `--require-oa-org-key-source` | Required; walletd checks OA org key-source evidence on leases | Not used; verifier URL is a never-contacted placeholder; walletd accepts plain `openrouter` leases with no OA evidence on 31337 |
| CONNECT proxy | Used by walletd | None allowed on 31337 (refuses if proxy env is set) |
| Server / provider | Real zkAPI server, real OpenRouter models, real price oracle | Local `zkapi serverd` (fixed seeds 0x1/0x2), fake provider → Ollama, fixed ETH/USD feed |
| Money | Real ETH (mainnet) / Sepolia ETH | anvil dev-account ETH |
| Wallet side | `network` mainnet/sepolia accepted | Wallet also needs the uncommitted change accepting `anvil` (`ANVIL = 31337`, verifier not required only there) |
| Profile | `~/.config/zkapi-clientd` | `~/.config/zkapi-clientd-anvil` (wallet-anvil.sh refuses the real one) |
| Everything else | — | Identical: same note/withdrawal/return state machine, management API, key reuse, settlement, `omitempty` note id (W2), no quote cancel (W3) |

So the bugs W1–W8, P1 and S1 also apply to production; C1–C4 are test-build only.

## 5. State left running

- Wallet demo (driver `w`), demo anvil on 8545, stack (provider, feed, indexer, serverd),
  wallet's client + walletd, the `config --menu` driver (`c`, finishing withdrawal
  bookkeeping after finality), dummy profile driver (`d`, exited).
- Wallet anvil profile: note #1 withdrawn on chain, client in `confirming`; payment address
  `0x93CA33C7f2a63Cad64c02007f92dAb5073F3A7a1` holds ≈0.006995 test ETH.
- Demo tmp dir kept: `/tmp/wallet-demo.vyv7Bm` (KEEP=1; daemon.log). Throwaway demo
  passwords were used for keystore and policy password.
- Stop everything: quit the wallet (closes demo + anvil), `~/final_product/zkapi_test/stack/stop.sh`,
  then remove `/run/user/1000/zk-dummy` if wanted.
