# Policy Engine: Architecture

The pipeline produces a request in the `output.json` format and sends it to the daemon over `engine.sock`. An LLM shaped that data, so the engine treats it as untrusted. The engine resolves names to addresses, applies the user's rules, shows a human exactly what will happen, and only then sends through `cast` on a testnet.

## Flow

Every request reaches the engine as a message on the daemon's socket (`policy-engine daemon`, D72). The terminal wallet and the [browser extension's native host](EXTENSION-CAMEL.md) relay requests released by CaMeL (D94, D110, Extension D162).

```
client ── submit {pay} over /run/policy-engine/engine.sock (engine-proto, one JSON object per line)
  → input::parse → resolve (saved names, or a bare address as a one-off payee)
  → policy::allows         over a cap: prompt.password (policy password), three tries
  → cast::preflight → cast::mktx_call (one unsigned EIP-1559 transaction per batch::Out:
                           a plain transfer, or a payChunk call for a chunk)
  → prompt.approve         the card, from resolved data only; the answer is the keystore password
  → daemon::sign::unlock_file → sign → check (same nine fields, signed by the payer); key wiped
  → history.reserve + store.reserve (linked, nonce recorded) → per tx: hash recorded in
    both ledgers → daemon::publish (cast publish) → watch::wait → batch::outcomes → settle
  → done {txs: [...]}; a broadcast the node never took is settled not paid
```

The `policy-engine` binary has three commands (D131): `daemon`, `password set` (the first policy password; the socket's `password_set` needs the current one) and `access-mode` (who may connect, D93). The terminal payment path (`run`, `batch`, `log`, `reconcile`, `clear-pending`, `settings`, `tag`, `payer`, `payee`) was removed in D131. The wiring lives in `policy-engine/engine/src/main.rs`. It's shared, so agree changes before editing it.

## Modules and owners

| Module | Branch | Job |
| --- | --- | --- |
| `types.rs`, `main.rs`, `lib.rs` | shared | Contract and wiring. Change only after agreeing. |
| `input/` (`mod.rs`, `pay.rs`, `recurring.rs`, `request.rs`, `declared.rs`, `read.rs`) | development (`pay`), f02_recurring (`recurring`), development (`declared.rs`, `read.rs`, the envelope) | Intent dispatch, the envelope (`requested_at`, `meta`, D91), one strict parser per intent (the Parsed intents in `declared.rs`, the reads in `read.rs`), shared field parsers |
| `store.rs` | development | `store.json`: payers, payees, never-ask list, ledger, password hash, lock |
| `resolve.rs` | development | Name/address lookup (`lookup`) and the `ResolvedTx` it builds (`build`) |
| `caps.rs` | development | Cap breaches and gwei rounding |
| `password.rs` | development | Argon2id policy password |
| `policy.rs`, `policy-engine/policy/` | development | Cedar schema, policy, fail-closed evaluation |
| `admin.rs` | development | The `password set` and `access-mode` subcommands; cap helpers (`cap_change`, `loosens`) |
| `cast.rs` | development | Pinned networks (`PINS`, D92), preflight checks, unsigned transactions (`mktx`), `cast publish`, receipt parsing |
| `ens.rs` | development | ENS name rules and the Sepolia-only lookup with its reverse check (D106) |
| `contracts/src/TestUSDT.sol`, `tests/usdt.rs` | USDT | anvil's planted TestUSDT (at `cast::USDT_ANVIL`; Sepolia uses Aave's test USDT), and USDT end to end on anvil (D186, D188) |
| `rates.rs`, `tokens.rs` | development | The `rate` read (D143): QuoterV2 quotes through `cast call` (`cast::call`), tier choice and spread check, the cache, `require_age` for swaps; and the pinned assets and Uniswap addresses per network |
| `storage.rs` | development | SQLite schema and migrations, `Reader` (read-only) and `Writer` (history, tags, settle) |
| `log.rs` | development | History filters for the `log` query, payment summaries, receipt and node-error lines |
| `query.rs`, `config.rs`, `input/directory.rs` | f03_engine_refactor | `query` answers (directory, caps, schema, sandboxed SQL, `log`, `tx`, `tags`, `responses`, `pending`, `recent`, `mandates`, `context`, and the `status` read) and the `directory` intent's preview (proposed payee and tag changes, tags to hide), D70, D71, D135 |
| `src/daemon/`, `tests/daemon.rs` | f03_engine_refactor | `policy-engine daemon`: the `activity` read from the Ephemery chain indexer (`daemon/activity.rs`, `daemon/indexer.rs`, D145; its GraphQL backend `daemon/graphql.rs`, D153), the socket server and connections (`daemon/conn.rs`), prompts, the pay flow (`daemon/pay.rs`), the watchdog (`daemon/watch.rs`), the password back-off (`daemon/tries.rs`), `directory` approval, `settings` and `preferences` (`daemon/settings.rs`, D135), in-process signing from a keystore (`daemon/sign.rs`), several payees and batching (`daemon/batch.rs`), recurring mandates (`daemon/recurring.rs`), tags on the card (`daemon/tags.rs`, D91), deposit-paid recurring and the executor key (`daemon/autopay.rs`), networks and RPC providers (`daemon/net.rs`, `tests/networks.rs`), payment requests, marked paid or cancelled by the user (`daemon/request.rs`, D102), adding or creating a wallet from a prompt (`daemon/wallet.rs`, D105), D72-D74, D81, D85, D87, D88, D91, D92, D102, D105 |
| `policy-engine/proto/` (`engine-proto`) | f03_engine_refactor | The `engine.sock` message types, shared by the daemon and its clients ([../ENGINE-SOCKET.md](../ENGINE-SOCKET.md)); `sql.rs`: the two SQL mistakes the engine refuses (D148) |
| `policy-engine/wallet/` | f03_engine_refactor | `wallet`: the terminal UI (`main.rs`), `wallet add-wallet NAME KEYSTORE` without the UI for Garuda's install (`addwallet.rs`, D229), the side panel (`panel.rs`), Home (`home.rs`), the Preferences card (`prefs.rs`, D127, D130), the parser of `/` commands (`pipeline.rs`, the old mock pipeline; plain words never reach it, D137), the pipeline child's launcher and sandbox (`helper.rs`, D110), the parser of its replies (`reply.rs`), the model settings (`models.rs`, `setup.rs`, D136), guided onboarding (`onboard.rs`, D112), zkAPI mode persistence, component discovery and the wallet-owned inference UDS proxy (`zkapi.rs`, `server_manager.rs`, `zkapi_proxy.rs`, D156-D157), and the zkAPI panel over the client's management API (`zkpanel.rs`, `zkapi_admin.rs`, D158), with the note's expiry reminders and automatic withdrawal (`zkexpiry.rs`, D159) |
| `policy-engine/scripts/` | f03_engine_refactor | `setup-engine-user.sh` (`--mode dev\|setgid`, D93; no PyTorch prompt since pipeline D120, which removed D144's CPU or CUDA choice) + `policy-engine.service` (the hardened systemd service), `demo.sh` (everything on anvil as your own user), `seed.py` (seeds the demo engine over the socket; `demo.sh` runs it) |
| `policy-engine/bridge/` (its own Cargo workspace) | development, the integration baseline | The browser extension's native host `wallet-host` (`src/bin/wallet-host.rs`): native messaging with Chrome, the allow-listed browser messages, menu actions as fixed-template `submit` intents, approval prompts to the approval window; `src/camel.rs` runs the CaMeL `pipeline.serve` child through the wallet's `helper.rs`, `models.rs` and `trace.rs` (compiled in with `#[path]`) and evaluates plan conditions itself (Extension D150, D162; [EXTENSION-CAMEL.md](EXTENSION-CAMEL.md)). `tests/native_camel.rs` |
| `policy-engine/telemetry/` | development | Observability (D191, [../OBSERVABILITY.md](../OBSERVABILITY.md)): the allow-list, spans with a thread-local current span, cumulative metrics, the OTLP/HTTP JSON exporter thread to a loopback collector, and `relay` for the pipeline's `OT` lines. Used by the daemon, the `wallet` and `wallet-host`; off unless `EF_OTEL=1` |
| `tests/bytecode.rs`, `policy-engine/README.md` | development | Embedded bytecode against `forge inspect`, setup guide |
| `src/batch/`, `policy-engine/contracts/` | development | Mandates and their schedule, contract bytecode and calldata, `cast` calls, `batch.json`, gas profiles and calibration |
| `src/multi/`, `payChunk` in `policy-engine/contracts/` | development | Multi-payee `pay`: modes A/B/B.1/B.2 and `settings.json`, the chunk decider, chunk ids, the watchdog's stuck rule and fee bump |

Branch plans were removed (D58, D113); the decisions they led to are in [DECISIONS.md](DECISIONS.md). D73 removed the spool (D59, D60) and its HANDOFF-PLAN.

## Input contract

The full format of `output.json`, the rules for each field, and how new formats (intents) are added and organised are in [../PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md). That file is the only full statement of the format; this section only points to it.

Every intent, actions and reads, is a `submit` (D91): `{ "intent": "pay", "requested_at": 1794571200, "payer": "savings", "payees": ["alice", "0x…"], "amounts": ["1.0", "0.5"], "meta": {"105": "…"} }`. `input::parse_full` returns a `types::Parsed` (`request`, `requested_at`, `meta`). `Request::Declared` holds every Parsed intent (answered `unsupported`), except `network` (D92) and `wallet` (D105), which the daemon runs; `Request::Read` the reads.

## Shared types (`src/types.rs`)

`Request` comes out of parsing: an enum with one variant per intent (`Pay(PayRequest)`, `Recurring(RecurringRequest)`, `Directory(DirectoryRequest)` (`config` before D135), `PaymentRequest(PaymentRequest)`, `Declared(Declared)`, `Read(ReadRequest)`); a payee is a `PayeeRef` (`Name`, `Address` or `Ens`), so screens and policy branch on the variant, never on the intent string. `ResolvedTx` is the fully resolved transaction, and it's what `cast.rs` and the card (`daemon/pay.rs`) are built from. `CapBreach` records which cap was exceeded and by how much. `Network`, `Preflight` and `Receipt` are the chain-facing types. See the file for the fields.

## Resolution rules

| Situation | Behaviour |
| --- | --- |
| Payer name unknown | Stop with `unknown_payer`. Wallets are added with the `wallet` intent. |
| Known payee name | Use the stored address and caps. |
| Unknown payee name | Stop with `unknown_payee`; add it with a `directory` request. |
| Known address | Show its name and apply its caps. |
| Unknown address | A one-off payee, with no prompt. |
| Typed address already belongs to another payee | Use that payee's caps and warn about the name mismatch. |
| Never-asked or one-off payee | No add prompt. The approval screen warns that no cap applies (D52). |
| ENS name a payee was saved from (D106) | Use that payee's kept address and caps on any network; it isn't looked up again. |
| Unsaved ENS name (D106) | Daemon only, Sepolia only: `ens::resolve` (`cast resolve-name`, then `cast lookup-address` for the reverse check). An address that is a saved payee's uses that payee and its caps; otherwise a one-off payee. Elsewhere `unsupported`. |

Each name maps to one address, and each address to one name.

## Caps and the policy password

- **Caps:** both are optional per payee, in wei, and apply across all of the user's wallets. The **per-transaction** cap limits this payment's value; gas isn't counted. The **weekly** cap limits the rolling 7-day total on this chain, including this payment. It is counted from the config ledger in `store.json` (D66), plus what live mandates can still collect this week (`Writer::reserved`, D85).
- **Over a cap:** the daemon sends a `password` prompt naming the breach; three wrong tries cancel the request.
- **Password storage and entry:** only a peppered Argon2id hash is stored (D104): `pepper1:<PHC>` in `store.json`, with Argon2id's secret input being the 32 random bytes in `pepper` (0600, next to the store, made by the first `password::hash`). A bare PHC string is a hash from before D104; `password::verify` answers `Legacy` for it and the daemon's `policy_password` replaces it with a peppered hash in memory, saved with the request's next store save. `policy-engine password set` reads the first one without echo from a terminal; after that the daemon gets it as the answer to `prompt.password` from its client (the wallet reads it without echo, D72). It is held in `Zeroizing<String>`. There is no flag, env var or file path.
- **What needs the password:** overriding a cap, adding a payee (D69), raising or removing a cap, removing a capped payee, allowing pipeline reads, changing the password, adding a wallet on the daemon (then its keystore password too) or an RPC provider, turning the watchdog off, changing the batching mode (D47), and marking a payment not paid.
- **What doesn't:** adding a first cap, lowering a cap, adding a tag.
- **Setup:** the first password is set by `policy-engine password set` as the engine user. The override flow can never create one.
- **Rules:** at least 4 characters (`password::MIN_LEN`, D104), typed twice when created. Wrong guesses back off across requests (`daemon::tries`, D90).

## Changing settings, preferences and records

Every change is a `submit` intent (D135; there is no `admin` message any more), whether the wallet's slash command built it or the pipeline did. The engine can't tell them apart, so its own prompts are the guard:

| Request | Asks |
| --- | --- |
| `settings` `change_password` | the current policy password, then a new one (`prompt.new_password`). With none set: `no_password`. The first one is set only by `policy-engine password set` as the engine user, which `setup-engine-user.sh` and `demo.sh` run (D90) |
| `settings` `allow_reads` / `deny_reads` | `allow`: the policy password (nothing when already on); `deny`: a confirm. Sets `pipelineReads` in `store.json`, which stays until changed (D70). Refused as a `sequence` step |
| `preferences` (`batch_mode`, `recurring_method`, `watchdog`, `speedup_limit`) | one confirm, a line per real change, then the policy password once: any batching-mode or recurring-method change, `watchdog: false`, or a higher `speedup_limit` (D142). `ready.watchdog` reports the watchdog (D81, D90, D127) |
| `wallet` `add` | a confirm and the policy password, then `keystore_file` and the keystore password (`prompt.keystore_password`), which proves the address; the keystore (at most 8 KiB, scrypt memory at most 256 MiB) is stored still encrypted in `~/.foundry/keystores/<name>` of the engine user; at most 32 wallets (D105) |
| `directory` (payee add / set-cap / remove, tag add / link / unlink / remove) | `prompt.confirm`, then the policy password when a change adds a payee, loosens a cap or removes a capped payee. `uncategorized` can't be removed |
| `tx_control` `clear_pending` | a confirm per stuck payment; the policy password once to mark one not paid (D77) |
| `tx_control` `speed_up` / `cancel` | a `mode` pick when `target: "stuck"` matches several payments, then an `approve` card (D83) |
| `mandate` | a `mode` pick when a reference matches several mandates, then one `approve` card, a transaction per mandate (D85, D87) |
| `deposit` `fund` / `withdraw` / `rotate` | an `approve` card (D87, D88) |
| `network` `use`, `remove_rpc` | a confirm; `add_rpc`: the policy password; `calibrate`: nothing, active network only (D92) |

On the command line, as the engine user only: `policy-engine password set` (the first password) and `policy-engine access-mode dev|setgid` (D93; run by `setup-engine-user.sh --mode`). Neither is reachable over the socket (D131).

## The daemon and `engine.sock` (`f03_engine_refactor`, D72-D74)

```
wallet (TUI) ── `/` commands: the parser (pipeline.rs); words: the pipeline child (helper.rs, stdin/stdout, PIPELINE-STDIO)
   │
   └── /run/policy-engine/engine.sock   0660, group pe-clients, JSON lines (engine-proto)
          │
     policy-engine daemon               systemd, User=policy-engine, hardened unit
          owns store.json, policy-engine.db, encrypted keystores
```

- **Protocol:** [../ENGINE-SOCKET.md](../ENGINE-SOCKET.md). Every client message has an `id`; the engine answers with prompts and one `done` per request. Answering a prompt is the only way a request moves on.
- **Concurrency:** one thread per connection. `submit` (except read intents) and `sequence` take one process-wide lock, so state changes run one at a time; a connection waiting at a prompt refuses its own other requests with `busy`. `query` takes no lock, so another client can read while the first waits at a card.
- **Signing (D74):** the approval card's answer is the payer's keystore password. `daemon::sign::unlock_file` decrypts the Foundry keystore (scrypt, AES-128-CTR, keccak MAC; RustCrypto `scrypt`, `aes`, `ctr`) into a `k256` `SigningKey` that lives only inside `pay::approve_and_sign` and is zeroized on drop. Each unsigned transaction (`cast mktx --raw-unsigned`) is signed in-process (`r` and `s` without leading zeros, so the RLP is canonical), then `check`ed against the approved bytes and the payer's address, then sent with `cast publish`. The key never leaves the process: no argv, env, pipe, file or socket. A wrong password re-shows the card (3 tries); the decrypted key's address must equal the payer's.
- **Process hardening:** `PR_SET_DUMPABLE=0` and `RLIMIT_CORE=0` at start; the socket is bound under `umask 0117`, so it is 0660 from the first moment; each read line is zeroized after parsing (it may hold a password). The systemd unit adds `NoNewPrivileges`, `ProtectSystem=strict`, `ProtectHome`, `PrivateTmp`, `MemoryDenyWriteExecute`, an empty capability set and `LimitCORE=0` (`policy-engine/scripts/policy-engine.service`).
- **Approver:** the history row's `approver` is the client's login name from `SO_PEERCRED`.
- **Access modes (D93):** `store.json` `accessMode`, set by `policy-engine access-mode <dev|setgid>` as the engine user (`setup-engine-user.sh --mode`). `dev`: the login is in `pe-clients`; `query::reads_allowed` needs `pipelineReads`. `setgid`: `wallet` is installed `root:pe-clients` `2750` with an ACL for the login, the login leaves the group, the pipeline is root-owned under `/opt/ef-pipeline` (it runs as the user with the group, so root owning it is what stops anything the user runs, the pipeline included, from rewriting it), and `reads_allowed` passes without `pipelineReads`. The wallet calls `drop_group` (`setresgid` to the real gid) right after `connect`, so file reads (`attach`, `add wallet`) and children (`curl`) run with the user's own groups. `SO_PEERCRED` gives the effective uid, which setgid leaves alone, so the approver is still the user.
- **Requests (D91, D107):** `daemon::submit` parses, then refuses before writing anything a request that is `stale`, carries attachments off a `pay`, or is a read while pipeline reads are off. It writes the `requests` row (`Writer::add_request`), runs the request (`run_parsed`: dispatch), and records the `done` code, when the user answered the card (`Conn::decided_at`) and, only for a request that ended `ok`, its metadata with `finish_request` (`user` ids in `request_meta`, every other id in `request_meta_derived`). Read intents skip the busy lock. Parsed intents stop with `unsupported`.
- **ENS (D106):** `input::payee` classifies anything with a dot as `PayeeRef::Ens` (`ens::name`: ASCII `.eth` only). `resolve::lookup` finds a saved payee by `Payee.ens` (`store.json`, set when the payee was saved from a name) or answers `UnknownEns`; `pay::resolve_all` then calls `ens::resolve` and returns the card lines (`Resolved::line`) with the payments, which `pay::run` and `recurring::create` put first in the card's notes. `config` `payee_add` with `ens` parses to `ConfigChange::PayeeAddEns`; `apply_config` resolves it into a `PayeeAdd` with `ens` set before the preview and adds the line to the confirm.
- **Wallets from a prompt (D105):** the `wallet` intent runs on the daemon's shared context like `network` (it needs no chain). `daemon::wallet::intent` checks the name (`new_wallet_name`: valid, free, at most 32 wallets), asks a `confirm` and the policy password, then sends `prompt.keystore_file` and hands the client's file to `add_payer`, which asks its keystore password and writes it 0600 in the engine's keystore directory, never over an existing file. Only `add` exists: the engine never creates a user's wallet.
- **Responses, receipts and node errors (D103):** `daemon::respond` sends the `done` of every `submit` and `sequence` message and records it (`Writer::add_response`) with the run ids `submit` pushed onto `Conn::runs`. `Receipt.raw` carries the receipt JSON from `cast::parse_receipt` and `Chain::receipt_with_logs`; `Writer::settle` saves it in `receipts` (`save_receipt`), and the mandate scan, executor runs and the BatchPayer deploy save theirs directly. Broadcasts go through `daemon::publish`, which records a failed `cast publish` in `node_errors` with the transaction's hash. `log::receipt_lines` turns a saved receipt into sentences and `log::error_line` an error into one line, for `query tx` and `log --tx` (`log::outcome`).
- **Tags (D76, D80, D91):** `daemon::tags::defaults` picks each payment's tag before the card (linked, else the request's suggestion, else `uncategorized`); the card carries it and every active tag. `tags::edit` applies the edits from the `approve` answer, then `tags::commit` creates new tags and writes links (`payee_tags`), only after approval. `config` `tag_link`/`tag_unlink` set links directly.
- **Daemon limits (D90):** at most 32 connections (`daemon::MAX_CONNECTIONS`; one thread and one descriptor each), an `accept` error backs off 100 ms to 1 s, and a write to a client blocks at most 10 s before that connection ends (`conn::WRITE_TIMEOUT`). Request ids are `[A-Za-z0-9_.:-]{1,64}`; a line is at most 1 MiB; a prompt waits at most 10 min (`conn::PROMPT_TIMEOUT`); a `sequence` has 1 to 8 steps; `requested_at` must be within 600 s back and 60 s ahead (`STALE_AFTER`, `FUTURE_SLACK`); a payment carries at most 8 files. Wrong policy passwords and the card's keystore password are counted in `tries.json` next to the store (`daemon::tries`): after three in a row, 30 s doubling to 15 min. Adding a wallet allows 3 keystore tries per request, not counted. `responses` keeps at most 8 KiB of message and 64 KiB of data (`storage::MAX_LOGGED_*`). `query sql` runs one at a time, with `SQLITE_LIMIT_LENGTH` 16 KiB and at most 256 KiB of rows per answer. `policy-engine.service` adds `MemoryMax=1G`, `TasksMax=128`, `LimitNOFILE=256`.
- **Settling (D77):** `pay::publish` writes the history row and the ledger entry pending, links them (`LedgerEntry.history_id`), and records the hash in both before `cast publish` (write-ahead, D83: the hash is keccak256 of the signed bytes; removed again if the node refuses the transaction). `daemon::reconcile` settles every pending hash on the chain from one receipt lookup, in both ledgers; a thread runs it at start and every 5 minutes under `try_lock` of the busy lock. `clear_pending` reconciles, then asks per stuck entry; "not paid" (policy password) calls `settle_not_paid` and `Writer::abandon` on the linked row.
- **Several payees (D81):** `daemon::batch::ask_mode` asks the user for the mode before the card (a `mode` prompt, the saved one in `settings.json` marked; `daemon::choose_mode` saves a remembered pick behind the policy password, D123), then `daemon::batch::plan` takes that mode, which payees have code, and the payer's BatchPayer (`batch.json`), and runs `multi::plan::decide` with no gas limits: one chunk at most, since 100 payees fit one transaction (D50). A first batch deploys the BatchPayer on its own card (`batch::deploy`, CREATE address from the payer and nonce, code checked against today's runtime). `batch::outs` turns the plan into transactions (the chunk's `payChunk` estimated live, B.2 with D49's headroom); `cast::mktx_call` builds them unsigned. `batch::outcomes` reads a chunk's logs (emitter: the payer's BatchPayer; chunk id from the run id and `C1`) into a per-payee outcome; logs that don't add up leave the payments pending. Publish and `reconcile` both use it. History schema v2 lets the payments of one batch share `tx_hash` (v3 adds `broadcasts`, D83); a batch's gas is split evenly over its rows. EIP-7702 delegation isn't signed on the daemon (`unsupported`).
- **Nonces (D82):** every payment's nonce is recorded in its history row before broadcast. `publish` stops at the first transaction that fails to publish; the later ones (whose nonces would sit behind a gap) are settled not sent. `clear_pending` offers "not paid" only once the payer's mined nonce has passed the payment's nonce.
- **Watchdog (D83):** `daemon::watch::wait` replaces the fixed receipt wait in `publish`: it polls the receipts of every hash the payment went out under, and when the newest is stuck (`multi::send::is_stuck`, or not mined 60 s after it was sent or after the last answer) sends a `stuck` prompt. `watch::replace` re-signs the newest saved transaction at its nonce (`sign::priced`, `sign::repriced`, `multi::send::bump`), or builds a 0 ETH self-send for a cancel, on an `approve` card, and saves it in the history's `broadcasts` table (schema v3). `watch::by_hash` is the same for `speed up <hash>` and `cancel <hash>`. `reconcile` tries each payment's broadcasts, newest first; a mined cancel settles its payments `dropped` (gas only). Settling records the gas limit and max fee of the transaction that was mined (`watch::signed_of`).
- **Recurring (D85, D86):** `daemon::recurring::create` parses with `batch::mandate::from_recurring`, refuses a start before today, resolves payees like a payment (`pay::resolve_all`), adds the reserved headroom and the mandate's worst week to each payee's week total, and runs `pay::override_caps`. It checks the payer's code (empty or the BatchExecutor: delegate; the MandateExecutor: plain self-call; anything else: `unsupported`) and the MandateExecutor's (missing: deploy it through the CREATE2 deployer first), estimates the self-call with `eth_estimateGas` and a state override giving the payer its future code (plus 25,000 per authorization and a margin), and shows one card. `pay::approve_with_key` then signs every transaction with the key: the type 4 setup is built after the prompt (`sign::authorize`, `sign::unsigned_7702`) and its authorization re-read (`sign::authorizations`). Transactions go out in order through `broadcasts` and `watch::wait` (`recurring::send_all`). `recurring::change` does pause, resume, cancel and revoke the same way. `recurring::scan` (called by `reconcile`) logs the mandates, their events and each collected cycle from the payer's logs (D86); `recurring::list` answers `query mandates` with `mandate(id)` and `collectable(id)` read from the chain.
- **Recurring from a deposit (D87, D88):** with `method: "batch_payer"` `recurring::create` hands the resolved mandates to `autopay::create` after the caps. It refuses payees with code, makes the payer's executor key if it has none (`executors/<payer address>.json`, encrypted with `executors/password`; `sign::new_keystore`), and shows one card: deploy the payer's `RecurringPayer` with the mandates and the deposit (`deposit_cycles`, or the whole schedule) and fund the executor's gas budget, or `addMandates` on the one recorded in `meta` `rp:<chain>:<payer address>`. Transactions go through `recurring::send_all` like the 7702 ones. `autopay::tick`, called by `reconcile` before the scan, asks each RecurringPayer `dueNow(id)` for its active mandates, splits the due ones into runs that fit `plan::limits`, and has the executor sign and send `runDue(ids)` with no prompt (`meta` `rp_run:` until mined, re-sent at higher fees after 10 minutes). The scan reads each RecurringPayer's logs as well as each wallet's, and logs them under the wallet. `autopay::manage` does `recurring_fund`, `recurring_withdraw` (with the executor's gas sweep) and `recurring_rotate`; `autopay::wallets` adds the `deposits` part of `query mandates`.
- **Wallet side panel (D84):** `wallet/src/panel.rs` draws the Card view (the open `approve` card, else the last one with its outcome) or the History view (a quiet `log` query, `limit` 20, refreshed on `ready` and every 30 s while no request is open, only while pipeline reads are on; otherwise empty) beside the chat, from 100 columns. Prompts stay modals.
- **Wallet card layout (D211):** `wallet/src/look.rs` lays out continuation lines and maps full-value hovers to the rendered cells. Buttons provide their own hit rectangles. The modal and popup renderers in `wallet/src/main.rs` keep the action rows outside the scrolling body.
- **Wallet motion (D217–D219):** `wallet/src/main.rs` moves the wordmark in both directions between Home and Chat. `wallet/src/effects.rs` animates panel borders and the Ask outline while typing.
- **Sequences (D78):** `daemon::sequence` runs 1 to 8 steps under the busy lock, each as its own `submit`; a `network` step is refused, and the first step that doesn't succeed ends the request.
- **Payment requests (D102):** `daemon::request::run`: `create` resolves the receiving wallet and the counterparty (a saved name, an address or an ENS name), shows a `confirm`, writes a `payment_requests` row and returns its EIP-681 link; `mark_paid` and `cancel` close a pending one on a `confirm`. Nothing is signed or sent.
- **Summaries (D95):** `log::summary` fills a fixed template from resolved data for each `done.txs[]` entry and history row; no model writes it.
- **The `network` intent (D92):** `daemon::net::intent`: `use` (optionally through a named provider) and `remove_rpc` go through a `confirm`, then the chain-ID check; `add_rpc` asks the policy password, then checks it. At most 32 user-added providers, URLs at most 512 bytes.
- **Not built:** batching one-off payments through an EIP-7702 delegation (I38); the daemon answers `unsupported` for a wallet whose saved method is `Delegated`.

### The `wallet` client

- **Pipeline child (D94, D109, D110):** `helper.rs` starts `python -I -m pipeline.serve` (dev: `<repo>/.venv`, `--pipeline <repo>` to point elsewhere; setgid: `/opt/ef-pipeline/venv` after `check_owned`, root-owned and not group- or other-writable up to `/`) through `wallet --sandbox-exec`, which drops `pe-clients` and applies Landlock before `exec`. Environment cleared; `HOME` and `TMPDIR` are a private `0700` session dir removed on exit. Lines are parsed strictly (`helper::parse`); `query` lines are forwarded on `engine.sock` only for `context`, `schema` and `recent` (without results); `reply` goes through `reply.rs` into the same `act()` as `/` commands. Protocol: [../PIPELINE-STDIO.md](../PIPELINE-STDIO.md).
- **Routing (D137, D138, D224):** the wallet handles slash commands locally. Its screen commands run first, followed by `pipeline::slash` for queries and intents. `/help`, autocomplete and usage hints use the same command descriptions. `pipeline::stale` rejects retired forms. Other prompts pass the prompt guard (D118) and go to the pipeline child. When the models cannot run, the wallet points to Preferences (F6) and `/help`. The child's `ui` lines become TUI dialogs (`confirm`, `choose`, `fallback`) and panels (`show`).
- **Model settings (D136):** `models.rs` keeps `models.json` (`$XDG_CONFIG_HOME/wallet/` or `~/.config/wallet/`, `0600` in a `0700` dir, written to a temp file and renamed): the Planner (P-LLM) and the Extractor (Q-LLM, or `null` for the same as the Planner), each `{provider, model, url}` with `url` only for `custom`. Keys are in `<provider>.key` (`0600`) or the provider's env var (`GROQ_API_KEY`, `OPENAI_API_KEY`, `OPENROUTER_API_KEY`, `CUSTOM_API_KEY`), which wins. An earlier revision file (`pllm`/`qllm`, keys inside, D111) is converted on load: its keys go to key files unless one exists, its fallbacks are dropped. Any other bad file is moved to `models.json.bad` on the next save. `to_config` builds PIPELINE-STDIO's `config`. `setup.rs` holds the loaded settings and `ready()` (saved, and both roles have a key or need none); the pipeline child starts only once it is Ok, and the mock answers until then.
- **zkAPI setup and process ownership (D156–D157, D210):** When Maximum is selected, the wallet checks for a loopback SOCKS5 relay in the saved zkAPI client profile before starting the pinned `zkapi-clientd` 0.1.6. The wallet checks readiness in the background and starts and reaps only the Go client, which supervises its own companion. Both sockets live in the private profile directory. Missing setup, funding, or Tor leaves Maximum selected and pending. Remote models fail while the protected socket is unavailable. F7 opens guided setup and retry.
- **zkAPI panel (D158):** F7 opens `zkpanel.rs`. Its jobs run on threads and report through `Ev::Zk`; each calls the Go client's management API through `zkapi_admin.rs` (bearer key from `config.json`, `management-token`, UDS only) and checks every status and quote against the configured chain. Fund, withdraw, return and top up go quote → `authorize` (the engine's policy-password prompt, lines from the checked quote) → the client's `approve` → polling to the end, as upstream's CLI does. Terminal actions (first funding, network, recovery) stop the client, run `zkapi-clientd config …` through `server_manager::open_config_terminal` with the TUI suspended, then start it again. The client's stdout and stderr go to `clientd.log` (`0600`); `last_log_line` shows its newest line on failure. Onboarding can select Maximum and direct the user to guided funding in F7.
- **zkAPI note expiry (D159):** once per wallet run, when the client is up (or from the saved record when zkAPI is off), `zkpanel.rs` reads the note's `expiry_ts` from the companion's `/wallet/status` (`zkapi_admin::note_expiry`) and `zkexpiry.rs` decides the stage: a reminder from expiry − 16 days, and in the last 7 days either the automatic withdrawal approved for that note (no password; quote, checks, `approve`, followed to `complete`) or a red warning. The record (note, expiry, approved destination) is a private file next to the zkAPI mode file; each status refresh keeps it in step with the client. The F7 **Expires** row shows the date, the days left and the approval; **[A]** sets or clears it.
- **Onboarding (D112):** `onboard.rs`, started by the first `ready`, or by saving models that can run, once per run on a fresh install (no policy password or no wallet) while the pipeline runs; `onboard` restarts it. Steps: password, wallets, payees, caps, network, examples. Each answer is a normal message, sent with the step's question as the turn's `hint`.
- **Preferences (D210):** F6 or `/prefs` opens the overview. Privacy has one selector, with zkAPI setup and status in Maximum. The assistant-read switch defaults on and is stored in the wallet's private config. When off, the wallet withholds context and rejects read-bearing assistant replies without hiding dashboard or typed reads. Planner and Extractor each open a guided Local or Remote card. Payment defaults open their own card and use the existing daemon confirmations. Change the default wallet for this session from the header or `/use wallet`. Click the current wallet in the dropdown to copy its full address.
- **Getting started (D136):** `home::getting_started` lists models, policy password, a wallet, payees (when reads are on) and the network, each with a ✓ or ✗ and how to do it; Home draws it on top until every item is done. Fixed text only.
- **Document filtering (D220):** `/filter` and the Filtering button below Ask open the Document filtering row directly below Privacy mode in Preferences. The wallet saves the selected level in `document-filtering.json` next to `models.json`. Changes apply to content the pipeline checks from then on.
- **Parser (the old mock pipeline):** `wallet/src/pipeline.rs` maps a `/` command to a `Reply` (`Chat`, `Unknown`, `Table`, `Submit`, `Sequence`, `Plan`, `Query`, `AddWallet`, `Networks`, `Pref`, `Blocked`). A `Plan` holds `Item`s with `If`/`Cond` branches the wallet evaluates against engine reads; the plan is written once from the prompt alone (pipeline D50). Slash commands that change settings, preferences or records build the same intents the pipeline would and send them as `submit` (D130, D135).
- **Attachments:** `/attach <file>` or Ctrl+O, at most 512 KiB in all, copied `0600` into the session dir and named to the pipeline (`attach`), which checks it and answers with a `$docN` handle; the wallet adds the file to the `submit` the reply's `attach` map names. No file text goes into a prompt.
- **History exports:** `export.rs` writes CSV and JSON files to `~/wallet-exports` with mode `0600`.
- **Flags:** `--socket <path>`, `--payer <wallet>`, `--pipeline <repo>` (dev mode only; else `EF_PIPELINE_DIR`, else the checkout the binary was built in). `--sandbox-exec` is internal: the wallet runs itself with it to start the child.

### Pipeline queries

- **`query` reads without the store lock** (`store::load`), so it works while a payment waits at its card. `save` replaces the file by rename, so a read sees a whole file.
- **Read intents (D91):** `status` is `query::status`, built from the other reads (`caps`, `mandates`, `pending`, `tags`, the directory) plus `cast::balance` per wallet; `history` and `insight` build `Query::Log` and `Query::Sql` and go through `query::answer`. `query context` (`query::context`) returns names only; `query recent` returns requests with their `user`-trust meta (`query::USER_META`).
- **`query sql` sandbox** (`query::sandbox`):
  - `storage::Reader`'s connection, opened `SQLITE_OPEN_READ_ONLY` with `query_only=ON`;
  - a rusqlite authorizer (feature `hooks`) that allows `SELECT`, recursive CTEs, reads of the tables in `query::TABLES` in `main`, and calls to the functions in `query::FUNCTIONS`, and denies everything else;
  - a progress handler that stops the query after 2 seconds;
  - one statement (rusqlite refuses a second), `stmt.readonly()` checked, at most 1000 rows.
- **`query caps`** comes from `store.json`'s ledger (the source of the weekly cap, D66), plus what live mandates can still collect, read from the history DB (`Reader::reserved`, D85).
- **`rate`** (D247) is answered by `daemon/market.rs` using public Kraken USD tickers for ETH, USDC and USDT. It works across the supported testnets, follows the engine’s Tor preference, and caches a valid price snapshot for 15 s. Sepolia execution quotes remain in `rates.rs` (D143, D183).
- **Not built:** `query recent` with `results: true` is answered `unsupported`.
- **`directory`** is previewed on a copy of the store (`config::preview`; any failure refuses the whole request), shown as `prompt.confirm`, then saved after the password where needed. Tags go into the history.
- The shapes and the pipeline's side are in [../PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md) sections 3.2 and 8.

## Cedar

Files: `policy-engine/policy/schema.cedarschema`, `policy-engine/policy/policy.cedar`.

One `permit` and one named `forbid` per rule (D204): a payment is allowed unless a forbid matches, and the `@id`s of those that match are the reasons the password prompt lists and the decision record keeps.

```cedar
@id("send") permit (principal, action == Action::"send", resource);
@id("payee-weekly-cap-eth") forbid (principal, action == Action::"send", resource)
when { !context.passwordVerified && context.asset == "ETH" && resource has weeklyCapGwei && context.weekTotal > resource.weeklyCapGwei };
// ... and payee-tx-cap-*, wallet-tx-cap-*, wallet-weekly-cap-* per asset, unknown-asset,
// unsaved-blocked, unsaved-needs-password, payee-cooling-off
```

| Rule | Stops | Password overrides |
| --- | --- | --- |
| `unknown-asset` | an asset other than ETH, USDC, USDT | Never |
| `payee-tx-cap-*`, `payee-weekly-cap-*` | a payment over the payee's cap, per asset (D187) | Yes |
| `wallet-tx-cap-*`, `wallet-weekly-cap-*` | a payment over the wallet's own limit, counting everything the wallet sent this week to anyone, the request's earlier payments and what its live mandates can still collect (D205) | Yes |
| `unsaved-blocked` | an address that isn't a saved payee, when the user's rule is `block` (D206) | Never |
| `unsaved-needs-password` | the same, when the rule is `password` | Yes |
| `payee-cooling-off` | a payee saved less than the user's cool-off ago (D207) | Yes |

- **Entities:** `Wallet` (payer) and `Payee` (recipient), both keyed by lowercase address. A payee's caps and a wallet's limits are optional attributes; `Payee.saved` is false for a one-off address. The engine computes totals and the payee's age in Rust and passes them as context (`walletWeekTotal`, `payeeAgeSecs`, `cooloffSecs`, `unsavedRule`), so the policy does no arithmetic.
- **Why forbids are safe here:** Cedar skips a forbid that errors, which would turn it into an allow; `policy.rs` treats any evaluation error as a denial before reading the decision, and `policy-engine/verify` proves no schema-valid request makes any rule error (D208).
- **Decisions are recorded (D204):** every evaluation, denials included, goes to the history's `policy_decisions` table (schema v12) with the policy's SHA-256 (`policy::sha256`, over the policy and schema), the rules, the amount and both totals. `query tx` shows them; the card ends with "Checked by policy <hash>"; `query policy` (`/policy` in the wallet) shows the text the hash is of.
- **Proven (D208):** `policy-engine/verify`, its own workspace, proves with Cedar's symbolic compiler and cvc5, over every request the schema admits: no rule errors; nothing over a payee cap or a wallet limit is allowed without the password, per asset; only the pinned assets; `block` is final; the password and cool-off rules hold; the policy is never looser than the one before D204 (`policy/legacy-D187.cedar`). Run with `CVC5=<cvc5 1.3.1> cargo test --manifest-path policy-engine/verify/Cargo.toml`.
- **Numbers:** exact arithmetic happens in Rust as `U256`. Cedar gets gwei as `Long`, with amounts rounded **up** and caps rounded **down** (caps above `i64::MAX` gwei clamp down). An amount too large for `Long` stops the run.
- **Fail-closed:** the policy is a conditional `permit` only, so default-deny catches anything else. Any Cedar evaluation error stops the run with an error, so it can never become an allow.
- **`if ... then ... else true`:** strict validation rejects `!(resource has x) || resource.x ...` because it can't prove the access safe.
- **Tamper-resistance:** the policy and schema are compiled in with `include_str!` and strictly validated on every evaluation.

## Execution and approval (`development`)

`cast.rs` and the daemon's card builder (`daemon/pay.rs`) only see a `ResolvedTx`. The card is built from resolved data and preflight numbers, never from pipeline text.

### Preflight

Order matters:

| Step | Check |
| --- | --- |
| 1 | `cast chain-id` equals the configured chain ID |
| 2 | Read the payer's balance |
| 3 | Read `eth_gasPrice`; the max fee is twice that. Reject `balance < amount + 21,000 × maxFee` |
| 4 | `cast estimate` the payee with the payment value |
| 5 | Reject an estimate above 100,000 gas (D56), then `balance < amount + gasUnits × maxFee` |

Step 3 exists because `cast estimate` fails with a raw RPC error when the account cannot cover the value and gas. A plain value transfer cannot use less than 21,000 gas, so the floor is safe. Step 5 uses the real estimate.

`cast::mktx_call` builds the unsigned transaction with exactly `gasUnits` as the gas limit and `maxFee` as the EIP-1559 max fee, so the node's balance check is the one preflight did (D19). `Preflight.gas_price_wei` holds the max fee.

### Approval card

The daemon sends the card as a `prompt.approve` ([../ENGINE-SOCKET.md](../ENGINE-SOCKET.md)): `engine_proto::Card`, built in `daemon/pay.rs` from the `ResolvedTx` list and preflight. It carries both full 42-character EIP-55 addresses, the amounts, gas and total as upper bounds ("at most": units × max fee), the balance after, known-payee or one-off status ("no cap applies" for a one-off payee), cap usage, the tags (D91), notes, and the network with its chain ID. The `wallet` (or the extension's approval window, through `wallet-host`) draws it and answers with the keystore password; nothing the model wrote is on it.

### Sign, publish and receipt

`daemon::sign` decrypts the payer's Foundry keystore with the password from the card, signs the unsigned transaction and checks the signed one against it (same nine fields, signed by the payer); the key is wiped when the call returns (D74). `--private-key` is never used. `daemon::publish` records the hash in both ledgers, then broadcasts with `cast publish`, with the RPC URL in `ETH_RPC_URL` and stderr passed through `cast::scrub`, which removes the URL's key (D54). `watch::wait` polls the receipts (D83):

- `status: 0x1` sets `Receipt.success = true`.
- `status: 0x0` sets `Receipt.success = false`; the transaction was mined and reverted.
- No receipt yet: the entry stays pending and still counts toward the weekly cap until the settling pass or `tx_control` `clear_pending` settles it (D55, D77).

### Tests

The rules, the commands and the tiers are in [../TESTING.md](../TESTING.md); the generated list of every test is `reference/TEST-INDEX.md`. The integration test files:

- `engine/tests/daemon.rs`: the daemon on anvil, driven over its socket the way the wallet does, from setting the password to a paid card checked on chain.
- `engine/tests/networks.rs`: the network and RPC provider rules.
- `engine/tests/bytecode.rs`: the embedded contract bytecode against `forge inspect` (D131).
- `engine/tests/chain_sync.rs`, `engine/tests/chain_sync_graphql.rs`: the chain indexer's sync over JSON-RPC and GraphQL (D145, D153).
- `wallet/tests/sandbox.rs`: the pipeline child's Landlock launcher (D110).
- `bridge/tests/native_camel.rs`: `wallet-host` with a fake engine socket and a fake pipeline child: a browser turn reaches the child and its released request is submitted. The bridge is its own Cargo workspace, so `cargo test --workspace` skips it: run `cargo test --manifest-path bridge/Cargo.toml` from `policy-engine/`.

## Store and history

Two files, two jobs.

| File | Holds | Path |
| --- | --- | --- |
| `store.json` | Configuration: payers, payees, never-ask list, password hash, the ledger the weekly cap counts, RPC providers, the active network and the switches | `$XDG_CONFIG_HOME/policy-engine/store.json` (fallback `~/.config`; `--store`) |
| `policy-engine.db` | Transaction history for the `log`, `tx` and `sql` queries, the tag list, requests and responses | `$XDG_STATE_HOME/policy-engine/policy-engine.db` (fallback `~/.local/state`; `--db`) |

Beside `store.json`: `store.lock`, `pepper` (the password hash's secret input, D104; back it up with the store), `tries.json` (D90), `batch.json` (BatchPayer setups, profiles, mandate progress), `settings.json` (the saved batching mode and recurring method, D123; the batching method per wallet), `executors/` (executor keys and their password, D88). Beside the database: `attachments/` (D79).

None of them is ever committed.

### `store.json` (config)

`$XDG_CONFIG_HOME/policy-engine/store.json` (falls back to `~/.config`; `--store` overrides it).

- **On disk:** the directory is `0700` and the files are `0600`. Writes are atomic (`store.tmp` then rename). An exclusive lock on the sibling `store.lock` is held for each state-changing request, because locking `store.json` itself would be lost on rename. A second holder (another daemon, or `password set` / `access-mode` while a request runs) fails straight away instead of waiting.
- **Payers:** `{name, address, keystore account}`. No private keys are stored. The keystore account must be a plain file name (`a-z 0-9 . _ -`, not starting with `.`) because it names a file in the engine user's `~/.foundry/keystores`.
- **Payees:** `{name, address, txCapWei?, weeklyCapWei?, ens?}` (`ens`: the name it was saved from, D106).
- **Switches:** `pipelineReads` (D70), `watchdogOff` (D83), `speedupLimit` (D142), `accessMode` (D93).
- **`neverAsk`:** a list of normalised names and addresses, written by the terminal path's add prompt. Nothing reads or writes it since D131; it stays in the format so older stores still load.
- **Ledger entries:** `{id, chainId, payee, wei, timestamp, status: pending|sent|reverted, txHash?, overridden, request?, historyId?}`. `request` is the SHA-256 of the submitted request JSON the payment came from (the daemon's `submit`), for audit only. `historyId` is the daemon's history row for the same payment (D77). Pending and sent entries count toward the weekly cap; reverted entries don't. `admin clear_pending` settles pending entries by receipt or by the user (D55, D77).
- **RPC providers (D92):** `rpcs: [{network, name, url}]` and `active: {network, rpc: {<network>: <provider>}}` ("How RPC works" below). A `url` may hold an API key, so the file stays `0600` and is never committed.
- **Validated on load:** names in normal form, plain keystore account names, no repeated name or address (D53); providers on pinned networks only, with http(s) URLs and names that don't shadow a preset; `active` names pinned networks only. A failure stops every command.

### `policy-engine.db` (history)

`$XDG_STATE_HOME/policy-engine/policy-engine.db` (falls back to `~/.local/state`; `--db` overrides it). The daemon writes a row for every payment, batch and collected cycle; the weekly cap does not read it (D61, D66).

- **On disk:** directory `0700`, database `0600`, `journal_mode=WAL`, `synchronous=FULL`, `busy_timeout=5s`, foreign keys on. Schema version lives in `PRAGMA user_version`. The `-wal` and `-shm` files are chmodded to `0600` after every write.
- **Two connections:** `storage::Writer` is the only writer (`reserve`, `settle`, tags, the settling pass). `storage::Reader` opens the file `SQLITE_OPEN_READ_ONLY` with `query_only=ON`, so a `log` or `sql` query cannot change a row and therefore cannot change a cap.
- **Tables:** `transactions`, `tags`, `transaction_tags`, `attachments`, `meta`, `broadcasts` (v3, D83), `mandates` and `mandate_events` (v4, D86; v5 adds `mandates.contract_address`, the `mandate_events` kinds `run`, `unpaid`, `deposit`, `withdraw` and `executor`, and `amount_wei`, D89), and in v6 (D91) `requests` (one row per `submit`: `requested_at`, `received_at`, `decided_at`, `intent`, `request_sha256`, `approver`, `code`), `request_meta` (`run_id`, `meta_id`, `value`) and `payee_tags` (one linked tag per address). v6 also adds `transactions.block_time` (the including block's timestamp, `cast block`) and `settled_at` (when the engine settled the final status). v7 (D102) adds `payment_requests`: one row per approved `request` (the receiving wallet's name and address, the counterparty's name and address, `amount_wei` and `amount_gwei`, the EIP-681 `uri`, `status` `pending`/`paid`/`cancelled`, changed only by the user, and `settled_at`, when it was), joined to `requests` on `run_id`. v8 (D103) adds `receipts` (`tx_hash`, `chain_id`, `raw`, `saved_at`), `node_errors` (`chain_id`, `tx_hash`, `run_id`, `stage`, `message`, `at`) and `responses` (`re`, `kind`, `run_ids` as a JSON array, `peer`, `ok`, `code`, `message`, `data`, `truncated`, `at`). v9 (D107) adds `mandates.align_days` (the RecurringPayer's `Terms.alignDays`, read by the scan; 31 for pre-v9 batch_payer rows) and `request_meta_derived` (metadata ids outside `query::USER_META`, which the SQL sandbox can't read). In v4 `transactions` also has `cycle` and `due_at`: a collected recurring cycle is a row with `schedule_id` (the on-chain mandate id), `cycle` and `due_at`, unique per `(chain_id, payer_address, schedule_id, cycle)` (`ux_cycle`). `meta` keeps the mandate scan's last block per payer or RecurringPayer (`mandate_scan:<chain>:<address>`), each wallet's RecurringPayer (`rp:<chain>:<payer address>`), the executor's runs in flight (`rp_run:<chain>:<payer address>`) and the last short-deposit run (`rp_short:<chain>:<payer address>`) and each mandate transaction's approver and request (`mandate_tx:<first hash>`).
- **Attachment files (D79):** the daemon writes an approved payment's files to `attachments/<sha256>` next to the database (directory 0700, files 0600, written to `<sha256>.tmp` and renamed), before any row is written, and inserts one `attachments` row per file per history row (`Writer::add_attachment`). The same content is stored once.
- **Money:** `amount_atomic` is an exact decimal `TEXT`; `amount_gwei` is an `INTEGER` for SQL aggregates. SQLite has no unsigned 256-bit integer, and `SUM` on wei either overflows `i64` above 9.22 ETH or loses precision through `REAL`.
- **Fields deliberately absent:** `direction` (received ETH gets its own database), fiat values, timezone columns, tag hierarchy, and any LLM confidence/model metadata. See [INADEQUACIES.md](INADEQUACIES.md).
- **Time:** `occurred_at` and `created_at` are Unix seconds in UTC. A request's timeline is `requests.requested_at` (the prompt, pipeline clock) → `received_at` → `decided_at` (the card answered) → `transactions.occurred_at` (sent) → `block_time` (mined) → `settled_at` (D91). `block_time` is filled on the daemon's pay path only (INADEQUACIES #55). The client converts an IST calendar window to a UTC range before querying; the engine never guesses a timezone.
- **Tags:** a flat, user-owned list. `uncategorized` is seeded. The tag is suggested per payment and decided on the card (D91); a new name typed on the card is saved only once the payment is approved. Hiding a tag (`admin tag_remove`) keeps its history.
- **Write-ahead:** the row is written `pending` before broadcast, so a crash leaves a pending row instead of a missing one. The settling pass settles it once it has a hash, which the daemon records before broadcast (D83).
- **Approver:** the client's login name from `SO_PEERCRED` (D72).
- **Attachments:** rows point at files outside the database (`path`, `sha256`, `size`); see "Attachment files" above.
- **Migration:** `import_legacy` copies `store.json`'s ledger into `transactions` once, tagged `uncategorized`, so the history shows payments made before the upgrade.

### Reading the history

Over the socket only: `query log` (the filters in `log::LogArgs`: since, until, month, tags, payee, status, tx, limit), `query tx`, `query sql` (sandboxed, read-only) and `query responses` ([../ENGINE-SOCKET.md](../ENGINE-SOCKET.md)). The wallet's `history`, `tx` and `responses` commands send them. `query log` with `format: csv` or `json` answers an export envelope (`query::log_answer`, D132): the CSV is written by `log::csv` (RFC 4180, a leading `'` on fields a spreadsheet would run as a formula). Every `log` answer is at most `MAX_LOG_ROWS` (1000) rows and is trimmed from the oldest end to fit one line (`MAX_LINE`); an export reports `truncated`. The wallet's `export history` saves it (`wallet/src/export.rs`). The settling pass every 5 minutes settles pending rows against their receipts; `admin clear_pending` settles the rest, by receipt or by the user (D77).

## How RPC works

`cast` talks to a node's HTTP JSON-RPC endpoint. **Signing happens locally**: in the daemon from the Foundry keystore (D74), so the provider only sees the signed transaction.

**Chain traffic through Tor (D185, D210).** While Enhanced or Maximum has enabled chain Tor, `daemon/tor.rs::apply` sends every `cast`, calibration's `anvil --fork-url` and the indexer's `curl` through `socks5h://` at `POLICY_TOR_SOCKS` (default `127.0.0.1:9050`); a loopback URL goes direct. Tor down fails the call with a message naming Tor, never a direct retry.

| Step | cast | RPC |
| --- | --- | --- |
| Network check | `cast chain-id` | `eth_chainId` |
| Balance | `cast balance` | `eth_getBalance` |
| Gas price | `cast gas-price` | `eth_gasPrice` |
| Gas estimate | `cast estimate` | `eth_estimateGas` |
| Send (daemon) | `cast nonce`, `cast mktx --raw-unsigned`, `cast publish`, `cast receipt` | `eth_getTransactionCount`, `eth_sendRawTransaction`, `eth_getTransactionReceipt` |
| Block time | `cast block` | `eth_getBlockByNumber` |
| ENS (Sepolia only) | `cast resolve-name`, `cast lookup-address` | `eth_call` |

**Networks are pinned in code; RPC providers are user data (D92).** `cast::PINS`:

| Network | Chain ID check | Presets (first = default) |
| --- | --- | --- |
| `sepolia` | 11155111 | `publicnode` `https://ethereum-sepolia-rpc.publicnode.com` |
| `ephemery` | 39438165..=39438999 (39438000 + iteration; a new iteration at each ~28-day reset; the range starts at the iteration current when pinned) | `ephemery-dev` `https://rpc.ephemery.dev`, `bordel` `https://otter.bordel.wtf/erigon` (both community nodes; may be down) |
| `hoodi` | 560048 | `publicnode` `https://ethereum-hoodi-rpc.publicnode.com` |
| `anvil` | 31337 | `local` `http://127.0.0.1:8545` (development only) |

The packaged Ubuntu companion installs `ef-wallet-anvil.service` on Linux and WSL. It runs as a dedicated dynamic user, starts before the policy engine when both units are started at boot, and checks the pinned chain ID before completing startup. Anvil binds to loopback, generates no unlocked accounts, and stores local chain state under `/var/lib/ef-wallet-anvil` (D241).

- `cast::pin()` accepts those four names, case-insensitively. Any other name is an error, so mainnet can't be reached. `cast::network(name)` is a pin through its first preset (`POLICY_RPC_URL` instead on Sepolia when set; the daemon's `--network`).
- **Chain ID checks.** A provider's `eth_chainId` must be in its pin's range when it is added (`rpc_add`), when it is switched to (`rpc_use`, `network_use`) and before every send (preflight, `batch::chain`). For Ephemery it is also read at the start of each request, since the ID changes at each reset (`cast::connect`); the other pins take theirs from the table.
- **The chain indexer** (`daemon/indexer.rs`, D145): Ephemery only, for the `activity` read. Two backends behind the `Source` trait, picked by `indexer::connect()` from `POLICY_INDEXER_API` (D153): JSON-RPC (`jsonrpc`, the default) and GraphQL (`graphql`, `daemon/graphql.rs`, `POLICY_INDEXER_GRAPHQL_URL`, default `https://rpc.tanishq.fyi/apps/graphql/`), which turns `idx_syncStatus`, `idx_addressActivity` and `eth_chainId` into queries and answers in the JSON-RPC shapes; both share `indexer::Http` (token, URL rules, curl, status check). JSON-RPC over HTTPS through `curl`, behind Cloudflare Access: `CF_ID` and `CF_SECRET` (or `CF_CLIENT_ID`, `CF_CLIENT_SECRET`) from the daemon's environment, `POLICY_INDEXER_URL` replaces the default URL (https, or plain http to a loopback host, which needs no token; a URL with userinfo or a bad port is never loopback, D150). `idx_syncStatus.chain_id` (else its `eth_chainId`) must equal the engine's chain ID. `idx_addressActivity` is paged with `next_cursor` (pages of up to 1000, at most 5000 transfers per wallet). It never takes part in sending, settling or caps. `activity::sync` stores the transfers in the history's `chain_transfers` (schema v10, D147): per wallet from 64 blocks below `indexer_through:<chain>:<wallet>` in `meta`, the highest block a contiguous walk reached (oldest first, at most 5000 per sync; a fallback page never moves it, D151), replacing that range so a reorg leaves nothing stale. Only a range the fetch covered is replaced: up to the head when the walk ended, else through the highest block fetched; a walk that stopped with no block in hand, and an older indexer's one-page `-32602` answer, only add rows (D150). `indexer_synced:<chain>:<wallet>` in `meta` is the last sync; when every wallet was synced in the last 30 s, a history read's sync returns before calling the indexer. `refresh_chain` in `daemon/mod.rs` runs it before `history`, `insight`, `query log` and `query sql`, first setting every chain row's `counterparty_name` from the store's current names, and leaves the indexer alone for 60 s after a failed sync (D151); `query::chain_log` merges the stored rows the engine's history lacks into history answers. A chain row is the engine's own only on the sending wallet's side (same hash and payer), so a payment between two of the user's wallets keeps the receiving wallet's `in` row; a row without a block time has no `at` and matches no time range (D150). An engine row still `pending` (or `dropped`, `abandoned`) gives way to its mined chain row (D151).
- **Providers of a network** (`daemon/net.rs`): `startup` (the URL the daemon started with, on its network, when it isn't a preset), the presets, then the user's (`store.json` `rpcs: [{network, name, url}]`, at most 32). Presets and `startup` are never saved and can't be removed. `active: {network, rpc: {<network>: <provider>}}` holds the active network and the provider picked for each; a network with no pick (or a pick since removed) uses its first provider.
- **`--network` and `POLICY_RPC_URL`** pick the daemon's starting network and its URL (`POLICY_RPC_URL` applies to Sepolia only, must start with `http://` or `https://`, an empty value counts as unset). They are the active network and its default provider until the user picks one with `network_use`; from then on the store's `active` wins, across restarts. A sepolia pick other than `startup` also wins over `POLICY_RPC_URL`.
- **Per request.** `Ctx::request()` resolves the active network once at the start of each request, under the `busy` lock for anything that changes state, and the request runs on that `Ctx`, so a switch never lands mid-request. The daemon's shared `Ctx.net` is only the starting network.
- **Background passes.** The settling pass every 5 minutes (reconcile, deposit runs, the mandate scan) runs on `net::served()`: the active network plus every network with a pending ledger entry or a recurring contract or scan (`meta` `rp:` / `mandate_scan:` keys), each through its own provider. `speed_up` / `cancel` find the payment's network the same way. A chain ID from before an Ephemery reset is no longer served (INADEQUACIES #56).
- **Ephemery resets.** BatchPayer and RecurringPayer setups are saved per chain ID (`batch.json` `setup(chain_id, payer)`, `meta` `rp:<chain>:`), a saved BatchPayer is used only if its code is on chain, and the MandateExecutor is found by its code at its CREATE2 address (the deployer `0x4e59…956C` is in Ephemery's and Hoodi's genesis, checked 2026-11-13), so after a reset the engine deploys afresh on the next request. Old mandates and history rows keep their old chain ID as history. Weekly caps count per chain ID, so a reset starts a new week (INADEQUACIES #56).
- **Calibration** forks the network's first preset, never a user's provider (anvil's `--fork-url` is in argv).
- The RPC URL is **always passed**, in the `ETH_RPC_URL` environment variable rather than `--rpc-url`, so a keyed URL stays out of `ps`. Without it, `cast` falls back to localhost. Errors show only `scheme://host[:port]`.
- The chain ID is checked before every send and passed to `cast mktx` with `--chain`, so the signature is pinned to that chain.
- Addresses go to `cast` as full checksummed `0x` strings and values as integer wei. `cast` never resolves a name or parses a float here.
- `cast` runs through `std::process::Command` with an argument array, never through a shell. It must be on `PATH`.
- A provider can lie about what it reads back (balance, gas) and sees our IP, but it can't alter a signed transaction. The chain ID is part of the signature, which blocks replay on other networks.

## Payment simulation (D223)

The engine simulates one-off payments before approval and again before signing. It treats EIP-7708 system transfer logs and `eth_simulateV1` synthetic ETH traces as native ETH. When a call returns both, the transfer lists must agree and the engine counts them once. A disagreement stops the simulation. The engine still compares the simulated amounts, assets, recipients and approvals with the requested payment.

## Token payments (USDC and USDT, D187, D188)

`types::TOKENS` lists the tokens (`USDC`, `USDT`: symbol and decimals) and `cast::token_address` pins their contract per network; a request names only the symbol. Parsing puts each payment's amount in its own asset's smallest unit (`input::units`), so one `pay` may mix assets. At run time `pay::resolve_all` finds the contract on the active network (`unsupported` if it has none), `resolve::build` fills the payee's caps for that asset (`Payee.caps`, from `token_caps`) and the week's total in it (`Data::week_total_of`, by `LedgerEntry.asset`), Cedar checks the asset's own branch (`context.asset`, `caps::cedar_amount`), `cast::preflight` checks the token balance, the token's `transfer` gas and ETH for gas, and each token payment is one `transfer` to the token (value 0, no batching). It is paid only when the token logged `Transfer(payer, payee, amount)` (`cast::transferred`). The card's payments carry their `asset`, and `tokens[]` gives each token's total and balance; gas stays ETH. History rows are `erc20` with the token's address, symbol and decimals. Payment requests can be in a token too (`payment_requests.asset`, an EIP-681 `transfer` link). Each cap kind is set in ETH, USDC and USDT together (`config::check_pairs`).

## Recurring payments and batching (`development`)

A **mandate** is a standing instruction: pay this payee this amount every interval, from a start date, for N cycles. A **cycle** is one due date of one mandate. The daemon runs `recurring` requests ([PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md) 3.1) in one of two ways: mandates on the payer's account through EIP-7702, which each payee collects (`daemon/recurring.rs`, D85, D86), or a deposit in the payer's own `RecurringPayer`, which the engine's executor key runs (`daemon/autopay.rs`, D87, D88). The "Daemon" section above describes both flows.

- Each list index becomes a mandate (`batch::mandate::from_recurring`): `every` `day` → every day, `week` → every 7 days, `month` → monthly, keeping the start's day of the month, clamped to the month's end (31 Jan → 28 Feb → 31 Mar); `counts` → cycles (1-1,000); `caps` → the mandate's per-payment cap (D42).
- The mandate id is derived from the payee: a name with spaces as `_`, or `addr-` plus the address's first 8 and last 4 hex digits.
- `starts`: UTC days, years 2000-2199. A start before today is refused (D43).

### Modules (`src/batch/`)

| Module | Job |
| --- | --- |
| `mandate.rs` | Mandates from a `recurring` request, calendar arithmetic, `due(cycle)`, `today`, `fmt_day` |
| `profile.rs` | `GasProfile`: measured gas per chain; `fit_linear`; `TX_GAS_CAP` (2^24), `TXPOOL_MAX_TX_BYTES` (128 KiB) |
| `calibrate.rs` | Measures a profile from receipts on a throwaway anvil fork of the target chain |
| `plan.rs` | `Mode` (BatchPayer or delegated), `PayeeFacts`, per-transaction `Limits` and calldata size |
| `abi.rs` | Embedded bytecode (`policy-engine/contracts/bytecode/*.hex`), calldata, CREATE2 executor address, log decoding |
| `chain.rs` | The `cast` calls batching needs, under the same rules as `cast.rs` |
| `state.rs` | `batch.json`: BatchPayer setups and gas profiles |
| `run.rs` | Helpers the daemon's paths share: payee facts, the fee ceiling, other code on an account in words |

### Contracts (`policy-engine/contracts/`, solc 0.8.30 pinned, no dependencies)

| Contract | Role |
| --- | --- |
| `BatchPayer` | Deployed by one payer (`owner` immutable). `pay(to[], amounts[])` is owner-only, forwards exactly `msg.value`, all-or-nothing, 2300-gas stipend per payee, holds nothing, stores nothing. `payChunk` (development, D49) is described under "Several payees in one request". |
| `BatchExecutor` | EIP-7702 delegate shared by every payer on a chain, deployed at a fixed CREATE2 address (`0xB26016289b4E1bbD38e252D2459f69cb3Ff3cc8A` since D49) through `0x4e59b44847b379578588920cA78FbF26c0B4956C` with salt 0. `pay` only accepts `msg.sender == address(this)` (the account's own self-call). Stateless. Has `receive()` and the ERC-721 / ERC-1155 receiver hooks, so the delegated account still accepts ETH and NFTs. |
| `RecurringPayment` | The "one contract per mandate" baseline. Only measured by `calibrate`, never deployed for real. |
| `RecurringPayer` | The daemon's deposit-paid recurring (D87): one per payer, holds the deposit and mandates (ids from 1 000 001); `runDue` by the owner or the executor key pays due cycles, honouring each mandate's `alignDays` and `skipMissed`. Shares `MandateLib` and the `CyclePaid` event with `MandateExecutor`. |
| `MandateExecutor` | EIP-7702 delegate for the daemon's recurring mandates (D85): shared, CREATE2 salt 0; the account registers mandates by self-call and each payee calls `collect` for due cycles; state lives in one ERC-7201 namespace; at most 1000 cycles per mandate. Shares `MandateLib`. |

`tests/bytecode.rs` fails if the embedded hex differs from `forge inspect` (D131).

### Gas profile and calibration

The `network` intent's `calibrate` (the wallet's `calibrate`) starts `anvil --fork-url <source> --enable-tx-gas-limit`, creates a throwaway keystore in a temp HOME, funds it on the fork, and measures from receipts:

| Field | Measured as |
| --- | --- |
| `plainExisting`, `plainNew` | One transfer to an existing and to an empty account |
| `recurring.{deploy, firstPay, nextPay}` | Deploying `RecurringPayment` and calling `pay()` twice |
| `batchPayer.setup` | Deploying `BatchPayer` |
| `batchPayer/executor.{fixed, perExisting}` | Batches of 1, 10 and 20 existing payees, fitted to a line (rejected if any point is off by more than 1%) |
| `.perNew` | A batch of 1 empty payee, minus `fixed` |
| `executor.setup` | The EIP-7702 delegation transaction |
| `executor.sharedDeploy` | Deploying the BatchExecutor through the CREATE2 deployer |
| `stateGasMetered` | `plainNew > plainExisting` (true only under EIP-8037) |

The fork source is the network's first built-in preset (anvil: its own URL), never a user's provider or `POLICY_RPC_URL` (anvil only takes the fork URL in argv). The block gas limit is re-read from the real chain on every use.

Measured 2026-11-08 (anvil 1.9.0):

| | osaka (mainnet rules) | Sepolia fork (Glamsterdam, EIP-8037) |
| --- | --- | --- |
| Plain transfer, existing / new account | 21,000 / 21,000 | 21,000 / 204,600 |
| `RecurringPayment` deploy / first pay / next pay | 359,766 / 53,244 / 36,144 | 2,399,330 / 143,964 / 46,044 |
| `BatchPayer` deploy | 287,757 | 1,898,917 |
| `BatchPayer` per batch: fixed + per existing / per new payee | 22,369 + 10,150 / 35,150 | 22,369 + 12,898 / 196,498 |
| EIP-7702 delegation / executor deploy | 36,844 / 424,932 | 58,061 / 2,883,762 |
| Executor per batch: fixed + per existing | 22,362 + 10,233 | 16,362 + 12,933 |
| Block gas limit | 60,000,000 | 200,000,000 |

### `batch.json`

Beside `store.json` (`state::path_for`), 0600, atomic rename, read and written only while the store lock is held.

- **`setups`:** `{chainId, payer, kind: batchPayer|delegated, contract, codeHash, txHash}`.
- **`profiles`:** one `GasProfile` per chain.
- **`progress`:** per-mandate progress written by the removed `batch run` (D131). Nothing writes it now; it stays in the format so older files still load.

## Several payees in one request (`development`)

A `pay` request with more than one payee (at most 100, D50) runs through `daemon/batch.rs` in the mode picked on the `mode` prompt (D81, D123). The first batch from a wallet deploys its BatchPayer, on its own card.

Each option on that prompt carries an estimate (`batch::estimates`, D133), worked out after preflight from the same numbers the card uses: each mode is split as `plan` will split it; a separate payment costs its preflight gas; the batch is one live `payChunk` estimate against the BatchPayer (one for B and B.1, one for B.2, with `chunk_gas`'s headroom, shared with `outs`). Before the BatchPayer exists the deploy is estimated live (`estimate_create`) and the batch from the saved gas profile (`Costs::from_profile`, `live: false`), or not at all without one. Gas x the preflight max fee gives `max_fee_eth`. A mode that can't be estimated still shows, without one.

### Modes (D46)

| Mode | Transactions | One payment fails |
| --- | --- | --- |
| A | One per payment | Only that payment fails; the rest are still sent |
| B (default) | One batch | The whole batch reverts |
| B.1 | One batch per chunk | Its chunk reverts; other chunks are paid |
| B.2 | One batch per chunk | It is skipped and its ETH refunded in the same transaction; the rest are paid |

Payees with code are always separate transactions. A chunk of one becomes a plain transfer. Separate transactions are outside every batch, so in mode B they succeed or fail on their own; the approval screen says so and labels the chunk "all or nothing for this chunk only" when the plan has any. Chunks are as large as the per-transaction limits allow (D34). Mode B that doesn't fit one transaction is refused.

### Modules (`src/multi/`)

| File | Job |
| --- | --- |
| `settings.rs` | `settings.json` beside the store: the saved `Mode` (the daemon asks each time unless one is saved, D123), the saved recurring method (`recurring`, D123) and each wallet's `Method` (contract or EIP-7702). 0600, atomic rename, only under the store lock. |
| `plan.rs` | The pure decider: `decide(mode, facts, costs, limits)` → chunks, separate transactions with reasons, estimated gas against mode A. |
| `flow.rs` | `chunk_id` and the plain-transfer costs mode A uses. |
| `send.rs` | The watchdog's rules: `is_stuck` and the replacement fees (`bump`). |

### Chunk ids

A chunk is logged on chain under `keccak256("policy-engine/development/<run>/<tx>")` (`multi::flow::chunk_id`): `payChunk`'s `chunk` argument and both events.

### Contract: `payChunk` (D49)

`payChunk(bytes32 chunk, address[] to, uint256[] amounts, bool atomic)` on both `BatchPayer` (owner-only) and `BatchExecutor` (self-call only). Value checked first; `atomic` reverts on any failure; otherwise each failure logs `PaymentFailed(chunk, index, payee, amount)` and is refunded to the owner (kept in the account for the executor). Always logs `ChunkPaid(chunk, paid, failed, refunded)`. The engine trusts a chunk's outcome only from logs by the expected emitter, under its chunk id, whose summary matches the failure logs.

### Watchdog (D48, D83)

`daemon/watch.rs` polls every hash a payment went out under. The newest is stuck when it is unmined after 3 blocks (`multi::send::STUCK_BLOCKS`), or its max fee is below the base fee. The `stuck` prompt shows what waits behind it and offers wait, speed up or cancel. A replacement raises both fees by at least 12.5%, the tip to at least the node's suggestion and the max fee to at least 2 x base fee + tip (`multi::send::bump`); a cancel is a 0-ETH self-send at the same nonce. Whichever version is mined decides the outcome.

### Tests

- Unit: the decider (modes, break-even at 3 payees, setup, code payees, lone payments, 100 payees on osaka and Sepolia profiles, refusal of B and chunking under tight limits), fee bumps and stuck detection, `payChunk` calldata against `cast calldata`, log parsing and trust rules, settings round trip and file mode.
- Forge (`policy-engine/contracts`): `payChunk` atomic and per-payment through BatchPayer and the delegated executor, value checked first, strangers refused, and a fuzz of exact value movement.
- `tests/daemon.rs`: batching edges, the watchdog and recurring payments end to end on anvil.

### zkAPI in the extension

The panel's zkAPI tab saves the inference route in profile preferences. On a zkAPI turn, `wallet-host` verifies client readiness, binds a forwarding socket in the sandbox session directory and sends the child the role model names with remote endpoints and fallback settings removed. Administrative readiness verifies the same sockets and account responses but permits an unfunded account or pending withdrawal, so funding and recovery remain accessible; inference retains the balance and withdrawal requirements (D165). The host owns the proxy and any client it starts. It can also use a client started by the terminal.

Settings operations go directly from the panel through the worker to the host. Setup and the upstream recovery menu open in a separate desktop terminal after policy-password approval (D167). For funding, the host checks the Sepolia or Anvil profile, obtains a quote and sends its details over the engine socket with `authorize`. Only a successful answer for the held request releases the quote to the client. See [the browser flows](EXTENSION-CAMEL.md).
