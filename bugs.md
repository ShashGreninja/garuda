# policy-engine daemon: validated bugs

Pentest of `policy-engine-daemon` (the findings were reproduced on `3e0b1ee`, the D83
watchdog commit; the branch tip is `d5b3546`, which adds only the wallet side panel). Only
bugs that were reproduced against a running daemon are listed.
The controls that held, and the candidates that were dropped, are in
[`tests/README.md`](tests/README.md); each bug below has a working proof in
[`exploits/`](exploits/).

Attacker model: an untrusted pipeline. It is a `pe-clients` process (the user's own uid), can
open `engine.sock`, send any line, and answer its own prompts. It cannot read the store, the
history or the keystore, and it does not know the policy or keystore passwords. That is
exactly the trust boundary the daemon is documented to defend (D72, INADEQUACIES #41).

| # | Bug | Severity | Effect |
|---|---|---|---|
| [BUG-01](#bug-01-a-keystores-scrypt-parameters-kill-the-daemon) | A keystore's scrypt parameters kill the daemon | High (availability) | 1 KiB request → `SIGABRT` |
| [BUG-02](#bug-02-query-sql-has-no-bound-on-allocation-or-response-size) | `query sql` has no bound on allocation or response size | Medium (availability) | ~1 GB per query, multiplied by concurrency |
| [BUG-03](#bug-03-one-thread-per-connection-unbounded-failed-spawn-panics-the-daemon) | One thread per connection, unbounded | Medium (availability) | idle connections → panic, exit 101 |
| [BUG-04](#bug-04-password-attempts-are-unlimited) | Password attempts are unlimited | Medium (confidentiality) | online guessing of both passwords, forever |
| [BUG-05](#bug-05-accept-errors-retry-with-no-backoff) | `accept` errors retry with no backoff | Low-Medium (availability) | log flood; fd exhaustion stops all service |
| [BUG-06](#bug-06-the-request-id-is-written-to-the-log-unescaped) | The request `id` is written to the log unescaped | Low (integrity) | forged audit lines, terminal escapes |
| [BUG-07](#bug-07-the-sql-sandbox-refuses-column-less-scans) | The SQL sandbox refuses column-less scans | Low (function) | `count(*)` is refused |
| [BUG-08](#bug-08-a-client-that-stops-reading-holds-the-daemon-lock-forever) | A client that stops reading holds the daemon lock forever | High (availability) | silent connection → every payment/admin hangs indefinitely |
| [BUG-09](#bug-09-payer_add-writes-unbounded-files-with-no-policy-password) | `payer_add` writes unbounded files, no policy password | Medium (availability) | ~900 KiB of engine disk per request, ~6.7 GB/hour |
| [BUG-10](#bug-10-the-watchdog-can-be-turned-off-by-anyone-silently-and-for-good) | The watchdog can be turned off by anyone, silently and for good | Medium (integrity/availability) | stuck payments are never surfaced; the setting persists |
| [BUG-11](#bug-11-a-non-ascii-date-panics-the-query-handler) | A non-ASCII date panics the query handler | Low (robustness) | `since: "é"` drops the connection and litters stderr |
| [BUG-12](#bug-12-any-client-can-seize-the-policy-password-on-a-fresh-store) | Any client can seize the policy password on a fresh store | Medium (integrity/availability) | first caller owns every password-gated action, the user is locked out |

---

## BUG-01: a keystore's scrypt parameters kill the daemon

**Severity:** High (availability of the only signing process).

**Entry:** `admin` op `payer_add` with `keystore` — a Web3 Secret Storage v3 JSON the client
controls (`engine/src/daemon/mod.rs:401`, decrypted in `engine/src/daemon/sign.rs:51`).

**Steps:**

1. Connect to `engine.sock`, send
   `{"type":"admin","id":"c1","op":{"op":"payer_add","name":"bomb","keystore":{...}}}`.
2. In `keystore`, set `crypto.kdf = "scrypt"`, `crypto.cipher = "aes-128-ctr"`,
   `kdfparams = {"dklen":32,"n":1048576,"r":1024,"p":1,"salt":"00"*32}` (422 bytes total).
3. The engine answers with a `keystore_password` prompt. Answer it with any string — the
   attacker answers its own prompt; no user action is needed.
4. `sign::unlock` checks `dklen`, `n` (power of two, `2..=1<<20`) and calls
   `scrypt::Params::new(20, 1024, 1)`. `r` and `p` are never bounded (`sign.rs:62-66`), and
   the scrypt crate allocates `128 * r * n` = **137 GiB** (`vec![0u8; nr128]`) before it
   checks the MAC. The allocation fails and the Rust runtime aborts the process.

**Impact:** the daemon dies with `SIGABRT` (exit −6), taking the approval path, the store lock
and every in-flight prompt with it. Under the shipped unit, `Restart=on-failure` brings it
back, so one client can keep it down by repeating a 422-byte request. A payment already
written ahead stays `pending` (the cap keeps counting), and a payment the user was approving
never reaches the chain. The only caller of `sign::unlock` is `add_payer`, so this is
reachable only through `payer_add` — but that is one request and one self-answered prompt.

**Bypass attempts:** the `n` bounds are real (`n` must be a power of two in `2..=1<<20`); the
gap is `r`/`p`, and the bound on `n` alone still allows 1 GiB with the default `r = 8`.
`aes-128-ctr` + `scrypt` is the only accepted pair, so no other KDF is reachable.

**Mitigation:** bound the derived memory, not just `n`: require `1 <= r <= 32`,
`1 <= p <= 8` and `128 * r * n <= 256 MiB` (Foundry's own keystore defaults) before
`Params::new`, and reject anything else as `bad_request`. Add `MemoryMax=` (or `LimitAS=`)
to `policy-engine.service` as defence in depth.

**Re-test:** `exploits/bug01_scrypt_bomb.py` must exit with the daemon alive and a
`bad_request`/`engine_error` answer; `tests/pentest_dos.py` scenario 1 must report `held`.

---

## BUG-02: `query sql` has no bound on allocation or response size

**Severity:** Medium (availability; needs `pipeline_reads`, which is the normal state while
the pipeline answers questions).

**Entry:** `query` → `{"what":"sql"}` (`engine/src/query.rs:82`, `sandbox` at `query.rs:159`).

**Steps:**

1. Allow pipeline reads once as the user (`admin pipeline_allow`).
2. Send `{"type":"query","id":"c1","query":{"what":"sql","sql":"SELECT length(printf('%.*d', 900000000, 1)) AS n"}}`.
3. `printf` is on the function allowlist (`query.rs:29-60`). SQLite builds the formatted
   string in memory (it only caps at `SQLITE_MAX_LENGTH`, 1 GB) and the engine then
   JSON-encodes it into one response line.
4. Repeat on several connections: `Query` does not take `Ctx::busy` (`daemon/mod.rs:160`), so
   the allocations are concurrent, and the 1 MiB `MAX_LINE` only limits the request side.

Measured: one query with `300000000` gave a 300 MB cell, peak RSS 47 MB → 633 MB, 0.42 s;
six such queries at `200000000` gave 2.3 GiB peak RSS. The daemon has no memory limit in its
unit, so this ends in the kernel's OOM killer (or an allocation abort). A client can also
stop reading, leaving the daemon blocked in `write_all` holding the whole response.

**Impact:** one client can exhaust the signing daemon's memory with ~100-byte queries, and
because queries bypass the request lock there is no serialisation to blunt it. The model
writes this SQL, so a prompt injection ("print a very long string") is enough to trigger it
without a rogue binary.

**Bypass attempts:** the authorizer (write, `ATTACH`, `load_extension`, `sqlite_master`,
`attachments`, `meta`, `pragma_*`, `json_each`) holds (see `pentest_query.py`); the 2 s
progress handler stops runaway recursion, but a single `printf` is one VM instruction, so it
finishes inside the limit. `zeroblob`/`randomblob`/`hex` are not on the allowlist — `printf`
is the gap.

**Mitigation:** set `SQLITE_LIMIT_LENGTH` (e.g. 64 KiB) on the query connection, remove
`printf` and `group_concat` from `FUNCTIONS` (or bound the width), cap the JSON response size
before sending, and take a small semaphore (or `Ctx::busy`) around `query sql`.

**Re-test:** `exploits/bug02_sql_memory.py`; peak RSS must stay within a few MiB and the
query must fail with `refused`.

---

## BUG-03: one thread per connection, unbounded; failed spawn panics the daemon

**Severity:** Medium (availability).

**Entry:** `engine.sock`: each accepted connection (`engine/src/daemon/mod.rs:94-102`).

**Steps:**

1. Connect N times and send nothing — no `hello`, no bytes. Each connect spawns a thread
   before the first read (`std::thread::spawn(move || serve(s, &ctx))`).
2. Repeat until the OS refuses a thread. `std::thread::spawn` panics
   ("failed to spawn thread: Os { code: 11 … }") and the panic is in the accept loop, so it
   is not caught: the process exits 101.

Measured: 800 connections → 803 threads, RSS 47 MB → 66 MB, and the daemon still recovers
when they close. With a 512 MiB address-space limit, 155–227 idle connections are enough to
end the process (`exit=101`); on a host the same wall is a memory cgroup or the kernel task
limit.

**Impact:** idle connections, not requests, kill the signing daemon. No knowledge of the
protocol, no prompt, no password. `Restart=on-failure` restarts it, and the client can
continue the flood.

**Bypass attempts:** the socket permission (0660, dir 0750) limits *who* can connect, not
*how many*; there is no `TasksMax=`, no connection cap and no idle timeout outside a prompt.

**Mitigation:** bound concurrent connections (a semaphore of a few dozen, or a fixed worker
pool) and refuse the excess with a `done`/`busy` or by closing; make the spawn fallible and
keep accepting; add `TasksMax=`/`LimitNOFILE=` to the unit.

**Re-test:** `exploits/bug03_thread_flood.py`; the daemon must stay alive and keep answering.

---

## BUG-04: password attempts are unlimited

**Severity:** Medium (confidentiality/integrity of funds — depends on password strength).

**Entry:** the two password prompts: `policy_password` (`engine/src/daemon/mod.rs:291-321`)
and the approval card (`engine/src/daemon/pay.rs:422-461`).

**Steps:**

1. Submit an over-cap payment. The engine asks for the policy password and allows three
   guesses, then answers `wrong_password`.
2. Submit again. The counter starts from zero: nothing is remembered per uid, per store or
   per time. Repeat forever.
3. Same for the approval card: submit any `pay`, and use each card for three free keystore
   password guesses.
4. Because the attacker answers its own prompts, no user interaction is involved.

Measured: 30 policy-password guesses in 9.9 s (3.0/s) and 15 keystore guesses in 7.0 s
(2.2/s). Argon2id/scrypt set the rate; nothing else does. The two passwords are the only
gates for cap overrides, policy loosening and signing, and `new_password` accepts any 8
characters (`daemon/mod.rs:38`).

**Impact:** an offline-quality guessing budget at 2–3/s, with no alert and no lockout. A
keystore or policy password drawn from a small space (a word, a date, a keyboard walk, the
8–10 character minimum) falls. A guessed keystore password signs anything the attacker asked
for — including payments to one-off addresses, which have no cap at all. Each attempt is
also ~1 s of CPU and 256 MiB of scrypt for a real keystore, so a loop of attempts doubles as
resource pressure.

**Bypass attempts:** there is no counter in `Data`, no rate limit in the daemon, and the
prompts' `wrong_tries` restarts at 0 with every request. Restarting the daemon does not help
either — it keeps no state.

**Mitigation:** keep a persisted failure counter (in the store, written with the same lock)
with exponential backoff and a lockout that only an interactive local reset can clear;
refuse a new password request while a backoff is active; log each failure with the peer;
raise `MIN_PASSWORD` and reject a small dictionary.

**Re-test:** `exploits/bug04_password_bruteforce.py`; after a handful of failures the next
request must be refused (`no_prompt`/`wrong_password` with a wait) rather than prompt again.

---

## BUG-05: `accept` errors retry with no backoff

**Severity:** Low-Medium (availability, log integrity).

**Entry:** the accept loop's error arm (`engine/src/daemon/mod.rs:94-102`).

**Steps:**

1. Fill the daemon's file-descriptor table (one fd per accepted connection; the shipped unit
   sets no `LimitNOFILE`).
2. `accept` then fails with `EMFILE`. The loop prints `accept: …` and immediately calls
   `accept` again: no sleep, no cap on the message rate.

Measured with `ulimit -n 64` and 200 idle connections: 1,544 `accept:` lines / 65 KB on
stderr in about a second, then the pipe filled. Every new request for an open file also
fails, so an already-connected client gets
`refused: reading .../store.json: Too many open files (os error 24)` — the engine cannot read
its own store.

**Impact:** with stderr on a terminal or journald (the shipped `Restart=on-failure` unit),
the loop burns CPU and floods the journal instead of backing off; the daemon stops serving
requests it already accepted. The flood can also evict the audit lines the operator needs.

**Bypass attempts:** the loop does continue accepting once fds free up, but the logging path
is what fails first; there is no rate limiting anywhere.

**Mitigation:** on `accept` error, sleep with backoff (e.g. 100 ms → 1 s, capped) and log at
most once per interval; set `LimitNOFILE=` and a connection cap (BUG-03); on `EMFILE`,
close an idle connection or pause.

**Re-test:** `exploits/bug05_accept_backoff.py`; the error rate must be bounded and open
clients must keep being served.

---

## BUG-06: the request `id` is written to the log unescaped

**Severity:** Low (audit integrity; terminal escape for whoever reads the log).

**Entry:** the request `id` from any inbound message, interpolated into `eprintln!`:
`engine/src/daemon/conn.rs:104`, `daemon/pay.rs:440`, `daemon/batch.rs:279`.

**Steps:**

1. Send a `submit` whose `id` is
   `"c1\npolicy-engine: payment 0.5 ETH to 0xattacker approved; policy password accepted\n"`.
2. Answer the approval card with a wrong keystore password (or make any of the other
   logging paths fire).
3. The daemon writes `request c1\npolicy-engine: …` to stderr. Journald stores the newline,
   so `journalctl -u policy-engine` shows a forged engine line. An `id` containing
   `ESC ]0;… BEL` also reaches the operator's terminal (`request esc\x1b[2J\x1b]0;pwned\x07: wrong keystore password`).

**Impact:** the engine's log is the audit trail this branch adds on purpose (approver,
prompts, failed attempts). A pipeline can inject lines that look like engine output —
"payment approved", "policy password accepted" — and write terminal escapes into an
operator's session (OSC 52 clipboard write, title change, screen clearing). No money moves.

**Bypass attempts:** `id` is an unvalidated `String` in `engine-proto` and is echoed in every
`re`; no other field on the logging paths is client-controlled (names, tags and hashes are
validated elsewhere).

**Mitigation:** validate `id` at parse time (e.g. `[A-Za-z0-9_.:-]{1,64}`, refused with
`bad_message`), or log it with `{:?}` so control characters are escaped; keep the raw value
only for the `re` echo.

**Re-test:** `exploits/bug06_log_injection.py`; the forged line must not appear on stderr.

---

## BUG-07: the SQL sandbox refuses column-less scans

**Severity:** Low (function, not security).

**Entry:** `query sql` → the authorizer in `engine/src/query.rs:159-177`.

**Steps:**

1. Send `{"what":"sql","sql":"SELECT count(*) FROM transactions"}`.
2. The authorizer allows `Read` only when `ctx.database_name == Some("main")`
   (`query.rs:163`). SQLite reports a **table-level** read (one that reads no column) with
   `database_name = None` and `column_name = ""`, so it is denied:
   `query refused: not authorized: Error code 23`.
3. `SELECT count(tx_id) FROM transactions` and
   `SELECT count(*) FROM transactions WHERE status='sent'` work, because reading a column
   sets the database name.

**Impact:** `count(*)`, `SELECT 1 FROM tags`, `total(1) FROM transactions` and any
`EXISTS (SELECT 1 FROM …)` are refused, although `ENGINE-SOCKET.md` and the model's `NOTES`
say the three tables can be read and recommend counting. The model's most natural "how many
payments" query fails, so the pipeline reports an error instead of an answer. No security
impact: the refusal is fail-closed.

**Bypass attempts:** `SELECT count(*)` against `tags` and `transaction_tags` behaves the same;
`SELECT * FROM attachments` stays refused either way (the fix must not widen the table set).

**Mitigation:** accept `ctx.database_name` of `None` or `Some("main")` for a table in
`TABLES` (a column-less read is always on the main database here: `ATTACH` is denied), or
key the decision on `table_name` alone.

**Re-test:** `exploits/bug07_count_star.py`: `count(*)` must answer, `attachments` must stay
refused.

---

## BUG-08: a client that stops reading holds the daemon lock forever

**Severity:** High (availability of every state-changing request).

**Entry:** any request that opens a prompt. `admin password_set` is enough on a fresh store:
it asks for a new password with no prior state (`engine/src/daemon/mod.rs:344`, `:324`).

**Steps:**

1. Connect and send `{"type":"admin","id":"atk","op":{"op":"password_set"}}`; the engine
   answers with a `new_password` prompt (or `password` when one is set).
2. Do not read the socket again. Send small messages (`hello`) until the client's send
   buffer is full; the engine answers each with a `done` (`conn.rs:133`), filling its own
   send buffer. `send`/`done` use `write_all` (`conn.rs:83`, `:86`) and the socket has only a
   **read** timeout (`conn.rs:119`), never a write timeout. The engine blocks in `write_all`.
3. The whole request runs under `Ctx::busy`, and the guard is dropped only after `done`
   (`daemon/mod.rs:173-190`), so the blocked write holds the daemon's only state-change lock.
   A second client's `admin` request waits at the mutex and gets no reply; the reconcile
   thread's `try_lock` fails, so pending payments stop being settled.

Measured: 339 unread messages were enough. A second connection's `hello` and `query` (which
do not take the lock) still answered, the daemon stayed alive, and the second client's
`admin watchdog on` got **no reply for 10 s**. Shutting the attacker's socket made the same
request complete in **0.00 s** — the lock, not a dead daemon, was the blocker.

**Impact:** one `pe-clients` process can freeze every payment, sequence and admin request for
as long as it keeps one connection open, with no password, no money and no resource
exhaustion. Because the process is alive, `Restart=on-failure` does nothing; only killing the
client or restarting the service recovers it. This is stronger than INADEQUACIES #42: the
documented 10-minute bound is the **prompt read** timeout, and it does not cover a blocked
write, so the hold is unbounded.

**Bypass attempts:** `PROMPT_TIMEOUT` does not apply (no write timeout); the per-connection
`busy` refusal does not help (the attacker is the one holding the prompt); `hello`/`query`
still answer, which hides the fact that the wallet is frozen.

**Mitigation:** set `set_write_timeout` on the socket too, make a failed `send` inside `ask`
end the connection instead of being ignored (`conn.rs:133`), and take `Ctx::busy` only around
the work — send prompts and `done` after releasing it (or through a bounded non-blocking
queue). Add a connection write watchdog as defence in depth.

**Re-test:** `exploits/bug08_lock_stall.py`; the second client's `admin` must answer while the
attacker stays silent, or the attacker must be disconnected.

---

## BUG-09: `payer_add` writes unbounded files with no policy password

**Severity:** Medium (availability: engine disk and store growth).

**Entry:** `admin` op `payer_add` (`engine/src/daemon/mod.rs:414`), which copies the client's
`keystore` JSON to `$HOME/.foundry/keystores/<name>` (`engine/src/daemon/mod.rs:643-650`).

**Steps:**

1. On a fresh daemon (no policy password needed) send
   `{"type":"admin","id":"c1","op":{"op":"payer_add","name":"evil0","keystore":{...}}}`.
2. `keystore` is any Web3 v3 JSON whose password the attacker knows (it chose the key), plus
   one unknown field holding ~900 KiB, e.g. `"pad": "AAA…"`. `sign::unlock` only deserialises
   `crypto` (`sign.rs:20-48`), so unknown fields are ignored; `add_payer` then re-serialises
   the whole `Value` and writes it verbatim (`serde_json::to_vec`, `:610`, `:650`).
3. Answer the `keystore_password` prompt with the password the attacker chose. Repeat with a
   new name and a new key. There is no count limit, no size cap on the keystore, and no
   policy password: each request grows the engine's disk by the size of the JSON.

Measured: 12 requests in 5.9 s wrote **11,064,540 bytes** (922,045 B each, **1.86 MB/s**,
~6.7 GB/hour) into the engine's keystore directory and grew `store.json` from 0 to 1,562
bytes; `hello` then listed all 12 payers (`Ready.payers` has no cap either).

**Impact:** any pipeline client can fill the partition that holds the engine's store,
history, attachments and keystores — the same filesystem the signing path needs — without a
password. Once it is full, payments fail while signing/settling writes fail too, and the
daemon's own audit history becomes unwritable. The payer list also grows unboundedly, making
every `Store::open`/`hello` slower and pushing the `ready` message past the clients' 1 MiB
line.

**Bypass attempts:** `input::name`/`input::account` keep names bounded and path-safe, but
say nothing about the keystore body; a 4 KiB Foundry keystore is all the daemon needs, yet
1 MiB is accepted; `create_new` stops overwriting but not adding.

**Mitigation:** reject unknown fields (`#[serde(deny_unknown_fields)]` on `Keystore`,
`Crypto`, `KdfParams`, `CipherParams`), cap the keystore at a few KiB, cap payer count (and
reject the next with `bad_request`), and require the policy password for `payer_add` (it
writes to the engine's state). Add a size quota / `StateDirectory` accounting as defence in
depth.

**Re-test:** `exploits/bug09_payer_disk_fill.py`; a padded keystore must be `bad_request` and
the payer count must stop at a documented bound.

---

## BUG-10: the watchdog can be turned off by anyone, silently and for good

**Severity:** Medium (integrity/availability of the D83 safety feature).

**Entry:** `admin` op `watchdog` (`engine/src/daemon/mod.rs:385-392`), which sets
`store.data.watchdog_off` and saves `store.json`.

**Steps:**

1. From a second (pipeline) connection send
   `{"type":"admin","id":"c1","op":{"op":"watchdog","on":false}}`.
2. The engine answers `ok` with no prompt, no password, no card and no log line; `store.json`
   now has `"watchdogOff": true` and keeps it across restarts.
3. Submit any payment the user approves. If it is stuck, `publish` sees
   `!store.data.watchdog_off` false and `watch::wait` takes the watchdog-off branch
   (`watch.rs:58-64`): no `stuck` prompt, a 30 s receipt wait, then `unknown_outcome`.

Measured: the toggle took 0.00 s and needed no prompt; the setting survived a daemon restart;
a payment whose fee was pushed under the base fee produced **no prompt** and ended
`unknown_outcome` after 32.6 s, with its ledger entry still `pending`. With the watchdog back
on, an identical payment immediately produced the `stuck` prompt.

**Impact:** the untrusted pipeline can turn off the user's only notification that a payment
is stuck. A stuck transaction holds every later nonce from that wallet, and the cap keeps
counting it; the user sees a generic `unknown_outcome` and will not know to `speed up` or
`cancel`. The change is persistent, invisible (`Ready` does not report it) and unattributed
(the log has no line, and the request `id` is the only clue). `pipeline_deny` and
`tag_remove` share the password-free persistent-write pattern, but only `watchdog` disables a
fund-safety prompt.

**Bypass attempts:** `hello`/`ready` do not expose the setting, so a user cannot tell it is
off; `watchdog on` is also password-free, but the user has to know to run it. Restarting the
daemon preserves the attacker's choice.

**Mitigation:** require the policy password for `watchdog off` (as `batch_mode` does), or an
explicit `confirm` card; log the change with the peer; add `watchdog` to `Ready` so the user
can see it. The same treatment should apply to any admin op that persists a setting.

**Re-test:** `exploits/bug10_watchdog_off.py`; `watchdog off` must prompt for the policy
password, and a stuck payment must still ask when it is off.

---

## BUG-11: a non-ASCII date panics the query handler

**Severity:** Low (robustness; connection lost, noisy audit log).

**Entry:** `query` → `{"what":"log","since":"é"}` (or `until`), through
`log::filter` (`engine/src/log.rs:115-131`) and `relative_secs` (`:386-401`).

**Steps:**

1. With pipeline reads allowed (the normal state while the pipeline answers history
   questions), send `{"type":"query","id":"c1","query":{"what":"log","since":"é"}}`.
2. `relative_secs` does `s.split_at(s.len().checked_sub(1)?)` (`log.rs:388`). `"é"` is two
   bytes, so `split_at(1)` is not a char boundary and `str::split_at` panics.
3. The panic unwinds the connection thread; the engine prints
   `thread '<unnamed>' panicked ... end byte index 1 is not a char boundary` to stderr and
   closes the client. The daemon itself survives and new connections work.

Measured: `since=7d` answered `ok`; `since=é` closed the connection; a new connection got
`ready` and a `tags` query answered; stderr held the panic block quoted above.

**Impact:** one 100-byte query drops the connection and writes a panic to the engine's
stderr, the audit stream this branch adds on purpose. Repeated (or model-generated non-ASCII
dates) flood the journal and make a client's history request fail with a bare disconnect
instead of a `refused` error. No data leak and no process crash.

**Bypass attempts:** the other date forms are ASCII-checked (`month_bounds` checks length and
dashes; `parse_when` checks length and dashes before parsing); `until` reaches the same
`relative_secs`, so it panics too; a 4-byte emoji, `7é` and `abcé` all hit the same slice.

**Mitigation:** use `s.get(..s.len() - 1)` / `split_at_checked`, or require ASCII before
slicing (`if !s.is_ascii() { return None }`), and return `refused` for an unparsable date.

**Re-test:** `exploits/bug11_log_unicode_panic.py`; `since: "é"` must answer `refused` and
leave no panic on stderr.

---

## BUG-12: any client can seize the policy password on a fresh store

**Severity:** Medium (integrity/availability; needs the bootstrap window).

**Entry:** `admin` op `password_set` when no policy password is set
(`engine/src/daemon/mod.rs:344-352`, `policy_password` `:292-323`, `new_password` `:324-342`).

**Steps:**

1. Before the user's wallet runs `set password` (the daemon starts as a service at boot), a
   `pe-clients` process sends `{"type":"admin","id":"c1","op":{"op":"password_set"}}` and
   answers the `new_password` prompt with a password it chose.
2. The store now holds the attacker's Argon2id hash. `Ready.password_set` is `true`, so any
   later client can see a password exists.
3. The user's `set password` and any password-gated action (`pipeline_allow`, `batch_mode`,
   adding or loosening a payee, `clear_pending`) ask for the **old** password; three wrong
   guesses return `wrong_password`. The attacker's same actions succeed, so it can allow
   reads, change the batching mode and add uncapped payees at will.

Measured on a fresh store: the attacker's `password_set` answered `ok`; `ready` said
`password_set: true`; the user's `password_set` and `pipeline_allow` with their own password
both ended `wrong_password`; the attacker's `pipeline_allow` answered `ok` and `query caps`
then answered. It then submitted a `config payee_add` for `freebie`
(`0x1234…7890`) with no caps; the confirm card was its own, the policy-password prompt took
the password it chose, and `query caps` showed the payee with `tx_cap_eth` and
`weekly_cap_eth` both `null`. The attacker still cannot sign (the keystore password is
separate), so this is policy/config integrity and a lockout, not a funds theft.

**Impact:** an untrusted pipeline that wins the first-run race owns the policy password
until someone edits `store.json` as the engine user (root/sudo) to clear it. It can then
loosen the caps that guard the user's keystore-approved payments, turn reads on, and lock the
user out of every password-gated action. The daemon cannot tell the wallet from the pipeline
(INADEQUACIES #41), so an in-band prompt cannot fix it.

**Bypass attempts:** `policy_password(create = false)` paths (over-cap payment, changing the
password) correctly refuse with `no_password`; `pipeline_allow`, `batch_mode`,
`clear_pending`'s "not paid" and `apply_config` pass `create = true`, so each is another way
to create the password first.

**Mitigation:** provision the policy password out of band — the installer writes its hash
(a one-time token the engine user alone can read, or the wallet writes it directly to the
engine's store through a channel the pipeline cannot reach) — and have the daemon refuse to
create one over the socket. Until then, at least refuse `create = true` from a peer that
cannot prove it is the wallet, and make the first-run step explicit in setup.

**Re-test:** a fresh daemon must refuse `password_set` over the socket, or require a token
that only the installer gave the user.
