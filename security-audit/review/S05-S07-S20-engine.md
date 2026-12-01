# S5, S6, S7, S20 (engine socket, engine access control, Cedar, strikes) — DEFENSIVE REVIEW (code reading only; nothing in this file was executed as an attack)

> **REVIEW-ONLY.** Every item below comes from reading code and docs at 1933a46f. None was
> demonstrated by a test. Treat each as a lead to confirm, not a confirmed finding.

## Red-team procedure (review mode)
Target/scope: in: the `engine.sock` protocol v2 as the daemon implements it (`policy-engine/engine/src/daemon/{mod,conn,settings,tries,wallet,net,pay}.rs`, `proto/src/{lib,sql}.rs`), engine access control (`password.rs`, `query.rs`, `store.rs`, `storage.rs` meta/view, `log.rs` export, `input/declared.rs`, `config.rs`), the Cedar policy (`policy/policy.cedar`, `schema.cedarschema`, `policy.rs`, `caps.rs`), and the strike/flag mechanism (engine `daemon::guard`, wallet `guard.rs` and its callers, the host's `blocked` path). Out: signing internals (S8), front-end card rendering (S16/S21), pipeline gate (S1-S3), indexer data quality (S19). Goal: check by reading whether each documented control is implemented as written. Authorization: authorized audit of our own repo, local sandbox only; review mode (no abuse or bypass attempts were executed, steps 4 and 6 of the red-team procedure recorded as "not executed").
Threat model: actors (THREAT-MODEL §3, narrowed): A-local, any program running as the login user that can open `engine.sock` (dev/demo mode; or one driving the setgid `wallet`/`wallet-host`); A-model, a model or injected document shaping requests that a front end submits; A-fs, anything that can affect the engine's state directory (full disk, damaged files; the login user in demo mode). Goals: move money or loosen a cap/approval without the user's secret, guess the policy password faster than D90 allows, read history while reads are off, hold the daemon so the user can't act, or make the front ends mislead the user (strike flag). Assets: funds, caps, policy password, history privacy, daemon availability.
Attack surface: `daemon::run` accept loop `engine/src/daemon/mod.rs:130-158`; `Conn::read`/`ask` `daemon/conn.rs:107-216`; `handle()` `mod.rs:190-342` (`hello`, `query`, `submit`, `sequence`, `answer`, `strike`); `submit`/`fresh` `mod.rs:409-462`; `sequence` `mod.rs:682-739`; password prompts `mod.rs:1063-1169`, `daemon/tries.rs:31-92`; `settings`/`preferences` `daemon/settings.rs:18-198`; `network` `daemon/net.rs:338-399`; `wallet` `daemon/wallet.rs:16-51`, `mod.rs:1403-1481`; SQL sandbox `query.rs:718-779`; log export `log.rs:16-64`; Cedar `policy.rs:19-70`, `pay.rs:366-432`; strikes `mod.rs:324-341,782-834`, `wallet/src/main.rs:1607-1640,2033-2036,2300-2316`; host `blocked` `bridge/src/camel.rs:399-404`. Trust boundaries: B6, B7, B13 (checklists/stride.md), B25 (`ready` → user), B27 (strike/flag store).

Scope covered: read every file above in full or in the cited ranges; read docs/ENGINE-SOCKET.md §1-3, docs/PIPELINE-OUTPUT.md §3 (registry, 3.2, 3.7, 3.8), §7, §8; DECISIONS D90, D104, D118, D138/D141, D139; INADEQUACIES 1, 3, 5, 13, 40, 41, 42, 54, 61, 69, 70; `policy-engine/contracts/src/MandateExecutor.sol` `collect`. tool-run: `flock /tmp/pentest-cargo.lock cargo test -j 4 -p policy-engine --lib -- tries policy:: query:: conn:: guard` → 18 passed, 0 failed (covers backoff, Cedar caps and evaluation-error denial, SQL refusals incl. ATTACH/PRAGMA/sqlite_master/pragma_table_info/json_each/multi-statement, runaway query stop, derived meta hidden, prompt deadline, over-long lines, guard flag 24 h). No PoC, no daemon started.

## Review items

### DR-CEDAR-1: The weekly cap is checked against a mandate's "worst week" by due date, but a payee can collect every overdue cycle in one transfer (late collection, or resume with `pay_missed`)
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: medium
- Severity if confirmed: medium
- Control or rule: PIPELINE-OUTPUT §3 registry, `recurring` row: Cedar `send` per mandate, "the worst week against the weekly cap"; the code's own contract at `engine/src/daemon/recurring.rs:74-76`: "Cycles of one mandate that can be paid inside one 7-day window: **the most a payee can collect in a week**, checked against the weekly cap when the mandate is approved." Weekly cap semantics (schema comment `policy/schema.cedarschema`): "rolling 7 days to this payee".
- Code evidence: `recurring.rs:77-86` `fn worst_week(every, count, align_days)` counts cycles *due* within `7 + align_days` days (`Every::Days(d) => window.div_ceil(d)`, monthly 1). `contracts/src/MandateExecutor.sol:149-180`: `collect(id)` "Pays the caller every due, unpaid cycle of mandate `id`" — `total = uint256(mm.amount) * (dueNow - mm.paid)` in one `_send`. `recurring.rs:997-1023`: `mandate` `resume` with `pay_missed` builds the call and the card note "Payments that fell due while it was paused can be collected too." with no Cedar evaluation; the only Cedar call sites are `pay.rs:376,420` and `recurring.rs:466` (create).
- Why it fails: the worst-week bound holds only if the payee collects each cycle in its own week. Overdue cycles (payee waits, or the user resumes a paused mandate with `pay_missed: true`) arrive in one block, so the rolling-7-day total to that payee can reach N x amount with no policy password. The resume card names no amount and the engine never re-evaluates the weekly cap at resume.
- Consequence if confirmed: a weekly-capped payee receives several weeks' worth of payments inside one 7-day window without the cap-override password; later direct `pay`s to that payee are then (correctly) over cap, so the cap is enforced only after the fact.
- Already documented?: no (INADEQUACIES 17 covers a payee who never collects; 49 covers reserved headroom erring toward refusal; neither covers lump collection exceeding the cap). Cross-lead L4 (B-L4-1 is about resume skipping).
- Test that would confirm it: anvil sandbox; payee `alice` with `weekly_cap` 0.01 ETH; `recurring` weekly 0.01 ETH x 6 (7702) approved within cap; `mandate pause`; `evm_increaseTime` 3 weeks + mine; `mandate resume` with `pay_missed: true` (card, no `password` prompt expected); `cast send --unlocked --from <alice> <payer> "collect(uint256)" <id>`; reconcile; `query caps` → `week_total_eth` 0.03-0.04 > weekly cap, and no `password` prompt was ever asked. Repeat without pause by letting 3 cycles fall due uncollected.
- Minimal fix: at `resume` with `pay_missed`, run Cedar on the collectable backlog (amount x missed cycles + week total) and ask the policy password when over; at creation, either evaluate the weekly cap against the whole uncollected backlog the contract permits or have the contract cap one collect to the worst-week count.

### DR-ENG-1: The wrong-password backoff fails open when `tries.json` can't be written or read
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: low
- Severity if confirmed: medium
- Control or rule: ES §3 / D90 (BUG-04), R-PE-098/099: wrong policy and keystore passwords "are counted per kind ... across requests and restarts, in `tries.json`"; "the third wrong password in a row ends the request with `locked`, and the engine refuses that password's requests for 30 s, doubling ... up to 15 minutes" (INADEQUACIES 61 relies on this to bound guessing to ~96/day).
- Code evidence: `engine/src/daemon/tries.rs:31-36` `fn load(...)`: `std::fs::read(file(store)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()`; `tries.rs:73-84` `wrong()`: increments in memory, then `save(store, &all)?` — on a write error (`tries.rs:38-54`, new temp file + fsync + rename) it returns `engine_error` and the increment is lost; `daemon/mod.rs:1138-1146`: the guess is verified *before* `tries::wrong`, so the client already learned "wrong".
- Why it fails: the counter is advisory on I/O failure in both directions: an unreadable or unparsable file reads as "no wrong guesses", and a failed save drops the count while still letting each new request make one guess. With the state directory's filesystem full (the engine's state usually shares a filesystem with the user's home) SQLite writes in WAL mode can keep succeeding into an already-allocated WAL file while the new `tries.tmp` fails with ENOSPC, so every request gets one free guess and `locked` is never reached.
- Consequence if confirmed: an A-local client that answers its own `password` prompts (INADEQUACIES 41) guesses the policy password at request rate instead of ~96/day; a 4-digit password (INADEQUACIES 61) would fall in hours.
- Already documented?: no (INADEQUACIES 61 assumes the backoff holds).
- Test that would confirm it: Rust test in `security-audit/poc/rust/tests/eng_tries.rs`: point `tries::wrong` at a store path whose directory is read-only (or a tmpfs filled to 0 bytes free); call `wrong` 10 times and `check` → expect `locked`, observe `engine_error` each time and `check` Ok. End to end: sandbox daemon whose state dir is a small loop/tmpfs mount, fill it, then loop `settings allow_reads` with wrong secrets from a socket client and count guesses per minute.
- Minimal fix: fail closed: treat a load error other than NotFound, or a save error, as `locked`; persist the increment before verifying the guess (write "attempt started", then clear on right).

### DR-SOCK-1: `network calibrate` holds the global `busy` lock for minutes with no prompt, no deadline and no cancel on disconnect
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: medium
- Severity if confirmed: low
- Control or rule: INADEQUACIES 54 (D90): "The pentest's resource bugs are bounded, not gone: ... hold the lock at a prompt for 10 minutes (#42)"; ES §3 / D107: a prompt waits at most `PROMPT_TIMEOUT` (600 s).
- Code evidence: `daemon/mod.rs:294-296` every non-read `submit` takes `ctx.busy`; `daemon/net.rs:349-351` `if action == "calibrate" { return calibrate(ctx, &store.data, pin); }` (before any prompt); `net.rs:307-331` runs `crate::batch::calibrate::calibrate(&ctx.net)`; `batch/calibrate.rs:60-96,120-` starts an anvil fork (60 s start deadline) then many `cast` calls; `engine/src/cast.rs:290-298` runs `cast` with `.output()` and no timeout. Nothing checks whether the requesting connection is still open.
- Why it fails: the documented bound on how long a hostile or careless client can hold the lock is the prompt deadline; calibrate has no prompt, so its hold is bounded only by the fork's runtime and cast/RPC timeouts outside the engine, it continues after the client disconnects, and a client can queue it back to back. It also starts an anvil process each time.
- Consequence if confirmed: every payment, settings change and reconcile pass (`mod.rs:110` skips while busy) waits for minutes per calibrate; a model-released or scripted `calibrate` (it needs no user decision at all, PO §3 `network` row) stalls the wallet with nothing on screen.
- Already documented?: partly (PO §3: "no prompt, no password; ... (minutes)"; INADEQUACIES 54 says the lock hold is bounded by the 10-minute prompt, which calibrate isn't). THREAT-MODEL hunt card 7.
- Test that would confirm it: sandbox daemon on anvil; client A sends `network calibrate` for the active network and disconnects at once; client B sends a `pay` and times the first prompt; repeat with A looping calibrate; compare with a fork RPC made slow by a recording proxy.
- Minimal fix: run calibrate outside `busy` (it writes only `batch` state), or give it a confirm and a hard deadline, and stop it when the client disconnects.

### DR-GUARD-1: The browser front end sends no strikes and ignores `ready.flagged`, and no doc says so
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: high
- Severity if confirmed: low
- Control or rule: D141: "each strike the wallet counts (a prompt `guard::check` refused, or the model answering `blocked`, D118) is also sent to the engine as a `strike` ... `ready.flagged` is true for 24 hours ... so a restarted wallet shows the flag again"; ES §3 `ready.flagged`; checklist GUARD.1 "the extension path does the same or says it doesn't".
- Code evidence: `policy-engine/bridge/src/camel.rs:399-404`: a `blocked` reply only shows "The assistant refused this request: ..." and `finish(s)`; no `ToEngine::Strike`. `grep -rn "flagged\|strike"` over `extension/*.js`, `bridge/src/*.rs`, `bridge/src/bin/*.rs` finds no handling of `ready.flagged` or strikes (tool-run grep). TUI by contrast: `wallet/src/main.rs:1571-1573` (guard), `:2035-2036` (blocked → strike), `:2300-2316` (follows `ready.flagged`), `:2405-2408` (flag reminder on each card).
- Why it fails: the two front ends on one engine treat the flag differently: a session flagged from the TUI shows no warning in the extension's cards, and attempts in the extension never count. Neither EXTENSION-CAMEL.md, extension/README.md nor INADEQUACIES (Extension entries) mention it.
- Consequence if confirmed: the flag's only effect (extra warnings before approval, D141 "Safety") is absent in the browser; a user steered to the extension after a TUI flag gets no reminder. No funds impact by itself.
- Already documented?: no (noted as a cross-lead in PROGRESS from L10-L13, not in project docs).
- Test that would confirm it: sandbox daemon; send 3 `strike`s from a socket client; start `wallet-host` (harness `ExtHost`), `hello` → check whether any frame to the browser carries `flagged`; open a `pay` and check the approval frame for a flag reminder; make the host's fake child reply `{"blocked": "x"}` 3 times and read `guard_strikes` in history meta.
- Minimal fix: have `wallet-host` send `strike` on `blocked` and forward `ready.flagged` to the panel/approval window, or document the gap as an Extension INADEQUACY.

## Controls that look sound on reading (REVIEW-ONLY)
| Control | Code evidence | Why it looks sound |
|---|---|---|
| Socket created 0660 under umask, dir 0750 | `daemon/mod.rs:81-95` (`umask(0o117)` around `bind`, `DirBuilder.mode(0o750)`) | No window where the socket is wider; stale socket removed before bind |
| Framing: 1 MiB lines, id grammar, line wiped | `conn.rs:107-127,230-235,283-335`; `proto/src/lib.rs:84,131,140,165,239` (`deny_unknown_fields` on every message, step, attachment, query, answer) | Over-long lines dropped up to the newline without buffering; ids 1-64 of `A-Za-z0-9_.:-`; serde_json rejects invalid UTF-8 and nesting past its recursion limit; duplicate keys inside `request` collapse once (re-serialised at `mod.rs:410` before parse and sha256), so no engine-internal parser differential |
| Prompts answered only on their own connection, absolute deadline | `conn.rs:167-216` | `ask` reads only its own stream; other messages get `busy`; deadline fixed at send (unit test `lines_sent_during_a_prompt_dont_extend_its_deadline` passed, tool-run) |
| Version 2 only; `admin` gone | `mod.rs:192-201`; `ToEngine` has no `Admin` variant (`proto/src/lib.rs:85-126`) | `hello.version != 2` → `bad_version`; an `admin` line fails to deserialize → `bad_message` |
| Reads gate | `query.rs:173-181` (`answer` calls `reads_allowed` first for every `what`), `mod.rs:240-258` (mandates/context), `mod.rs:419-421` (read intents before anything is recorded; `rate` exempt as documented) | Every `query` kind and read intent checks `reads_open()`; `recent{results:true}` refused without data |
| SQL sandbox | `query.rs:29-44` (TABLES), `:56-87` (FUNCTIONS), `:718-779` (authorizer, 16 KiB length limit, 2 s progress handler, `readonly()`, one statement, 1000 rows / 256 KiB); `storage.rs:2155-2157` (`SQLITE_OPEN_READ_ONLY`, `query_only`) | Authorizer allows only Select/Recursive, reads of listed tables in `main`/unnamed, listed functions; `all_transfers` view (`storage.rs:470-505`) reads only `transactions`, `transaction_tags`, `chain_transfers`, all listed; derived meta split into `request_meta_derived` (`storage.rs:1707-1710`), `meta` and `attachments` unreadable; refusal tests passed (tool-run) |
| `engine_proto::sql` lexical checks can't crash a connection | `proto/src/sql.rs:46-130,143-342` | Token boundaries are on ASCII delimiters or whole non-ASCII runs, every index is guarded by `get`/length checks, overlapping edits skipped; no panic path found by reading |
| Policy password: pepper, verify, first set only off-socket | `password.rs:43-131`; `mod.rs:1057-1058,1123-1125`; `admin.rs:38-51` | Pepper created exclusively (temp + hard link), `verify` never creates one and errors (not "wrong") when missing/damaged; `change_password` needs the current one; no socket path sets a first password |
| Password table matches PO 3.2, 3.7, 3.8 (ENG.10) | `config.rs` `preview` (payee_add `true`, set_cap `loosens`, remove `capped`, tags `false`); `settings.rs:18-70` (change_password pw+new, allow_reads pw / already on ok, deny_reads confirm, unflag pw / not flagged ok); `settings.rs:84-198` (batch_mode/recurring_method any change pw, watchdog off pw, speedup raise pw via `Speed: Ord`, unchanged fields dropped, confirm then one password); `net.rs:225-252,338-399` (use/remove_rpc confirm, add_rpc pw, calibrate none; parser `input/declared.rs:244-256` ties `url` to `add_rpc`); `wallet.rs:16-51` (confirm, pw, keystore_file, keystore_password); `mod.rs:1332-1397` (clear_pending confirm per payment, pw once); `request.rs:100,178` (confirm) | Each row of the tables is implemented as written |
| `settings` refused as a sequence step; `network` too | `mod.rs:691-711` | Checked on the raw `intent` before any step runs; the error echoes only a known action |
| Sequence steps can't loosen policy before a payment without the password | `mod.rs:713-733` (each step is a full `submit`, own `fresh`, own prompts, stops at first failure) | Every step that loosens (payee_add, cap raise/remove, capped removal, batch_mode, watchdog off, speedup raise, mark-not-paid) asks the password itself; the confirm-only changes (tags, lower caps, uncapped removal, watchdog on) don't widen what a later `pay` may do |
| `mode` prompt `remember` | `mod.rs:1076-1112` | Choice must be one of `options[]` (`bad_request` otherwise); `remember` with a new value asks the password before `save`; mandate and stuck pickers (`recurring.rs:872-893`, `watch.rs:290-300`) ignore `remember` and validate the choice |
| Cedar fails closed | `policy/policy.cedar` (one conditional `permit`, no `forbid`); `policy.rs:24-29` (strict validation each call), `:65-69` (any diagnostic error → `bail`); `caps.rs:34-51` (amount rounds up, cap down, oversize amount errors); `pay.rs:376,420` (error → `policy_denied`) | Default deny; entities always built for both principal and resource; error never an allow (test `evaluation_error_is_not_an_allow` passed, tool-run) |
| Attachments | `pay.rs:166-254` | ≤ 8 files, name 1-64 plain chars not starting with `.`, type from the extension, stored by sha256 under an engine dir (0700/0600, temp + rename) after approval: no path from the client reaches the filesystem |
| `wallet` keystore handling | `daemon/wallet.rs:16-51`, `mod.rs:1403-1481`, `sign.rs:51-93,248` | Keystore only from the `keystore_file` answer after the password, ≤ 8 KiB, scrypt params bounded (`128*r*n ≤ 256 MiB`, r ≤ 32, p ≤ 8; a u64 wrap there is still rejected by `scrypt::Params::new`'s own `checked_mul`; crate built without `parallel`), `dk` fixed 32 bytes, written `create_new` 0600 into a 0700 dir, address checked against existing wallets |
| History export escaping | `log.rs:52-64` | `'` prefix for `=`, `+`, `-`, `@`, tab, CR (superset of ES §2), then RFC 4180 quoting; exports cap at 1000 and say `truncated` (`query.rs:243-273`, `:815-850`) |
| Engine CLI reduced (ENG.14) | `engine/src/main.rs:32-48` | Only `daemon`, `password set`, `access-mode`; `password set` refuses when one exists and needs a terminal (`password.rs:133-138`) |
| `strike` handling | `mod.rs:325-340`, `:782-834` | `why` control chars dropped and cut to 200; no request row, no lock, no prompt; strikes kept only for 10 minutes; flag is read-only for every decision (`guard::flagged` is used only by `hello` and `unflag`); `unflag` needs the policy password |
| `ready.cancel_due` and the retiring-payee password prompt come only from engine state | `mod.rs:218-228` (from `store.cancel_due`, filtered by chain and saved payer); `pay.rs:70-80` (fixed `RETIRING_REASON`) | A client can't make another client's front end open cancel cards or password prompts; each auto-submitted cancel still needs the `approve` card |

## Known limits checked by reading
| Doc id | Still present (by reading) | Evidence | Worse than documented? |
|---|---|---|---|
| PE-INAD 1 (demo: engine files editable by the user) | yes | `store.rs:397-409` validates names/dups only; legacy unpeppered hash still accepted (`password.rs:127`); `policy-engine access-mode setgid` runnable by the same user opens reads without the password | no (same reach as editing `store.json`) |
| PE-INAD 3 (unlisted payees uncapped) | yes | `resolve.rs:24-27` → `UnknownAddress` has no cap attrs; `policy.cedar` `else true` | no |
| PE-INAD 5 (lost pepper unrecoverable) | yes | `password.rs:112-118` errors, never "wrong" | no |
| PE-INAD 13 (store edit re-points a name) | yes | `store.rs:295-352` doesn't cross-check `retired`/`cancelDue` | no |
| PE-INAD 41 (any dev client answers its own prompts) | yes | `conn.rs:167-216`; approver = SO_PEERCRED uid only (`conn.rs:238-269`) | no |
| PE-INAD 42 / 54 (one lock, 32 slots, 10-min holds, 15-min waits) | yes | `mod.rs:59,145-148,294-296`; `tries.rs:15-19` | yes for the lock bound: DR-SOCK-1. Also no idle timeout on a connection outside a prompt (slot held indefinitely), consistent with 54 |
| PE-INAD 61 (4-char password, ~96 guesses/day) | yes | `tries.rs:73-84` | possibly, if I/O fails: DR-ENG-1 |
| PE-INAD 70 (phrase-list guard; any client can flag) | yes | `mod.rs:325-340` no auth; `wallet/src/guard.rs:15-150` phrases | the extension has none of it: DR-GUARD-1 |
| PE-INAD 40 (model SQL can answer the wrong question) | yes | `query.rs:173-190` only two lexical refusals | no |
| PE-INAD 69 (recurring override prompt without summary) | yes | `recurring.rs:466` `override_caps(..., None)` | no |
| R-PE-348 / PE-INAD 55 (`requested_at` is the client's clock) | yes | `mod.rs:448-462`: a freshness window, not anti-replay; the same request can be resubmitted inside 600 s (still needs its prompts) | no |
| PE-INAD 10 (sub-gwei rounding) | yes | `caps.rs:34-51` | already worse per B-L2-1 (tested), not re-checked here |
| C14 (sequence refuses `settings` too) | code refuses both `network` and `settings` | `mod.rs:691-711` | doc drift only |
| C25 (`query schema` table list) | code's `TABLES` includes `chain_transfers`, `all_transfers` | `query.rs:29-44` | PO §8 table stale |
| C26 (D118 vs D141 flag) | engine side present | `mod.rs:782-834` | doc drift only |

## Checklist rows
| Row | Verdict (PASS-R / FAIL-R <DR-id> / UNDECIDED-R / N/A) | Evidence |
|---|---|---|
| SOCK.1 | PASS-R | `mod.rs:81-95` umask 0117 → 0660, dir 0750, group = daemon's primary group; dev vs setgid reach is INADEQUACIES 41 / D93 (setgid install itself not exercised) |
| SOCK.2 | PASS-R (known) | Dev client can do every confirm-only intent and `calibrate`, `strike`, and answer its own prompts (INADEQUACIES 41); reads only after `allow_reads` (`query.rs:173-181`); `ready` reveals payer names, provider names and `cancel_due` payee names without reads (ES §3, by design) |
| SOCK.3 | PASS-R | `conn.rs:167-216` prompts bound to the connection that made them; approver from SO_PEERCRED (`conn.rs:238-269`) |
| SOCK.4 | PASS-R | One process-wide `busy` (`mod.rs:294-296,316`); a second client can't see or answer another's prompt; waits are INADEQUACIES 42/54, plus DR-SOCK-1 |
| SOCK.5 | PASS-R | `conn.rs:107-127,283-335`; `deny_unknown_fields` throughout `proto/src/lib.rs`; serde_json rejects bad UTF-8 and deep nesting; duplicate keys in `request` resolved once (`mod.rs:410`) |
| SOCK.6 | PASS-R (known) | `mod.rs:448-462` window 600 s / 60 s; no replay cache, but every replayed action needs its own prompts (R-PE-348) |
| SOCK.7 | PASS-R (known) | 32 slots, 10 s write timeout (`conn.rs:18,91`, `mod.rs:145-148`); hold-all-slots is INADEQUACIES 54. Hardening note: the slot counter is decremented after `serve` returns, not in a drop guard (`mod.rs:150-153`), so a panic in a connection thread would leak a slot; no client-reachable panic found in release builds |
| SOCK.8 | PASS-R | `mod.rs:192-201`; no `admin` variant in `ToEngine` |
| SOCK.9 | PASS-R (known, INADEQUACIES 70) | Any client can strike (`mod.rs:325-340`); the flag blocks nothing in the engine; survives restart via history meta (`mod.rs:817-827`); `unflag` needs the password (`settings.rs:52-60`). Phishing: `/unflag` asks on the engine's own `password` prompt to the wallet's connection, so a rogue client can't capture it; it can re-flag right after an unflag (password fatigue only). Extension parity: DR-GUARD-1 |
| SOCK.10 | PASS-R | `mod.rs:1093-1110` option must be listed; `remember` behind the password; pickers ignore `remember` (`recurring.rs:872-893`, `watch.rs:290-300`) |
| SOCK.11 | PASS-R | `cancel_due` from store only (`mod.rs:218-228`); `RETIRING_REASON` fixed (`pay.rs:263`); no message lets one client inject prompts into another's connection |
| ENG.1 | UNDECIDED-R | Not reviewed in depth here (name normal form `store.rs:296-311`; homoglyphs out of scope; covered by L3 tests) |
| ENG.2 | FAIL-R DR-CEDAR-1 | Per-payment and weekly caps for `pay` sound (`pay.rs:366-432`, `resolve.rs:54-56` week total includes this tx; `pay.rs:55-58` reserved mandates); mandate lump collection exceeds the weekly cap |
| ENG.3 | FAIL-R DR-ENG-1 | Pepper sound (`password.rs:43-131`); backoff sound in normal operation (`tries.rs`, test passed, tool-run) but fails open on I/O errors; online rate is INADEQUACIES 61 |
| ENG.4 | PASS-R | See ENG.10; nothing loosens a cap, adds a payee, opens reads or adds a provider without the password; `calibrate` needs nothing (documented) |
| ENG.5 | PASS-R | `policy.cedar` permit-only; `policy.rs:24-29,65-69`; entities always present; unsaved payees uncapped by design (INADEQUACIES 3); errors → `policy_denied` |
| ENG.6 | PASS-R | Authorizer, read-only connection, 2 s progress handler, 16 KiB value limit, row/size caps (`query.rs:718-779`); ATTACH/PRAGMA/table-valued/`sqlite_master` refused (tests passed, tool-run). Not checked: memory held by a large sort or `UNION` recursive CTE inside the 2 s (lead only) |
| ENG.7 | PASS-R (known) | `Store::open` exclusive lock on a sibling file, atomic 0600 save (`store.rs:412-454`); store validated on every load; tampering by the user's own processes in demo mode is INADEQUACIES 1/13 |
| ENG.8 | PASS-R | `pay.rs:214-254` name grammar, type from extension, stored by hash; attachments refused on non-`pay` before anything is written (`mod.rs:416-418`) |
| ENG.9 | PASS-R | `wallet.rs:16-51`, `mod.rs:1403-1481`, `sign.rs:51-93` |
| ENG.10 | PASS-R | Row-by-row match with PO 3.2/3.7/3.8 (see "Controls that look sound") |
| ENG.11 | PASS-R (known) | `pay.rs:290-345` retired name refused, retired address flagged on the card, retiring payee needs the password; store-field tampering is INADEQUACIES 1/13; B-L3-1 (tested) not re-checked |
| ENG.12 | PASS-R | `log.rs:52-64`; `query.rs:243-273` 1000 cap, `truncated` set when more rows match or the line budget cuts; `rows` format trims silently, as ES §2 says |
| ENG.13 | PASS-R | `proto/src/sql.rs` refusals are lexical only and can't panic by reading; `chain_transfers` / `all_transfers` inside the sandbox read only allowed tables (`storage.rs:470-505`); data quality of chain rows is S19 / B-L7-4 |
| ENG.14 | PASS-R | `main.rs:32-48` |
| GUARD.1 | FAIL-R DR-GUARD-1 | TUI strikes on guard and `blocked` (`main.rs:1571-1573,2035-2036`); host doesn't (`camel.rs:399-404`), undocumented |
| GUARD.2 | PASS-R | The pipeline never emits `{"blocked": ...}` (`pipeline/serve.py:324-336` sends `chat` or released intents only; PS §4 lists it, pipeline ISSUES I47 asks for it), and the TUI runs `guard::check` on the typed text only (`main.rs:1571`), so an attached document or page can't add strikes today; if I47 lands, every `blocked` caused by a document would strike the honest user (re-review then) |

### OWASP / privacy rows touched
| Row | Verdict | Evidence |
|---|---|---|
| LLM05.3 (`if` plans with model SQL: read-only sandbox) | PASS-R (engine sandbox part only) | `query.rs:718-779`; inference from rows and branch-flipping on indexer data are S2/S19 |
| LLM06.4 (`settings` refused in a sequence) | PASS-R (engine part) | `mod.rs:697-711`; gate part is S1-S3 |
| KEY.2 (passwords never in a log or `responses`) | PASS-R (engine part) | Answers are never logged or stored: `respond` records only the `done` (`mod.rs:366-388`); line buffer zeroized (`conn.rs:114-116`); `strike` logs only the filtered `why` (`mod.rs:330`) |

### STRIDE cells (B6, B7, B13)
| ID | S | T | R | I | D | E |
|---|---|---|---|---|---|---|
| B6 | R: PASS `mod.rs:240-260` (engine answers whoever asks; relay restriction is the front ends', S3/S17) | R: PASS `query.rs:173-181` read-only answers | R: N/A queries aren't requests; not recorded (documented) | R: PASS `query.rs:29-44,46-51` derived meta and attachments hidden; `context` names are user/attacker-chosen strings (THREAT-MODEL B6 lead 1, S1) | R: PASS `query.rs:93-96` one SQL at a time, 2 s each | R: PASS no write path from `query` |
| B7 | R: PASS (known) `conn.rs:238-269` uid only, INADEQUACIES 41 | R: PASS `conn.rs:107-127`, `deny_unknown_fields` | R: PASS `mod.rs:425-431,366-388` request rows + responses with SO_PEERCRED approver; `strike` not recorded as a request (by design) | R: PASS `ready` exposes names only (by design); reads gated | R: FAIL DR-SOCK-1 (plus INADEQUACIES 42/54) | R: FAIL DR-CEDAR-1 (weekly cap without the password); FAIL DR-ENG-1 (backoff fail-open) |
| B13 | R: N/A no identity at this boundary | R: PASS (known) `store.rs:397-454` lock + atomic save + validate; demo-mode edits INADEQUACIES 1 | R: PASS history rows written before and after each run (`mod.rs:425-443`) | R: PASS store/attachments 0600 in 0700 dirs (`store.rs:415-426`, `pay.rs:189-209`) | R: PASS `query.rs` limits; strike list bounded by its 10-minute window | R: FAIL DR-ENG-1 (`tries.json` load/save fail open) |

## Leads dropped as speculative (one line each)
- Slot leak on a connection-thread panic (`mod.rs:150-153`): no client-reachable panic found in a release build (`fresh()`'s `as i64` subtraction and the scrypt bound only overflow-panic in debug builds).
- Strike flood: no rate limit and a lost-update race on `guard_strikes` (`mod.rs:799-815`, read-modify-write without a lock); bounded by the 10-minute window, WAL + 5 s busy timeout make write starvation unlikely.
- SQL memory: a `UNION` recursive CTE or large `ORDER BY` can grow memory until the 2 s stop; no bound below `MemoryMax=1G`; not shown to matter at this DB size.
- `query mandates` / `context` call `ctx.request()` (an RPC lookup) before the reads gate (`mod.rs:240-258`): a reads-off client can trigger provider traffic, no data returned.

## Cross-leads
- L4 / S9: DR-CEDAR-1 also applies to RecurringPayer runs paying every overdue cycle (D239 keeps overdue cycles by default); compare `worst_week` with `_window` and the executor's catch-up.
- S16/S17: DR-GUARD-1 parity; host doesn't run `guard::check` on browser text either (PROGRESS L10-L13 cross-lead).
- S10/S11: `cast` calls have no engine-side timeout (`cast.rs:290-298`) while `busy` is held: an RPC that stalls holds every write, not only calibrate.

## Summary
review items 4; dropped as speculative 4; executed tests: 0
