# policy-engine daemon: pentest

Authorized security review of this repository's own code, run on a throwaway local chain.
Nothing here touches Sepolia, mainnet, a real keystore or a real store. Bugs that survived
validation are in [`../bugs.md`](../bugs.md); working proofs are in [`../exploits/`](../exploits/).

## Scope

In scope (branch `policy-engine-daemon`; the findings were reproduced on `3e0b1ee`, the D83
watchdog commit, and `d5b3546` adds only the wallet side panel):

| Piece | Files |
|---|---|
| Daemon, socket, prompts | `policy-engine/engine/src/daemon/{mod,conn,pay,batch,sign,watch}.rs` |
| Protocol types | `policy-engine/proto/src/lib.rs` |
| Request parsing, caps, policy | `engine/src/input/*`, `caps.rs`, `policy.rs`, `store.rs`, `resolve.rs`, `config.rs` |
| Queries and history | `engine/src/query.rs`, `storage.rs`, `log.rs` |
| Chain calls and signing | `engine/src/cast.rs`, `batch/*`, `multi/{plan,settings}.rs` |
| Deployment | `policy-engine/scripts/{policy-engine.service,setup-engine-user.sh}` |
| Client that answers prompts | `policy-engine/wallet/src/*` (only where the daemon's output reaches a terminal) |

Out of scope: `pipeline/` (not on this branch), the Solidity contracts' own logic, Foundry
and SQLite themselves, and host-level attacks (root, sudo, kernel).

## Authorization and stop rules

The engine is the wallet's signing process; this review was authorized by its owner on
their own checkout. Every run used `anvil` with Sepolia's chain id and the daemon's own
`--network sepolia` + `POLICY_RPC_URL`, so no public network, no real funds and no real
keystore was involved. Findings that need file access as the engine's OS user are excluded:
that is INADEQUACIES #1, not a bug.

## Threat model

| Actor | Access | Goal |
|---|---|---|
| **Untrusted pipeline** (the realistic attacker: model output becomes a request) | a `pe-clients` process, i.e. the user's own uid; can open `engine.sock` and send any line, answer its own prompts, and read anything the engine answers | move money without the keystore password, loosen caps without the policy password, read what it shouldn't, or deny service |
| Another local user | nothing (socket is 0660, dir 0750) | none |
| A person at the wallet | types passwords, reads the card | not to be tricked by the card or the prompts |

The daemon is the only process with the keystore and the store; its availability is part of
the security goal (a dead engine cannot refuse a payment, and cannot approve one either).

## Attack surface

1. `engine.sock` line framing and the JSON message set (1 MiB lines, `hello`/`submit`/`sequence`/`query`/`admin`/`answer`).
2. The prompt/answer state machine (who may answer what, tries, timeouts).
3. Request parsing and resolution: names, addresses, amounts, tags, attachments, payer lists.
4. Caps: per-transaction, rolling weekly, the ledger, batches and sequences.
5. `query sql`: the model writes the SQL, so the sandbox is an untrusted-code boundary.
6. Keystore import and decryption (`payer_add`, `sign.rs`).
7. Anything the engine writes: `store.json`, `settings.json`, `batch.json`, the history DB, attachments, its log.
8. Resource use per request and per connection.
9. The prompt write path (prompts and `busy` replies go out while the request holds `Ctx::busy`; there is no write timeout).
10. The D83 watchdog, `speed_up`/`cancel` and the new `broadcasts` table (signed replacements, the `stuck` prompt, the `watchdog` setting, reconcile-by-broadcast).

## Method

For each surface: try the abuse, keep what produced a real effect on this build, and
re-run the control (`pentest_smoke.py`) so a broken harness cannot look like a bug. Each
script prints `FINDING` (attack worked) or `held`/`ok` (control held), then a summary.
`../exploits/` has the minimal proof per finding.

```sh
cd policy-engine && cargo build --workspace          # the scripts drive target/debug/policy-engine
cd .. && .venv/bin/python3 tests/pentest_smoke.py     # control: one payment must go through
for t in tests/pentest_*.py; do .venv/bin/python3 "$t"; done
```

Needs `cast`/`anvil` (Foundry 1.9.0 here) on `PATH` or in `~/.foundry/bin`. Each script
starts its own anvil on a free port and its own daemon under a temp `HOME`, so runs do not
interfere. Three scripts deliberately run the daemon with a low `ulimit` (`-v` for memory,
`-n` for descriptors) to make a resource failure deterministic instead of an OOM kill of the
host.

## Results

| # | Check | Script | Result |
|---|---|---|---|
| 1 | Untrusted keystore parameters drive an unbounded scrypt allocation; the daemon aborts | `pentest_dos.py` | **found** (BUG-01) |
| 2 | `query sql` can allocate ~1 GB per query, and queries run concurrently | `pentest_dos.py` | **found** (BUG-02) |
| 3 | One thread per connection, unbounded; a failed spawn panics the accept loop | `pentest_flood.py`, `pentest_accept.py` | **found** (BUG-03) |
| 4 | Password attempts are unlimited (3 per request, forever) | `pentest_auth.py` | **found** (BUG-04) |
| 5 | `accept` errors retry with no backoff; fd exhaustion stops serving accepted clients | `pentest_accept.py` | **found** (BUG-05) |
| 6 | The request `id` is written to the engine's log unescaped (log forging, terminal escapes) | `pentest_protocol.py` | **found** (BUG-06) |
| 7 | The SQL sandbox refuses column-less table scans, so `count(*)` is refused | `pentest_query.py` | **found** (BUG-07) |
| 8 | Over-cap payment needs the policy password; a wrong one sends nothing | `pentest_auth.py` | held |
| 9 | Caps hold across two overlapping requests (the second sees the first) | `pentest_auth.py` | held |
| 10 | Caps hold between steps of one `sequence` | `pentest_auth.py` | held |
| 11 | The approval card is built from resolved data; the signed bytes are checked against it | control + code review (`sign.rs:224`) | held |
| 12 | `sequence`/`submit` refuse 0 or 9 steps, 9 files, empty files, path-like names | `pentest_protocol.py` | held |
| 13 | Write, DDL, `ATTACH`, `VACUUM`, `pragma_*`, `json_each`, `readfile`, `load_extension`, `sqlite_master`, `attachments`, `meta` | `pentest_query.py` | held |
| 14 | Reads are refused (`refused`) for every `query` kind while `pipeline_reads` is off | `pentest_query.py` | held |
| 15 | 1 MiB framing: one byte over refused, exactly 1 MiB parsed, connection survives | `pentest_protocol.py` | held |
| 16 | 20k-deep JSON, bad UTF-8, non-object lines, duplicate keys: refused, no crash | `pentest_protocol.py` | held |
| 17 | `answer` with no prompt / for another prompt / wrong kind | `pentest_protocol.py` | held |
| 18 | Reflected control characters reach a terminal | `pentest_reflect.py` | not reachable today (see below) |
| 19 | One client that stops reading blocks the daemon's lock unboundedly (no write timeout) | `pentest_lock.py` | **found** (BUG-08) |
| 20 | `payer_add` writes a padded ~900 KiB keystore per request, with no policy password | `pentest_state.py` | **found** (BUG-09) |
| 21 | `watchdog off` needs no password, persists, and suppresses the stuck prompt | `pentest_watchdog.py` | **found** (BUG-10) |
| 22 | A non-ASCII `since`/`until` panics the query handler | `pentest_robustness.py` | **found** (BUG-11) |
| 23 | The first caller on a fresh store chooses the policy password; the user is locked out | `pentest_robustness.py` | **found** (BUG-12) |
| 24 | The new `broadcasts` table stays out of the SQL sandbox | `pentest_watchdog.py` | held |
| 25 | A declined speed-up/cancel saves nothing; `stop` leaves the payment unknown | `pentest_watchdog.py` | held |
| 26 | `speed_up`/`cancel` refuse a hash the daemon never sent | `pentest_watchdog.py` | held |

## Dropped candidates (no realized impact on this build)

- **Reflected terminal escapes.** `query tx` echoes the caller's hash into `done.message`
  verbatim (`query.rs:125`), escapes included. The wallet draws that message, but its input
  path cannot carry a control byte (crossterm reports ESC as the Escape key, not a
  character), and the mock pipeline is the only source of requests today. Keep it in mind
  for I36: a real pipeline will send queries the user did not type, and a client that
  prints `message` raw would then execute them. Hardening: escape `message` in the client,
  or validate the hash in `query.rs` the way `cast::parse_hash` does.
- **Gas ceiling vs. the Amsterdam fork.** With `anvil --chain-id 11155111` and anvil's
  default fork, a plain transfer estimates 204,600 gas, over
  `cast::MAX_PAYMENT_GAS = 100_000` (`cast.rs:56`), so every payment would be refused. The
  live Sepolia node still estimates 21,000 today, so this is a future-fork break, not a
  current bug; it is why the harness pins `--hardfork Bpo1`.
- **A client can hold the daemon's single state-changing lock for 10 minutes** by never
  answering a prompt (`PROMPT_TIMEOUT`, `conn.rs:14`). Documented as INADEQUACIES #42. True,
  but BUG-08 is stronger: a client that *stops reading* blocks `write_all` while the lock is
  held, and there is no write timeout, so that hold is unbounded rather than 10 minutes.
- **`Ready` lists payer names** before `hello`'s caller proves anything. Names only, and the
  wallet needs them for its UI; no addresses, no caps.
- **Corrupt `settings.json`/`batch.json` stops multi-payee payments.** Availability at most,
  and it needs write access as the engine user (INADEQUACIES #1).
- **`import_legacy` rows have no nonce**, so `clear_pending` offers "not paid" for a legacy
  pending payment whose nonce may still be unused, contrary to D82. Requires an old
  `store.json` with a pending entry; the user still confirms and types the policy password.
