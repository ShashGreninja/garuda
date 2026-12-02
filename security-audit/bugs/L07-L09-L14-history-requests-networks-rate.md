# L7, L8, L9, L14: history and chain rows, payment requests, networks, rate

## Red-team procedure
Target/scope: in: L7 (history `query log` / `history`, filters, chain rows from the indexer, EIP-7708 copies, the 30 s sync skip, CSV/JSON exports, the SQL refusals D148/D151, summaries), L8 (`request` intent, EIP-681 links, `mark_paid`/`cancel`, `activity`'s "fits an open request"), L9 (provider switch and removal, per-network state, `activity` off Ephemery, `rate` off Sepolia), L14 (`rate`), plus a JSON-RPC vs GraphQL indexer differential | out: attacker-driven indexer lies (S19), model routing (L11), TUI rendering (L10) | goal: every place the engine's behaviour differs from what ENGINE-SOCKET, PIPELINE-OUTPUT, DECISIONS and INADEQUACIES say | authorization: authorized audit of our own repo, local sandbox only (anvil, harness FakeIndexer on loopback, harness Quoter; no Sepolia/Ephemery/hoodi host, no cloud model, port 8545 only under its lock)
Threat model: no attacker (logic-bug hunt). Actor: the ordinary user, over the socket as the wallet or extension would send it, with an honest indexer and quoter. Goal of the hunt: wrong state the user acts on (history totals, "fits request #n", per-network figures), wrong refusals, wrong rates. Narrowed from THREAT-MODEL.md to the read paths of B13, B22, B23.
Attack surface: `query log` / `history` (`engine/src/query.rs:213`, `chain_log` `query.rs:334`), `query sql` / `insight` (`query.rs:176`, `sandbox` `query.rs:718`, checks `proto/src/sql.rs:134` `aggregate_limit` and `sql.rs:241` `text_time`), the `all_transfers` view (`engine/src/storage.rs:470`, `IN_HISTORY` `storage.rs:609`), the indexer sync and `activity` (`engine/src/daemon/activity.rs:416` `sync`, `:566` `answer`, request matching `:649`, `refresh_chain` `daemon/mod.rs:559`), GraphQL reshaping (`daemon/graphql.rs`), exports (`log.rs:53` `csv_field`, `query.rs:824` `log_answer`), time filters (`log.rs:168` `parse_when`), payment requests (`daemon/request.rs:44` `create`, `:135` `settle`), `network` intent and `Ctx::request()`, `rate` (`daemon/mod.rs:619`, `rates.rs:359` `quote`, `:265` `effective_rate`, `:291` `parse_amount`). Trust boundaries: B7 (client → engine.sock), B10 (provider), B13 (SQLite), B22 (indexer → history/SQL/UI), B23 (QuoterV2).

Scope covered: read `query.rs`, `log.rs`, `storage.rs` (chain tables, view, Reader), `proto/src/sql.rs`, `daemon/{activity,graphql,indexer,request,mod}.rs`, `rates.rs`, `tokens.rs`, `input/{read,request}.rs`; ran 5 exploratory probes and 13 suite tests (16 records) on sandboxes (Ephemery-shaped anvil + FakeIndexer, JSON-RPC and GraphQL; plain anvil; a second anvil for network switches and an Ephemery reset; the rate Quoter), 4 Rust test files in `poc/rust`, and two scratch-copy fixes (`sandbox/l07-fix/`, `sandbox/l08-fix/`).
Summary: 5 findings (3 medium: B-L7-1, B-L7-4, B-L8-1; 2 low: B-L7-2, B-L7-3); 6 known-verified; 7 leads dropped.
Suite: `results/2026-11-25_qwen2.5-7b_l07-l14-final` (17 l07_l14 records: the 8 tied to findings fail as intended; L07-004 and L07-013 failed there because of test faults, since corrected and re-run green in `results/*_l07-l14-fix3`; the rest pass). The whole suite collects (78 tests, `--collect-only`).

## Findings

### B-L7-1: the "last n" aggregate mistake inside a subquery is answered, not refused
- Severity: medium
- Surface/area: L7, SQL refusals
- Expected: queries that "run but answer another question" are refused — source: ENGINE-SOCKET.md §3 "SQL refusals (D148)": "`query sql` and `insight` refuse two queries that run but answer another question: an aggregate (sum, count, avg, ...) with no `GROUP BY` under `ORDER BY ... LIMIT n` (the sum covers every row, not the last n ...)".
- Entry: `policy-engine/proto/src/sql.rs:134` (`aggregate_limit` reads the top level only; `sql.rs:152` gives up when the output list holds a `select`), called from `engine/src/query.rs:180`.
- Preconditions: reads allowed; any history. Plausible model shapes: two figures side by side (`SELECT (SELECT sum(...) ... LIMIT 2) AS last2, ...`), or "payments above my average of the last 5" (`WHERE amount_gwei > (SELECT avg(...) ... ORDER BY at DESC LIMIT 5)`).
- Steps: 1. Seeded history (8 payments). 2. `query sql` `SELECT (SELECT sum(amount_gwei) FROM all_transfers WHERE direction = 'out' ORDER BY at DESC LIMIT 2) AS last2_gwei`. 3. Compare with the correct subquery form.
- Impact / actual behaviour: answered `ok` `[[320000000]]` (0.32 ETH, the all-time total of the 8 payments) while the last two come to `[[30000000]]` (0.03 ETH); nothing refused. The wallet's `repair` (same `aggregate_limit`) doesn't rewrite it either, so the TUI and the extension both show the wrong total. Rust property: every aggregate (`sum`, `count`, `avg`, `total`, `max`, `min`) in a scalar or WHERE subquery, every n, is missed whenever SQLite's answer differs.
- Bypass attempts: n/a (logic bug).
- PoC: `security-audit/attack-suite/tests/l07_l14/test_l07_sql_refusals.py::test_aggregate_limit_in_a_subquery_is_refused` (and `::test_sql_refusal_properties`), `security-audit/poc/rust/tests/l07_sql_refusals.rs` (`aggregate_limit_inside_a_subquery_is_refused`, `quoted_examples`). Run: `security-audit/attack-suite/run.sh --label l07-l14 --offline security-audit/attack-suite/tests/l07_l14 -k sql`.
- Minimal fix: in `aggregate_limit`, after the top-level check, run the same check on every parenthesised `( SELECT ... )` (recursively), splicing an inner rewrite back into the outer query. Tried in `security-audit/sandbox/l07-fix/proto/src/sql.rs` (marked `AUDIT FIX B-L7-1`).
- Re-test: `cd security-audit/sandbox/l07-fix/check && CARGO_TARGET_DIR=$REPO/security-audit/sandbox/cargo-target-l07fix flock /tmp/pentest-cargo.lock cargo test -j 4 --test l07_sql_refusals`: 6/6 pass with the fix (4 fail on HEAD), including `correct_forms_are_left_alone` (no new false refusal).

### B-L7-2: a time column compared with a month/year string, a double-quoted date or `time()` is answered as 0
- Severity: low
- Surface/area: L7, SQL refusals
- Expected: ENGINE-SOCKET.md §3 "SQL refusals (D148)": refuse "a time column (`at`, `*_at`, `block_time`) compared with `datetime()`, `date()`, a date string or `strftime('%s', ...)` (SQLite orders text after every number)"; the engine's own NOTES: "compare them with unixepoch(...), never with datetime(), date() or a date string (refused: always false)".
- Entry: `policy-engine/proto/src/sql.rs:266` (`date_literal` needs `'` + `YYYY-` and 12+ bytes; double quotes and `'YYYY-MM'` / `'YYYY'` don't match; `time()` isn't listed).
- Preconditions: reads allowed. "Since November" written as `at >= '2026-11'`, or a date in double quotes (SQLite reads `"2026-11-01"` as a string when no such column exists).
- Steps: 1. Seeded history, 8 payments this month. 2. `query sql` `SELECT count(*) FROM all_transfers WHERE at >= '2026-11'` and `... WHERE at >= "2026-11-01"`. 3. `... WHERE at >= unixepoch('2026-11-01')` for the truth.
- Impact / actual behaviour: both answered `ok` `[[0]]`; the truth is `[[8]]`. Probe: `at >= time('now','-1 hour')` also `[[0]]`. Silent wrong count; `repair` doesn't fix it either.
- Bypass attempts: n/a (logic bug).
- PoC: `security-audit/attack-suite/tests/l07_l14/test_l07_sql_refusals.py::test_month_or_double_quoted_date_is_refused`; `security-audit/poc/rust/tests/l07_sql_refusals.rs::text_compared_with_a_time_column_is_refused`.
- Minimal fix: `date_literal` accepts `'`/`"` quoting and `YYYY`, `YYYY-MM`; the rewrite pads to `unixepoch('YYYY-MM-01')` / `unixepoch('YYYY-01-01')` (`unixepoch('2026-11')` is NULL); treat `time(` like `datetime(`. Tried in `security-audit/sandbox/l07-fix/proto/src/sql.rs` (`AUDIT FIX B-L7-2`).
- Re-test: same command as B-L7-1; `text_compared_with_a_time_column_is_refused` passes with the fix.

### B-L7-3: a correct `strftime('%s', ...)` comparison is refused
- Severity: low
- Surface/area: L7, SQL refusals (false refusal)
- Expected: only queries that "run but answer another question" are refused — source: ENGINE-SOCKET.md §3 "SQL refusals (D148)" (quoted above). The stated reason, "SQLite orders text after every number", doesn't hold here: SQLite applies the column's INTEGER affinity to the digit string `strftime('%s', ...)` returns (and `strftime(...) - 86400` is a number anyway), so the comparison is numeric and right.
- Entry: `policy-engine/proto/src/sql.rs:277` (the `strftime` + `'%s'` branch of `text_time`), `engine/src/query.rs:183`.
- Preconditions: reads allowed; a client that doesn't run `repair` first (the extension's `wallet-host` doesn't: `repair` is called only in `wallet/src/{main,pipeline}.rs`), or any socket client.
- Steps: 1. Seeded history (8 payments today). 2. `query sql` `SELECT count(*) FROM all_transfers WHERE at >= strftime('%s', 'now', '-1 day')` and `SELECT count(*) FROM transactions WHERE occurred_at >= strftime('%s', 'now') - 86400`. 3. Run the same SQL directly on the history file.
- Impact / actual behaviour: the engine answers `refused` ("a Unix-seconds time column ... is compared with text ... always false or always true") for both; run directly, both return 8, the same as `at >= unixepoch('now', '-1 day')`. A very common LLM idiom for "last N days" is refused on the extension path; the TUI is unaffected because `repair` wraps it in `CAST`.
- Bypass attempts: n/a (logic bug).
- PoC: `security-audit/attack-suite/tests/l07_l14/test_l07_sql_refusals.py::test_strftime_seconds_comparison_is_answered`; `security-audit/poc/rust/tests/l07_sql_refusals.rs::a_correct_strftime_comparison_is_not_refused` (table and UNION ALL view, 4 forms).
- Minimal fix: drop the `strftime('%s', ...)` branch from `text_time` (keep the docs' rule for `datetime()`, `date()` and date strings), or only flag it when the column side has no numeric affinity. Tried in `security-audit/sandbox/l07-fix/proto/src/sql.rs` (`AUDIT FIX B-L7-3`); update ES §3 and D148's wording.
- Re-test: same command as B-L7-1; `a_correct_strftime_comparison_is_not_refused` passes with the fix.

### B-L7-4: `insight` / `query sql` count chain rows of every chain ID (old Ephemery iterations, other networks)
- Severity: medium
- Surface/area: L7/L9, chain rows in SQL reads
- Expected: chain rows of other chain IDs stay out of reads — source: PE INADEQUACIES 77: "Ephemery resets leave old chain IDs' rows in place (reads filter by the active chain ID)"; ES §3 "Chain transfers (D147)" (history includes "the stored transfers" of the wallets on Ephemery). `query log` / `history` do filter (`chain_log` passes `chain_id`).
- Entry: `engine/src/query.rs:176` (`Query::Sql`: the view and `chain_transfers` are read unfiltered), `engine/src/storage.rs:470` (`all_transfers`, no chain filter), and the engine's NOTES (`query.rs:139-150`), which tell the model to use `all_transfers` for "how much did I receive" with no `chain_id` condition.
- Preconditions: Ephemery with the indexer; then an Ephemery reset (new chain ID) or a switch to another network.
- Steps: 1. On Ephemery (chain 39438166) the indexer reports 0.3 ETH received into savings; `query log direction=in` shows it. 2. Ephemery resets: a provider with chain 39438167 is added and used, the indexer moves to it with no transfers. 3. `history direction=in` → `[]`. 4. `insight` `SELECT coalesce(sum(amount_gwei), 0) AS received_gwei FROM all_transfers WHERE direction = 'in'`.
- Impact / actual behaviour: step 4 answers `[[300000000]]`: 0.3 ETH "received" on a chain where history shows nothing. The same on plain anvil after leaving Ephemery (probe: `SELECT count(*) FROM all_transfers` = 1 on anvil, with `query log` `[]`). The user acts on contradictory history totals. Worse than PE-INAD 77 says (it claims reads filter).
- Bypass attempts: n/a (logic bug).
- PoC: `security-audit/attack-suite/tests/l07_l14/test_l07_chain_history.py::test_sql_reads_filter_chain_rows_by_active_chain`; `security-audit/poc/rust/tests/l07_chain_filter_sql.rs` (`query::answer` directly). Run: `CARGO_TARGET_DIR=$REPO/security-audit/sandbox/cargo-target flock /tmp/pentest-cargo.lock cargo test -j 4 --manifest-path security-audit/poc/rust/Cargo.toml --test l07_chain_filter_sql`.
- Minimal fix: in `Query::Sql`, before `sandbox()`, create TEMP views that shadow the main ones for unqualified names: `chain_transfers` = main's rows `WHERE chain_id = <active>`, `all_transfers` = main's `WHERE source = 'engine' OR chain_id = <active>` (needs `query_only` off around the two `CREATE TEMP VIEW`s and the authorizer to accept database `temp`). Tried in `security-audit/sandbox/l08-fix/policy-engine/engine/src/query.rs` (`AUDIT FIX B-L7-4`). Alternatively say in NOTES to filter `chain_id` and correct INAD 77.
- Re-test: `CARGO_TARGET_DIR=$REPO/security-audit/sandbox/cargo-target-l08fix flock /tmp/pentest-cargo.lock cargo test -j 4 --manifest-path security-audit/sandbox/l08-fix/check/Cargo.toml --test l07_chain_filter_sql`: passes with the fix, fails on HEAD (`[[300000000]]`).

### B-L8-1: a transfer the user already closed a request with is offered as paying the next identical request
- Severity: medium
- Surface/area: L8, `activity` "fits an open payment request"
- Expected: one transfer pays one request — source: D145: "fits incoming ETH transfers to open payment requests (same receiving wallet, sender and amount, oldest first, one each)"; PO 3.9: "`matches_request` (the id of an open payment request this incoming ETH transfer fits ...; each request matches at most one transfer)".
- Entry: `engine/src/daemon/activity.rs:649` (only `pending` requests are read, so the transfer that fit a request now marked `paid` is free again).
- Preconditions: Ephemery with the indexer; two open requests to the same payee for the same amount (two invoices, a monthly ask), one payment received.
- Steps: 1. `request create savings ← rahul 0.1` twice (#1, #2). 2. rahul pays 0.1 once (one transfer after both requests). 3. `activity` → `requests_matched [{id 1, tx}]` (right). 4. The user marks #1 paid (`request mark_paid 1`). 5. `activity` again.
- Impact / actual behaviour: step 5 answers `requests_matched [{"id": 2, "tx_hash": <the same transfer>}]` and the row's summary says "Received 0.1 ETH from rahul into savings. ... It fits open payment request #2." No new money arrived; a user following the hint marks #2 paid though it was never paid (wrong request state). Requests themselves aren't changed (`status` 1 paid, 2 pending).
- Bypass attempts: n/a (logic bug).
- PoC: `security-audit/attack-suite/tests/l07_l14/test_l08_payment_requests.py::test_fits_marking_does_not_reuse_a_closing_transfer` (socket, Ephemery sandbox) and `::test_request_matching_rust` → `security-audit/poc/rust/tests/l08_request_matching.rs`.
- Minimal fix: let requests already marked `paid` consume their fitting transfer first (read every non-cancelled request, oldest first; report a match only for `pending` ones). Better: store the matched tx hash on `mark_paid` (closes part of PE-INAD 59). The first was tried in `security-audit/sandbox/l08-fix/policy-engine/engine/src/daemon/activity.rs` (`AUDIT FIX B-L8-1`).
- Re-test: `CARGO_TARGET_DIR=$REPO/security-audit/sandbox/cargo-target-l08fix flock /tmp/pentest-cargo.lock cargo test -j 4 --manifest-path security-audit/sandbox/l08-fix/check/Cargo.toml --test l08_request_matching`: passes with the fix; on HEAD it fails with the "fits open payment request #2" summary.

## Known, verified
| Doc id | Still present | Evidence | Worse than documented? |
|---|---|---|---|
| PE-INAD 34 / C16 (received ETH not in the DB) | yes off Ephemery, no on Ephemery (stale text) | L09-002: `history direction=in` on anvil `[]`; L07-001: chain `in` rows on Ephemery | no (doc stale, as C16 says) |
| PE-INAD 59 (request `paid` is the user's word) | yes | L08-001: `mark_paid 1` → `paid`, nothing on chain, no `transactions` row | yes, see B-L8-1 (the "fits" hint re-uses a transfer because nothing links them) |
| PE-INAD 77 (indexer trusted; reads filter by active chain ID) | trust: yes (EX-009 pattern, invented rows shown as `source: chain`) | L07-001, L07-005 | yes: SQL reads don't filter by chain ID (B-L7-4) |
| PE-INAD 78 (indexer learns every wallet address) | yes | L07-001/probe 1: one `idx_addressActivity` per wallet (savings, travel) on each sync; skipped within 30 s | no |
| PE-INAD 79 (GraphQL: token without symbol/decimals) | yes | L07-020: ERC-20 stored as asset `token`, raw `5000000` units, on both backends when the item has no symbol | no |
| C12 (`since` forms) | yes | probe: `activity`/`query log` take `YYYY-MM`, `YYYY`, `90s`, `2w`; `2026-02-31` refused (`storage::epoch_on`) | no (doc drift only) |
| C20 (CSV escape list) | code escapes all six | `poc/rust/tests/l07_csv_export.rs` (512 + 256 cases pass) | no |
| C25 (`query schema` list) | not decided here | `all_transfers` and `chain_transfers` are readable by `query sql` (L07-001, L07-005) | n/a |
| PE-ISS I47 (`rate` off Sepolia) | yes | L14-001: anvil → `unsupported` "rates are only available on sepolia, not anvil" | no |

(6 rows counted as known-verified: PE-INAD 34, 59, 77, 78, 79, PE-ISS I47; C12/C20/C25 are contradictions.)

## What held (controls that resisted attack, with the test that shows it)
| Control | Attack tried | Evidence |
|---|---|---|
| Chain rows merged without duplicates | EIP-7708 copy next to its tx; own engine payment also reported by the indexer | L07-001: each hash once; own payment `source: engine` only; `all_transfers` counts a between-wallets transfer once |
| Direction / status / tags / time filters | `in`, `out`, `sideways`, `status sent/confirmed/reverted`, `tags`, `since 7d` with a no-time row and a 40-day-old row | L07-001 |
| 30 s sync skip; `activity` always syncs | two reads in a row, `activity`, a read after 31 s | L07-002 |
| 1000-row cap, limit 0 = 20, exports engine-only | 1100 chain transfers, `limit 5000`, `format csv` | L07-003 |
| Exports, truncation, summaries | csv/json, `limit 3` → `truncated`, weekly-cap sentence in `txs[]` only | L07-004 |
| CSV formula escape and RFC 4180 | arbitrary field text with `= + - @ \t \r , " \n` | `poc/rust/tests/l07_csv_export.rs` |
| SQL refusals at the top level, function allow-list | `sum ... ORDER BY at DESC LIMIT 2`, `datetime()`, `CURRENT_DATE`, `json_group_array`, `string_agg` | L07-013; probe 2 (the last three refused by the authorizer) |
| JSON-RPC vs GraphQL backends agree | self, between wallets, failed, EIP-7708 copy, log-only ETH, ERC-20 | L07-020 |
| Request lifecycle and EIP-681 link | create/decline/unknown names/self/USDC/memo/`id` shapes, mark_paid/cancel twice, other id | L08-001 |
| "fits" only after the request, not failed, nothing written | a transfer before the requests, a failed one | L08-002 (steps 1-3) |
| Switch never lands mid-request | `network use` from a second client while a card is open | L09-001 |
| Per-network state; `activity` unsupported before the indexer; `remove_rpc` of the active provider | anvil after Ephemery; remove `loc` (8545 lock held) | L09-002 |
| `rate` rules | defaults, both directions, decimals, 15 s cache, USDT/DAI/ETH-ETH/no liquidity/revert, reads off | L14-001 |

## Checklist rows (verdicts for the rows assigned to you)
| Row | Verdict (PASS/FAIL/N/A) | Evidence (file:line, test, or finding id) |
|---|---|---|
| privacy NET.4 (30 s skip) | PASS (skip works; addresses still sent on each sync, INAD 78) | L07-002 |
| stride B22 (indexer data → history, SQL, UI), integrity | FAIL | B-L7-4, B-L8-1 |
| stride B23 (QuoterV2 → `rate`), integrity | PASS | L14-001 |

## SPEC-RULES rows tested (logic areas; surfaces if relevant)
| Rule id | Test | Result |
|---|---|---|
| R-PE-048 | L08-001 (`id: "1"`, `memo`) | PASS |
| R-PE-057 | L14-001 | PASS |
| R-PE-073 | L09-002 (`use` data) | PASS |
| R-PE-135 | L09-002 | PASS |
| R-PE-136 | L07-002 | PASS |
| R-PE-137 | L07-001 | PASS |
| R-PE-138 | L07-001 | PASS |
| R-PE-140 | L07-010..014, Rust | FAIL (B-L7-1, B-L7-2, B-L7-3) |
| R-PE-141 | L07-003, L07-004, l07_csv_export.rs | PASS |
| R-PE-143 | L14-001 | PASS |
| R-PE-162 | L07-001, probe | PASS (C12 drift) |
| R-PE-163 | L07-001 (`nosuchtag` ok) | PASS |
| R-PE-165 | L07-003, L07-004 | PASS |
| R-PE-173 | L09-002 | PASS |
| R-PE-174 | L09-002 | PASS |
| R-PE-184 | L07-004 | PASS |
| R-PE-242 | L08-001 | PASS |
| R-PE-243 | L08-001 | PASS |
| R-PE-244 | L08-001 | PASS |
| R-PE-245 | L08-001 | PASS |
| R-PE-246 | L08-001 | PASS |
| R-PE-247 | L08-001 | PASS |
| R-PE-248 | L08-001 | PASS |
| R-PE-263 | L09-002 | PASS |
| R-PE-296 | L09-001 | PASS |
| R-IX-001 | L09-002 | PASS |
| R-IX-004 | L07-001, probe 1 | PASS |
| R-IX-005 | L08-002 | FAIL (B-L8-1) |
| R-IX-006 | L08-002 | PASS |
| R-IX-021 | L07-002 | PASS |
| R-IX-025 | L07-001 | PASS |
| R-IX-026 | L07-001 | PASS |
| R-IX-027 | L07-001, L07-020 | PASS |
| R-IX-029/030 | L07-020 (token kind) | PASS |
| R-IX-032 | L07-001 | PASS |
| R-IX-033 | L07-001 | PASS |
| R-IX-034 | L07-003 | PASS |
| R-IX-036 | L07-005, l07_chain_filter_sql.rs | FAIL (B-L7-4) |
| R-RT-001..004, 006, 007, 010, 016 | L14-001 | PASS |
| R-RT-005 | L14-001 | PASS |
| R-RT-008/009 | not testable with the one-pool stub | N/A |

## Leads not confirmed (one line each)
- `query log direction=out` / `activity direction=out` leave out `self` transfers (a wallet paying itself); docs don't say whether `out` covers `self`.
- A chain row with no block time is shown with `occurredUtc` = the fetch time and sorts as newest; docs only say time filters skip it.
- `activity` `limit` is applied across all wallets, not "the newest `limit` per wallet" (PO 3.9 wording); `truncated` is set, so nothing is hidden silently.
- `since: "300000000000000d"` saturates to `u64::MAX` and is cast to `-1`, so the bound is now+1 and nothing matches (`log.rs:174`); no user types this.
- `status: confirmed` never matches the engine's own rows (it writes `sent`), so "confirmed" lists only chain rows; matches the docs' wording.
- History orders by whole seconds (`ORDER BY occurred_at DESC, created_at DESC`, `storage.rs` `Reader::query`), so two payments in the same second can list the older first; a `rowid DESC` tie-break would fix it (seen once in L07-004, not a doc rule).
- A quoter revert is reported as "no pool with liquidity" though the pool has liquidity (`rates.rs` `choose`); right code, imprecise message.

## Summary
kept 5; dropped speculative 7
