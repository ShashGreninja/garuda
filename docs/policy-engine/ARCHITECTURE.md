# Policy Engine: Architecture

The pipeline produces a request in the `output.json` format and sends it to the daemon over `engine.sock`. An LLM shaped that data, so the engine treats it as untrusted. The engine resolves names to addresses, applies the user's rules, shows a human exactly what will happen, and only then sends through `cast` on a testnet.

## Flow

```
pipeline output (JSON file)
  → input::load            read `intent`, then that intent's strict parser; lists checked,
                           payees classified, ETH strings → wei. Anything but `pay` stops here
                           (`recurring` → `batch`, D57; everything else → the daemon).
  → resolve::resolve       payer name → wallet; each payee → saved payee or prompt;
                           one ResolvedTx per payee, two that resolve to one address stop the run
  → policy::allows(false)  Cedar, per payment: within per-tx and weekly caps?
      any no → prompt::over_cap_warning for each → one password::authorize_override
           → policy::allows(true) for each    or cancel
  one payment:
  → storage::Writer::open  open SQLite history; import the old config ledger once
  → tag selection          the user's tag; an unknown tag is offered for creation
  → cast::preflight        chain-id, balance, gas price and estimate
  → approval::render(tags) + confirm
  → history.reserve        history row written as pending
  → store.reserve → cast::send → history.settle + store.settle   sent / reverted
                           (an unknown outcome stays pending in both)
  several payments (f020203, see "Multi-payee pay runs" below):
  → multi::run             saved mode (A, B, B.1, B.2) → decider → live estimates →
                           one approval screen with the mode reminder ([m] needs the
                           policy password) → every entry reserved → broadcast all with
                           explicit nonces → watch (stuck: speed up / cancel / wait) →
                           per-payment outcomes → store.settle → report
```

That is the legacy terminal path (`policy-engine run`), still used by multi-payee runs and `batch`. The normal path is the daemon (`policy-engine daemon`, D72), with the `wallet` TUI or the pipeline as its client:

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

The wiring lives in `policy-engine/engine/src/main.rs`. It's shared, so agree changes before editing it.

## Modules and owners

| Module | Branch | Job |
|---|---|---|
| `types.rs`, `main.rs`, `lib.rs` | shared | Contract and wiring. Change only after agreeing. |
| `input/` (`mod.rs`, `pay.rs`, `recurring.rs`, `request.rs`, `declared.rs`, `read.rs`) | f010201 (`pay`), f02_recurring (`recurring`), policy-engine-daemon-intents (`declared.rs`, `read.rs`, the envelope) | Intent dispatch, the envelope (`requested_at`, `meta`, D91), one strict parser per intent (the Parsed intents in `declared.rs`, the reads in `read.rs`), shared field parsers |
| `store.rs` | f010201 | `store.json`: payers, payees, never-ask list, ledger, password hash, lock |
| `resolve.rs` | f010201 | Name/address resolution plus add-payee prompts |
| `caps.rs` | f010201 | Cap breaches and gwei rounding |
| `password.rs` | f010201 | Argon2id policy password |
| `policy.rs`, `policy-engine/policy/` | f010201 | Cedar schema, policy, fail-closed evaluation |
| `prompt.rs`, `admin.rs` | f010201 | Menus and the `payer` / `payee` / `password` subcommands |
| `cast.rs` | f010202 | Pinned networks (`PINS`, D92), preflight checks, `cast send`, receipt parsing |
| `ens.rs` | policy-engine-daemon-features | ENS name rules and the Sepolia-only lookup with its reverse check (D106) |
| `approval.rs` | f010202 | Pure approval screen and `[y]/[n]` confirmation |
| `storage.rs` | f030201 | SQLite schema and migrations, `Reader` (read-only) and `Writer` (history, tags, settle) |
| `log.rs` | f030201 | `log` query and format paths, `reconcile` |
| `query.rs`, `config.rs`, `input/config.rs` | f03_engine_refactor | `query` answers (directory, caps, schema, sandboxed SQL, `log`, `tx`, `tags`, `responses`, `pending`, `recent`, `mandates`, `context`, and the `status` read) and the `config` intent's preview (proposed payee and tag changes), D70, D71 |
| `src/daemon/`, `tests/daemon.rs` | f03_engine_refactor | `policy-engine daemon`: the socket server and connections (`daemon/conn.rs`), prompts, the pay flow (`daemon/pay.rs`), the watchdog (`daemon/watch.rs`), the password back-off (`daemon/tries.rs`), `config` approval, admin over the socket, in-process signing from a keystore (`daemon/sign.rs`), several payees and batching (`daemon/batch.rs`), recurring mandates (`daemon/recurring.rs`), tags on the card (`daemon/tags.rs`, D91), deposit-paid recurring and the executor key (`daemon/autopay.rs`), networks and RPC providers (`daemon/net.rs`, `tests/networks.rs`), payment requests, marked paid or cancelled by the user (`daemon/request.rs`, D102), adding or creating a wallet from a prompt (`daemon/wallet.rs`, D105), D72-D74, D81, D85, D87, D88, D91, D92, D102, D105 |
| `policy-engine/proto/` (`engine-proto`) | f03_engine_refactor | The `engine.sock` message types, shared by the daemon and its clients ([../ENGINE-SOCKET.md](../ENGINE-SOCKET.md)) |
| `policy-engine/wallet/` | f03_engine_refactor | `wallet`: the terminal UI (`main.rs`), the side panel (`panel.rs`), Home (`home.rs`), the Preferences card (`prefs.rs`, D127, D130), the rule-based **mock** pipeline (`pipeline.rs`), the pipeline child's launcher and sandbox (`helper.rs`, D110), the parser of its replies (`reply.rs`), the model settings (`models.rs`) and their wizard and commands (`setup.rs`, D111), and the guided onboarding (`onboard.rs`, D112) |
| `policy-engine/scripts/` | f03_engine_refactor | `setup-engine-user.sh` (`--mode dev\|setgid`, D93) + `policy-engine.service` (the hardened systemd service), `demo.sh` (everything on anvil as your own user), `seed.py` (seeds the demo engine over the socket; `demo.sh` runs it) |
| `tests/`, `policy-engine/README.md` | f010202 | Snapshot and anvil tests, setup guide |
| `src/batch/`, `tests/batch_anvil.rs`, `policy-engine/contracts/` | f020202 | Recurring mandates, the batch/no-batch decider, BatchPayer and EIP-7702 batch sending |
| `src/multi/`, `tests/multi_anvil.rs`, `payChunk` in `policy-engine/contracts/` | f020203 | Multi-payee `pay` runs: modes A/B/B.1/B.2, settings, decider, async send and watchdog, approval screen, report |

Branch plans were removed (D58, D113); the decisions they led to are in [DECISIONS.md](DECISIONS.md). D73 removed the spool (D59, D60) and its HANDOFF-PLAN.

## Input contract

The full format of `output.json`, the rules for each field, and how new formats (intents) are added and organised are in [../PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md). That file is the only full statement of the format; this section only points to it.

Every intent, actions and reads, is a `submit` (D91): `{ "intent": "pay", "requested_at": 1794571200, "payer": "savings", "payees": ["alice", "0x…"], "amounts": ["1.0", "0.5"], "meta": {"105": "…"} }`. `input::parse_full` returns a `types::Parsed` (`request`, `requested_at`, `meta`). `Request::Declared` holds every Parsed intent (answered `unsupported`), except `network` (D92) and `wallet` (D105), which the daemon runs; `Request::Read` the reads.

## Shared types (`src/types.rs`)

`Request` comes out of parsing: an enum with one variant per intent (`Pay(PayRequest)`, `Recurring(RecurringRequest)`, `Config(ConfigRequest)`, `PaymentRequest`, `Declared`, `Read`); a payee is a `PayeeRef` (`Name`, `Address` or `Ens`), so screens and policy branch on the variant, never on the intent string. `ResolvedTx` is the fully resolved transaction, and it's the only thing `cast.rs` and `approval.rs` see. `CapBreach` records which cap was exceeded and by how much. `Network`, `Preflight` and `Receipt` are the chain-facing types. See the file for the fields.

## Resolution rules

| Situation | Behaviour |
|---|---|
| Payer name unknown | Stop with an error. Wallets are only added with `payer add`. |
| Known payee name | Use the stored address and caps. |
| Unknown payee name | Ask for the address, then offer `[Add] [Not now] [Never ask again]`. Add takes optional per-transaction and weekly caps. |
| Known address | Show its name and apply its caps. |
| Unknown address | Offer `[Add] [Not now] [Never ask again]`. Add requires a name; caps are optional. |
| Typed address already belongs to another payee | Use that payee's caps and warn about the name mismatch. |
| Never-asked or one-off payee | No add prompt. The approval screen warns that no cap applies (D52). |
| ENS name a payee was saved from (D106) | Use that payee's kept address and caps on any network; it isn't looked up again. |
| Unsaved ENS name (D106) | Daemon only, Sepolia only: `ens::resolve` (`cast resolve-name`, then `cast lookup-address` for the reverse check). An address that is a saved payee's uses that payee and its caps; otherwise a one-off payee. Elsewhere `unsupported`; the CLI refuses it. |

The prompt rows (unknown name, unknown address) are the legacy CLI. On the daemon an unknown name stops with `unknown_payee` (add it with a `config` request) and an unknown address is a one-off payee, with no prompt.

Each name maps to one address, and each address to one name.

## Caps and the policy password

- **Caps:** both are optional per payee, in wei, and apply across all of the user's wallets. The **per-transaction** cap limits this payment's value; gas isn't counted. The **weekly** cap limits the rolling 7-day total on this chain, including this payment. It is counted from the config ledger in `store.json`, for single payments, multi-payee runs and batch runs alike (D66); on the daemon it also counts what live mandates can still collect this week (`Writer::reserved`, D85).
- **Over a cap:** the engine shows a warning, then offers `[Enter policy password]` or `[Cancel]`. Three wrong tries cancel the transaction.
- **Password storage and entry:** only a peppered Argon2id hash is stored (D104): `pepper1:<PHC>` in `store.json`, with Argon2id's secret input being the 32 random bytes in `pepper` (0600, next to the store, made by the first `password::hash`). A bare PHC string is a hash from before D104; `password::verify` answers `Legacy` for it and the daemon's `policy_password` replaces it with a peppered hash in memory, saved with the request's next store save. The legacy CLI reads it without echo from a terminal; the daemon gets it as the answer to `prompt.password` from its client (the wallet reads it without echo, D72). It is held in `Zeroizing<String>`. There is no flag, env var or file path.
- **What needs the password:** overriding a cap, adding a payee (D69), raising or removing a cap, removing a capped payee, allowing pipeline reads, changing the password, adding a wallet on the daemon (then its keystore password too) or an RPC provider, turning the watchdog off, changing the batching mode (D47), and marking a payment not paid.
- **What doesn't:** adding a first cap, lowering a cap, adding a tag, adding a wallet on the legacy CLI.
- **Setup:** the first cap set triggers password creation. The override flow can never create a password.
- **Rules:** at least 4 characters (`password::MIN_LEN`, D104), typed twice when created. Wrong guesses back off across requests (`daemon::tries`, D90).

## Admin

Over the socket (the normal path, D72), from the `wallet`:

| Request | Asks |
|---|---|
| `admin password_set` | the old policy password, then a new one (`prompt.new_password`). With none set: `no_password`. The first one is set only by `policy-engine password set` as the engine user, which `setup-engine-user.sh` and `demo.sh` run (D90) |
| `admin payer_add {name, keystore}` | the policy password, then the keystore password (`prompt.keystore_password`), which proves the address; the keystore (at most 8 KiB, scrypt memory at most 256 MiB) is stored still encrypted in `~/.foundry/keystores/<name>` of the engine user; at most 32 wallets (D90) |
| `admin pipeline_allow` / `pipeline_deny` | `allow`: the policy password. Sets `pipelineReads` in `store.json`, which stays until changed (D70) |
| `admin watchdog {on}` | off: the policy password; on: nothing. `ready.watchdog` reports it (D90) |
| `admin tag_remove {name}` | nothing; `uncategorized` can't be removed |
| `admin clear_pending` | a confirm per stuck payment; the policy password once to mark one not paid (D77) |
| `admin batch_mode {mode}` | the policy password (D81) |
| `admin speed_up` / `cancel {hash}` | an `approve` card (D83) |
| `admin mandate_pause` / `mandate_resume` / `mandate_cancel` / `mandate_revoke` | an `approve` card (D85, D87) |
| `admin recurring_fund` / `recurring_withdraw` / `recurring_rotate` | an `approve` card (D87, D88) |
| `admin calibrate` | nothing |
| `admin network_use`, `rpc_use`, `rpc_remove` | nothing; `rpc_add`: the policy password (D92) |
| `submit {"intent":"config", ...}` (payee add / set-cap / remove, tag add / link / unlink) | `prompt.confirm`, then the policy password when a change adds a payee, loosens a cap or removes a capped payee |

Legacy CLI (runs only as the engine user; no sudo rule exists since D72):

| Command | Password needed |
|---|---|
| `payer add <name> <address> <keystore-account>`, `payer list` | No |
| `payee add <name> <address> [--tx-cap ETH] [--weekly-cap ETH]` (also saving a payee from the prompt during a payment) | Yes, or creates one if none is set (D69) |
| `payee list` | No |
| `payee set-cap <name>` (interactive: asks for the per-tx cap, then the weekly cap; for each, Enter keeps it, an ETH amount sets it, `none` removes it) | Only when raising or removing a cap |
| `payee remove <name>` | Only if the payee has a cap |
| `password set`, `password change` | `change` needs the old one |
| `access-mode dev\|setgid` (D93; run by `setup-engine-user.sh --mode`) | No: only the engine user or root can write its store |

## The daemon and `engine.sock` (`f03_engine_refactor`, D72-D74)

```
wallet (TUI) ── mock (pipeline.rs) first, else the pipeline child (helper.rs, stdin/stdout, PIPELINE-STDIO)
   │
   └── /run/policy-engine/engine.sock   0660, group pe-clients, JSON lines (engine-proto)
          │
     policy-engine daemon               systemd, User=policy-engine, hardened unit
          owns store.json, policy-engine.db, encrypted keystores
```

- **Protocol:** [../ENGINE-SOCKET.md](../ENGINE-SOCKET.md). Every client message has an `id`; the engine answers with prompts and one `done` per request. Answering a prompt is the only way a request moves on.
- **Concurrency:** one thread per connection. `submit` (except read intents), `sequence` and `admin` take one process-wide lock, so state changes run one at a time; a connection waiting at a prompt refuses its own other requests with `busy`. `query` takes no lock, so another client can read while the first waits at a card.
- **Signing (D74):** the approval card's answer is the payer's keystore password. `daemon::sign::unlock_file` decrypts the Foundry keystore (scrypt, AES-128-CTR, keccak MAC; RustCrypto `scrypt`, `aes`, `ctr`) into a `k256` `SigningKey` that lives only inside `pay::approve_and_sign` and is zeroized on drop. Each unsigned transaction (`cast mktx --raw-unsigned`) is signed in-process (`r` and `s` without leading zeros, so the RLP is canonical), then `check`ed against the approved bytes and the payer's address, then sent with `cast publish`. The key never leaves the process: no argv, env, pipe, file or socket. A wrong password re-shows the card (3 tries); the decrypted key's address must equal the payer's.
- **Process hardening:** `PR_SET_DUMPABLE=0` and `RLIMIT_CORE=0` at start; the socket is bound under `umask 0117`, so it is 0660 from the first moment; each read line is zeroized after parsing (it may hold a password). The systemd unit adds `NoNewPrivileges`, `ProtectSystem=strict`, `ProtectHome`, `PrivateTmp`, `MemoryDenyWriteExecute`, an empty capability set and `LimitCORE=0` (`policy-engine/scripts/policy-engine.service`).
- **Approver:** the history row's `approver` is the client's login name from `SO_PEERCRED`.
- **Access modes (D93):** `store.json` `accessMode`, set by `policy-engine access-mode <dev|setgid>` as the engine user (`setup-engine-user.sh --mode`). `dev`: the login is in `pe-clients`; `query::reads_allowed` needs `pipelineReads`. `setgid`: `wallet` is installed `root:pe-clients` `2750` with an ACL for the login, the login leaves the group, the pipeline is root-owned under `/opt/ef-pipeline` (it runs as the user with the group, so root owning it is what stops anything the user runs, the pipeline included, from rewriting it), and `reads_allowed` passes without `pipelineReads`. The wallet calls `drop_group` (`setresgid` to the real gid) right after `connect`, so file reads (`attach`, `add wallet`) and children (`curl`) run with the user's own groups. `SO_PEERCRED` gives the effective uid, which setgid leaves alone, so the approver is still the user.
- **Requests (D91, D107):** `daemon::submit` parses, then refuses before writing anything a request that is `stale`, carries attachments off a `pay`, or is a read while pipeline reads are off. It writes the `requests` row (`Writer::add_request`), runs the request (`run_parsed`: dispatch), and records the `done` code, when the user answered the card (`Conn::decided_at`) and, only for a request that ended `ok`, its metadata with `finish_request` (`user` ids in `request_meta`, every other id in `request_meta_derived`). Read intents skip the busy lock. Parsed intents stop with `unsupported`.
- **ENS (D106):** `input::payee` classifies anything with a dot as `PayeeRef::Ens` (`ens::name`: ASCII `.eth` only). `resolve::lookup` finds a saved payee by `Payee.ens` (`store.json`, set when the payee was saved from a name) or answers `UnknownEns`; `pay::resolve_all` then calls `ens::resolve` and returns the card lines (`Resolved::line`) with the payments, which `pay::run` and `recurring::create` put first in the card's notes. `config` `payee_add` with `ens` parses to `ConfigChange::PayeeAddEns`; `apply_config` resolves it into a `PayeeAdd` with `ens` set before the preview and adds the line to the confirm.
- **Wallets from a prompt (D105):** the `wallet` intent runs on the daemon's shared context like `network` (it needs no chain). `daemon::wallet::intent` checks the name (`new_wallet_name`: valid, free, at most 32 wallets), asks a `confirm` and the policy password, then sends `prompt.keystore_file` and hands the client's file to `add_payer`, which asks its keystore password and writes it 0600 in the engine's keystore directory, never over an existing file. Only `add` exists: the engine never creates a user's wallet.
- **Responses, receipts and node errors (D103):** `daemon::respond` sends the `done` of every `submit`, `sequence` and `admin` message and records it (`Writer::add_response`) with the run ids `submit` pushed onto `Conn::runs`. `Receipt.raw` carries the receipt JSON from `cast::parse_receipt` and `Chain::receipt_with_logs`; `Writer::settle` saves it in `receipts` (`save_receipt`), and the mandate scan, executor runs and the BatchPayer deploy save theirs directly. Broadcasts go through `daemon::publish`, which records a failed `cast publish` in `node_errors` with the transaction's hash. `log::receipt_lines` turns a saved receipt into sentences and `log::error_line` an error into one line, for `query tx` and `log --tx` (`log::outcome`).
- **Tags (D76, D80, D91):** `daemon::tags::defaults` picks each payment's tag before the card (linked, else the request's suggestion, else `uncategorized`); the card carries it and every active tag. `tags::edit` applies the edits from the `approve` answer, then `tags::commit` creates new tags and writes links (`payee_tags`), only after approval. `config` `tag_link`/`tag_unlink` set links directly.
- **Daemon limits (D90):** at most 32 connections (`daemon::MAX_CONNECTIONS`; one thread and one descriptor each), an `accept` error backs off 100 ms to 1 s, and a write to a client blocks at most 10 s before that connection ends (`conn::WRITE_TIMEOUT`). Request ids are `[A-Za-z0-9_.:-]{1,64}`; a line is at most 1 MiB; a prompt waits at most 10 min (`conn::PROMPT_TIMEOUT`); a `sequence` has 1 to 8 steps; `requested_at` must be within 600 s back and 60 s ahead (`STALE_AFTER`, `FUTURE_SLACK`); a payment carries at most 8 files. Wrong policy passwords and the card's keystore password are counted in `tries.json` next to the store (`daemon::tries`): after three in a row, 30 s doubling to 15 min. Adding a wallet allows 3 keystore tries per request, not counted. `responses` keeps at most 8 KiB of message and 64 KiB of data (`storage::MAX_LOGGED_*`). `query sql` runs one at a time, with `SQLITE_LIMIT_LENGTH` 16 KiB and at most 256 KiB of rows per answer. `policy-engine.service` adds `MemoryMax=1G`, `TasksMax=128`, `LimitNOFILE=256`.
- **Settling (D77):** `pay::publish` writes the history row and the ledger entry pending, links them (`LedgerEntry.history_id`), and records the hash in both before `cast publish` (write-ahead, D83: the hash is keccak256 of the signed bytes; removed again if the node refuses the transaction). `daemon::reconcile` settles every pending hash on the chain from one receipt lookup, in both ledgers; a thread runs it at start and every 5 minutes under `try_lock` of the busy lock. `clear_pending` reconciles, then asks per stuck entry; "not paid" (policy password) calls `settle_not_paid` and `Writer::abandon` on the linked row.
- **Several payees (D81):** `daemon::batch::ask_mode` asks the user for the mode before the card (a `mode` prompt, the saved one in `settings.json` marked; `daemon::choose_mode` saves a remembered pick behind the policy password, D123), then `daemon::batch::plan` takes that mode, which payees have code, and the payer's BatchPayer (`batch.json`), and runs `multi::plan::decide` with no gas limits: one chunk at most, since 100 payees fit one transaction (D50). A first batch deploys the BatchPayer on its own card (`batch::deploy`, CREATE address from the payer and nonce, code checked against today's runtime). `batch::outs` turns the plan into transactions (the chunk's `payChunk` estimated live, B.2 with D49's headroom); `cast::mktx_call` builds them unsigned. `batch::outcomes` reads a chunk's logs (emitter: the payer's BatchPayer; chunk id from the run id and `C1`) into a per-payee outcome; logs that don't add up leave the payments pending. Publish and `reconcile` both use it. History schema v2 lets the payments of one batch share `tx_hash` (v3 adds `broadcasts`, D83); a batch's gas is split evenly over its rows. EIP-7702 delegation isn't signed on the daemon (`unsupported`).
- **Nonces (D82):** every payment's nonce is recorded in its history row before broadcast. `publish` stops at the first transaction that fails to publish; the later ones (whose nonces would sit behind a gap) are settled not sent. `clear_pending` offers "not paid" only once the payer's mined nonce has passed the payment's nonce.
- **Watchdog (D83):** `daemon::watch::wait` replaces the fixed receipt wait in `publish`: it polls the receipts of every hash the payment went out under, and when the newest is stuck (`multi::send::is_stuck`, or not mined 60 s after it was sent or after the last answer) sends a `stuck` prompt. `watch::replace` re-signs the newest saved transaction at its nonce (`sign::priced`, `sign::repriced`, `multi::send::bump`), or builds a 0 ETH self-send for a cancel, on an `approve` card, and saves it in the history's `broadcasts` table (schema v3). `watch::by_hash` is the same for `speed up <hash>` and `cancel <hash>`. `reconcile` tries each payment's broadcasts, newest first; a mined cancel settles its payments `dropped` (gas only). Settling records the gas limit and max fee of the transaction that was mined (`watch::signed_of`).
- **Recurring (D85, D86):** `daemon::recurring::create` parses with `batch::mandate::from_recurring`, refuses a start before today, resolves payees like a payment (`pay::resolve_all`), adds the reserved headroom and the mandate's worst week to each payee's week total, and runs `pay::override_caps`. It checks the payer's code (empty or the BatchExecutor: delegate; the MandateExecutor: plain self-call; anything else: `unsupported`) and the MandateExecutor's (missing: deploy it through the CREATE2 deployer first), estimates the self-call with `eth_estimateGas` and a state override giving the payer its future code (plus 25,000 per authorization and a margin), and shows one card. `pay::approve_with_key` then signs every transaction with the key: the type 4 setup is built after the prompt (`sign::authorize`, `sign::unsigned_7702`) and its authorization re-read (`sign::authorizations`). Transactions go out in order through `broadcasts` and `watch::wait` (`recurring::send_all`). `recurring::change` does pause, resume, cancel and revoke the same way. `recurring::scan` (called by `reconcile`) logs the mandates, their events and each collected cycle from the payer's logs (D86); `recurring::list` answers `query mandates` with `mandate(id)` and `collectable(id)` read from the chain.
- **Recurring from a deposit (D87, D88):** with `method: "batch_payer"` `recurring::create` hands the resolved mandates to `autopay::create` after the caps. It refuses payees with code, makes the payer's executor key if it has none (`executors/<payer address>.json`, encrypted with `executors/password`; `sign::new_keystore`), and shows one card: deploy the payer's `RecurringPayer` with the mandates and the deposit (`deposit_cycles`, or the whole schedule) and fund the executor's gas budget, or `addMandates` on the one recorded in `meta` `rp:<chain>:<payer address>`. Transactions go through `recurring::send_all` like the 7702 ones. `autopay::tick`, called by `reconcile` before the scan, asks each RecurringPayer `dueNow(id)` for its active mandates, splits the due ones into runs that fit `plan::limits`, and has the executor sign and send `runDue(ids)` with no prompt (`meta` `rp_run:` until mined, re-sent at higher fees after 10 minutes). The scan reads each RecurringPayer's logs as well as each wallet's, and logs them under the wallet. `autopay::manage` does `recurring_fund`, `recurring_withdraw` (with the executor's gas sweep) and `recurring_rotate`; `autopay::wallets` adds the `deposits` part of `query mandates`.
- **Wallet side panel (D84):** `wallet/src/panel.rs` draws the Card view (the open `approve` card, else the last one with its outcome) or the History view (a quiet `log` query, `limit` 20, refreshed on `ready` and every 30 s while no request is open, only while pipeline reads are on; otherwise empty) beside the chat, from 100 columns. Prompts stay modals.
- **Sequences (D78):** `daemon::sequence` runs 1 to 8 steps under the busy lock, each as its own `submit`; a `network` step is refused, and the first step that doesn't succeed ends the request.
- **Payment requests (D102):** `daemon::request::run`: `create` resolves the receiving wallet and the counterparty (a saved name, an address or an ENS name), shows a `confirm`, writes a `payment_requests` row and returns its EIP-681 link; `mark_paid` and `cancel` close a pending one on a `confirm`. Nothing is signed or sent.
- **Summaries (D95):** `log::summary` fills a fixed template from resolved data for each `done.txs[]` entry and history row; no model writes it.
- **The `network` intent (D92):** `daemon::net::intent`: `use` (optionally through a named provider) and `remove_rpc` go through a `confirm`, then the chain-ID check; `add_rpc` asks the policy password, then checks it. At most 32 user-added providers, URLs at most 512 bytes.
- **Not on the daemon yet:** EIP-7702 batching. It stays on the legacy CLI.

### The `wallet` client

- **Pipeline child (D94, D109, D110):** `helper.rs` starts `python -I -m pipeline.serve` (dev: `<repo>/.venv`, `--pipeline <repo>` to point elsewhere; setgid: `/opt/ef-pipeline/venv` after `check_owned`, root-owned and not group- or other-writable up to `/`) through `wallet --sandbox-exec`, which drops `pe-clients` and applies Landlock before `exec`. Environment cleared; `HOME` and `TMPDIR` are a private `0700` session dir removed on exit. Lines are parsed strictly (`helper::parse`); `query` lines are forwarded on `engine.sock` only for `context`, `schema` and `recent` (without results); `reply` goes through `reply.rs` into the same `act()` as the mock. Protocol: [../PIPELINE-STDIO.md](../PIPELINE-STDIO.md).
- **Routing:** the wallet's own commands (`/…`, `use wallet`, `panel`, `safety`, `model`), the quick reads and the prompt guard (D118) first, then the mock (`pipeline::interpret`); a chat, a no-match (`Reply::Unknown`), a bracketed paste (one `¶` mark in the prompt box), an attached file or a URL goes to the pipeline. `is_command` text never does. The child's `ui` lines become TUI dialogs (`confirm`, `choose`, `fallback`) and panels (`show`).
- **Model settings (D111):** `models.rs` keeps `models.json` (`$XDG_CONFIG_HOME/wallet/` or `~/.config/wallet/`, `0600`, written to a temp file and renamed; parsed strictly; a bad file is moved to `models.json.bad` on the next save) and turns it into the `config` object (`to_config`, only the endpoints a role uses). `setup.rs` runs the first-run wizard (no file: the pipeline stays off and the mock answers until it is saved or postponed with Esc), the `model …` and `setup models` commands, the remote confirmation per role, `ping` before saving, the status-line badge, and saves the `ui fallback` answers `always`/`never` as `on_fail`.
- **Onboarding (D112):** `onboard.rs`, started by `after_wizard` (or the first `ready` when the settings already exist) once per run on a fresh install (no policy password or no wallet) while the pipeline runs; `onboard` restarts it. Steps: password, wallets, payees, caps, network, examples. Each answer is a normal message, sent with the step's question as the turn's `hint`.
- **Preferences (D126, D127, D129, D130):** `wallet/src/prefs.rs` draws the card (F6, `/prefs`, ⚙): default wallet (session only, also from the header's wallet list and `use wallet`; the child's `default_payer` follows it), batching mode, recurring method, watchdog, reads, and the Planner's and Extractor's models ("same as Planner" or its own). Engine settings apply through their typed commands, so the engine still asks for the policy password; models through `model pllm|qllm …`, so they are checked, confirmed before going remote and saved like the typed command; endpoints and keys stay in `setup models`. A `preference` reply only opens the card with a value staged. Home filters its queries and lists by the default wallet.
- **Mock pipeline:** `wallet/src/pipeline.rs` maps what the user typed to a `Reply` (`Chat`, `Unknown`, `Table`, `Submit`, `Sequence`, `Plan`, `Query`, `Admin`, `AddWallet`, `Networks`, `Pref`, `Blocked`). A `Plan` holds `Item`s with `If`/`Cond` branches the wallet evaluates against engine reads; the plan is written once from the prompt alone (pipeline D50). `is_command` keeps admin commands away from the model.
- **Attachments:** `attach <file>` or Ctrl+O, at most 512 KiB in all, copied `0600` into the session dir and named to the pipeline (`attach`), which checks it and answers with a `$docN` handle; the wallet adds the file to the `submit` the reply's `attach` map names. No file text goes into a prompt.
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
- **Not built:** `rate` is parsed and answered `unsupported`; so is `query recent` with `results: true`.
- **`config`** is previewed on a copy of the store (`config::preview`; any failure refuses the whole request), shown as `prompt.confirm`, then saved after the password where needed. Tags go into the history.
- The shapes and the pipeline's side are in [../PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md) sections 3.2 and 8.

## Cedar

Files: `policy-engine/policy/schema.cedarschema`, `policy-engine/policy/policy.cedar`.

```cedar
permit (principal, action == Action::"send", resource)
when {
  context.passwordVerified ||
  ((if resource has txCapGwei then context.amountGwei <= resource.txCapGwei else true) &&
   (if resource has weeklyCapGwei then context.weekTotalGwei <= resource.weeklyCapGwei else true))
};
```

- **Entities:** `Wallet` (payer) and `Payee` (recipient), both keyed by lowercase address. Caps are optional `Payee` attributes; a one-off payee has none (D52).
- **Numbers:** exact arithmetic happens in Rust as `U256`. Cedar gets gwei as `Long`, with amounts rounded **up** and caps rounded **down** (caps above `i64::MAX` gwei clamp down). An amount too large for `Long` stops the run.
- **Fail-closed:** the policy is a conditional `permit` only, so default-deny catches anything else. Any Cedar evaluation error stops the run with an error, so it can never become an allow.
- **`if ... then ... else true`:** strict validation rejects `!(resource has x) || resource.x ...` because it can't prove the access safe.
- **Tamper-resistance:** the policy and schema are compiled in with `include_str!` and strictly validated on every evaluation.

## Execution and approval (`f010202`)

`cast.rs` and `approval.rs` only see a `ResolvedTx`. The screen is built from resolved data and preflight numbers, never from pipeline text.

### Preflight

Order matters:

| Step | Check |
|---|---|
| 1 | `cast chain-id` equals the configured chain ID |
| 2 | Read the payer's balance |
| 3 | Read `eth_gasPrice`; the max fee is twice that. Reject `balance < amount + 21,000 × maxFee` |
| 4 | `cast estimate` the payee with the payment value |
| 5 | Reject an estimate above 100,000 gas (D56), then `balance < amount + gasUnits × maxFee` |

Step 3 exists because `cast estimate` fails with a raw RPC error when the account cannot cover the value and gas. A plain value transfer cannot use less than 21,000 gas, so the floor is safe. Step 5 uses the real estimate.

`send()` signs with exactly `gasUnits` as the gas limit and `maxFee` as the EIP-1559 max fee, so the node's balance check is the one preflight did (D19). `Preflight.gas_price_wei` holds the max fee.

### Approval screen

`render()` is pure. It prints:

- one sentence naming the payer, payee, amount and network;
- both full 42-character EIP-55 addresses, never truncated;
- the balance before, the payment, and the balance after gas;
- gas and total cost as upper bounds ("at most": units × max fee), and the balance after as a lower bound;
- known-payee or one-off status, with "no cap applies" for one-off payees;
- per-transaction and weekly cap usage as a percentage, with a warning at 80% and a cross above 100% (rounded up when over, so a breach never reads as 100%);
- a loud line when a cap was overridden with the policy password;
- the testnet notice, including the chain ID.

`confirm()` uses `dialoguer::Confirm`, defaults to cancel, and requires stdin and stdout to be terminals, since the screen is printed to stdout. A non-interactive or redirected run fails before signing.

### Send and receipt

`send()` runs `cast send` with `--account`, `--from`, `--chain`, `--gas-limit`, `--gas-price` (max fee) and `--json`, and the RPC URL in `ETH_RPC_URL`. It never passes `--private-key`. Stdin is inherited; cast prompts for the keystore password on `/dev/tty`. Stderr is captured and printed after cast exits through `cast::scrub`, which removes the RPC URL's key (D54); stdout is parsed.

- `status: 0x1` sets `Receipt.success = true`.
- `status: 0x0` sets `Receipt.success = false`; the transaction was mined and reverted.
- A missing `transactionHash`, or any non-zero exit, returns `Err` (naming the hash if cast printed one). `main.rs` leaves the ledger entry pending, which over-counts the weekly cap until `policy-engine clear-pending` settles it (D55). The history row for a single payment is written pending too. When cast exits non-zero after printing a receipt, `cast::send` returns `cast::Unconfirmed` and `main.rs` stores its hash on that row, so `reconcile` can check it (D67). A row without a hash stays pending in the history; `clear-pending` settles the ledger entry only (I32).

`cast` 1.9.0 refuses a `--from` that does not match the `--account` keystore. `tests/anvil.rs` asserts that refusal; see [ISSUES.md](ISSUES.md) I3.

### Tests

- `tests/render.rs`: exact snapshots for a known payee within caps, a one-off payee, and a password override. Every snapshot asserts that both full addresses appear.
- `tests/anvil.rs`: one serialized test that starts anvil, points `HOME` at a throwaway directory, creates a keystore there with `cast wallet new`, funds it with `anvil_setBalance`, and checks a successful transfer (including the exact balance change from the receipt), a chain-ID mismatch, insufficient funds, a mismatched `--from`, and sending the most preflight allows.

## Store and history

Two files, two jobs.

| File | Holds | Path |
|---|---|---|
| `store.json` | Configuration: payers, payees, never-ask list, password hash, the ledger the weekly cap counts, RPC providers, the active network and the switches | `$XDG_CONFIG_HOME/policy-engine/store.json` (fallback `~/.config`; `--store`) |
| `policy-engine.db` | Transaction history for `log`, the tag list, and `reconcile` | `$XDG_STATE_HOME/policy-engine/policy-engine.db` (fallback `~/.local/state`; `--db`) |

Beside `store.json`: `store.lock`, `pepper` (the password hash's secret input, D104; back it up with the store), `tries.json` (D90), `batch.json` (BatchPayer setups, profiles, mandate progress), `settings.json` (the saved batching mode and recurring method, D123; the batching method per wallet), `executors/` (executor keys and their password, D88). Beside the database: `attachments/` (D79).

None of them is ever committed.

### `store.json` (config)

`$XDG_CONFIG_HOME/policy-engine/store.json` (falls back to `~/.config`; `--store` overrides it).

- **On disk:** the directory is `0700` and the files are `0600`. Writes are atomic (`store.tmp` then rename). An exclusive lock on the sibling `store.lock` is held for the whole run, because locking `store.json` itself would be lost on rename. A second run fails straight away instead of waiting.
- **Payers:** `{name, address, keystore account}`. No private keys are stored. The keystore account must be a plain file name (`a-z 0-9 . _ -`, not starting with `.`) because it's passed to `cast --account`.
- **Payees:** `{name, address, txCapWei?, weeklyCapWei?, ens?}` (`ens`: the name it was saved from, D106).
- **Switches:** `pipelineReads` (D70), `watchdogOff` (D83), `accessMode` (D93).
- **`neverAsk`:** a list of normalised names and addresses.
- **Ledger entries:** `{id, chainId, payee, wei, timestamp, status: pending|sent|reverted, txHash?, overridden, request?, historyId?}`. `request` is the SHA-256 of the submitted request JSON the payment came from (the daemon's `submit`), for audit only. `historyId` is the daemon's history row for the same payment (D77). Pending and sent entries count toward the weekly cap; reverted entries don't. `clear-pending` settles pending entries by receipt or by the user (D55).
- **RPC providers (D92):** `rpcs: [{network, name, url}]` and `active: {network, rpc: {<network>: <provider>}}` ("How RPC works" below). A `url` may hold an API key, so the file stays `0600` and is never committed.
- **Validated on load:** names in normal form, plain keystore account names, no repeated name or address (D53); providers on pinned networks only, with http(s) URLs and names that don't shadow a preset; `active` names pinned networks only. A failure stops every command.

### `policy-engine.db` (history)

`$XDG_STATE_HOME/policy-engine/policy-engine.db` (falls back to `~/.local/state`; `--db` overrides it). It records payments for `log`, `tag` and `reconcile`; the weekly cap does not read it (D61, D66).

- **On disk:** directory `0700`, database `0600`, `journal_mode=WAL`, `synchronous=FULL`, `busy_timeout=5s`, foreign keys on. Schema version lives in `PRAGMA user_version`. The `-wal` and `-shm` files are chmodded to `0600` after every write.
- **Two connections:** `storage::Writer` is the only writer (`reserve`, `settle`, tag admin, `reconcile`). `storage::Reader` opens the file `SQLITE_OPEN_READ_ONLY` with `query_only=ON`, so `log` cannot change a row and therefore cannot change a cap.
- **Tables:** `transactions`, `tags`, `transaction_tags`, `attachments`, `meta`, `broadcasts` (v3, D83), `mandates` and `mandate_events` (v4, D86; v5 adds `mandates.contract_address`, the `mandate_events` kinds `run`, `unpaid`, `deposit`, `withdraw` and `executor`, and `amount_wei`, D89), and in v6 (D91) `requests` (one row per `submit`: `requested_at`, `received_at`, `decided_at`, `intent`, `request_sha256`, `approver`, `code`), `request_meta` (`run_id`, `meta_id`, `value`) and `payee_tags` (one linked tag per address). v6 also adds `transactions.block_time` (the including block's timestamp, `cast block`) and `settled_at` (when the engine settled the final status). v7 (D102) adds `payment_requests`: one row per approved `request` (the receiving wallet's name and address, the counterparty's name and address, `amount_wei` and `amount_gwei`, the EIP-681 `uri`, `status` `pending`/`paid`/`cancelled`, changed only by the user, and `settled_at`, when it was), joined to `requests` on `run_id`. v8 (D103) adds `receipts` (`tx_hash`, `chain_id`, `raw`, `saved_at`), `node_errors` (`chain_id`, `tx_hash`, `run_id`, `stage`, `message`, `at`) and `responses` (`re`, `kind`, `run_ids` as a JSON array, `peer`, `ok`, `code`, `message`, `data`, `truncated`, `at`). v9 (D107) adds `mandates.align_days` (the RecurringPayer's `Terms.alignDays`, read by the scan; 31 for pre-v9 batch_payer rows) and `request_meta_derived` (metadata ids outside `query::USER_META`, which the SQL sandbox can't read). In v4 `transactions` also has `cycle` and `due_at`: a collected recurring cycle is a row with `schedule_id` (the on-chain mandate id), `cycle` and `due_at`, unique per `(chain_id, payer_address, schedule_id, cycle)` (`ux_cycle`). `meta` keeps the mandate scan's last block per payer or RecurringPayer (`mandate_scan:<chain>:<address>`), each wallet's RecurringPayer (`rp:<chain>:<payer address>`), the executor's runs in flight (`rp_run:<chain>:<payer address>`) and the last short-deposit run (`rp_short:<chain>:<payer address>`) and each mandate transaction's approver and request (`mandate_tx:<first hash>`).
- **Attachment files (D79):** the daemon writes an approved payment's files to `attachments/<sha256>` next to the database (directory 0700, files 0600, written to `<sha256>.tmp` and renamed), before any row is written, and inserts one `attachments` row per file per history row (`Writer::add_attachment`). The same content is stored once.
- **Money:** `amount_atomic` is an exact decimal `TEXT`; `amount_gwei` is an `INTEGER` for SQL aggregates. SQLite has no unsigned 256-bit integer, and `SUM` on wei either overflows `i64` above 9.22 ETH or loses precision through `REAL`.
- **Fields deliberately absent:** `direction` (received ETH gets its own database), fiat values, timezone columns, tag hierarchy, and any LLM confidence/model metadata. See [INADEQUACIES.md](INADEQUACIES.md).
- **Time:** `occurred_at` and `created_at` are Unix seconds in UTC. A request's timeline is `requests.requested_at` (the prompt, pipeline clock) → `received_at` → `decided_at` (the card answered) → `transactions.occurred_at` (sent) → `block_time` (mined) → `settled_at` (D91). `block_time` is filled on the daemon's pay path only (INADEQUACIES #55). The client converts an IST calendar window to a UTC range before querying; the engine never guesses a timezone.
- **Tags:** a flat, user-owned list. `uncategorized` is seeded. The tag is chosen before the payment (`run --tag`); an unknown tag is offered for creation at a terminal, and saved only once the payment is approved; a script must add it first with `tag add`. Hiding a tag keeps its history.
- **Write-ahead:** the row is written `pending` before broadcast, so a crash leaves a pending row instead of a missing one. `reconcile` can settle it only once it has a hash: a send that failed after cast printed a receipt (D67), or a legacy import.
- **Approver:** on the daemon, the client's login name from `SO_PEERCRED` (D72); on the legacy CLI, `SUDO_USER`, falling back to `USER` (D67).
- **Attachments:** rows point at files outside the database (`path`, `sha256`, `size`); see "Attachment files" above.
- **Migration:** `import_legacy` copies `store.json`'s ledger into `transactions` once, tagged `uncategorized`, so `log` shows payments made before the upgrade.

### History commands

```
policy-engine tag add food
policy-engine tag list
policy-engine tag remove food          # hides it; history keeps the tag

policy-engine log                      # last 20
policy-engine log --since 7d --tag food
policy-engine log --month 2026-06
policy-engine log --payee alice --status pending
policy-engine log --tx 0x…             # full row, attachments, receipt (D103) and node errors
policy-engine log --json | jq
policy-engine log --csv > payments.csv

policy-engine reconcile                # pending rows with a hash → sent; a reverted receipt is held
policy-engine reconcile --accept-reverted   # also marks reverted rows (asks for the policy password)
```

`log` only reads. `reconcile` is the legacy CLI's write path outside `run` and `tag`; it
looks up pending rows older than 120 seconds by default and asks `cast receipt`. A reverted
receipt only changes the row with `--accept-reverted` and the policy password, because one RPC
provider must not be able to rewrite the record on its own. `reconcile` changes the history
only: the weekly cap follows the config ledger, so `policy-engine clear-pending` is what
settles it (D55, D66, D67).

## How RPC works

`cast` talks to a node's HTTP JSON-RPC endpoint. **Signing happens locally**: in the daemon from the Foundry keystore (D74), on the legacy CLI by `cast send --account`, so the provider only sees the signed transaction.

| Step | cast | RPC |
|---|---|---|
| Network check | `cast chain-id` | `eth_chainId` |
| Balance | `cast balance` | `eth_getBalance` |
| Gas price | `cast gas-price` | `eth_gasPrice` |
| Gas estimate | `cast estimate` | `eth_estimateGas` |
| Send (legacy CLI) | `cast send` | `eth_getTransactionCount`, `eth_sendRawTransaction`, `eth_getTransactionReceipt` |
| Send (daemon) | `cast nonce`, `cast mktx --raw-unsigned`, `cast publish`, `cast receipt` | `eth_getTransactionCount`, `eth_sendRawTransaction`, `eth_getTransactionReceipt` |
| Block time | `cast block` | `eth_getBlockByNumber` |
| ENS (Sepolia only) | `cast resolve-name`, `cast lookup-address` | `eth_call` |

**Networks are pinned in code; RPC providers are user data (D92).** `cast::PINS`:

| Network | Chain ID check | Presets (first = default) |
|---|---|---|
| `sepolia` | 11155111 | `publicnode` `https://ethereum-sepolia-rpc.publicnode.com` |
| `ephemery` | 39438165..=39438999 (39438000 + iteration; a new iteration at each ~28-day reset; the range starts at the iteration current when pinned) | `ephemery-dev` `https://rpc.ephemery.dev`, `bordel` `https://otter.bordel.wtf/erigon` (both community nodes; may be down) |
| `hoodi` | 560048 | `publicnode` `https://ethereum-hoodi-rpc.publicnode.com` |
| `anvil` | 31337 | `local` `http://127.0.0.1:8545` (development only) |

- `cast::pin()` accepts those four names, case-insensitively. Any other name is an error, so mainnet can't be reached. `cast::network(name)` is a pin through its first preset (`POLICY_RPC_URL` instead on Sepolia when set; the CLI's `--network`).
- **Chain ID checks.** A provider's `eth_chainId` must be in its pin's range when it is added (`rpc_add`), when it is switched to (`rpc_use`, `network_use`) and before every send (preflight, `batch::chain`). For Ephemery it is also read at the start of each request, since the ID changes at each reset (`cast::connect`); the other pins take theirs from the table.
- **Providers of a network** (`daemon/net.rs`): `startup` (the URL the daemon started with, on its network, when it isn't a preset), the presets, then the user's (`store.json` `rpcs: [{network, name, url}]`, at most 32). Presets and `startup` are never saved and can't be removed. `active: {network, rpc: {<network>: <provider>}}` holds the active network and the provider picked for each; a network with no pick (or a pick since removed) uses its first provider.
- **`--network` and `POLICY_RPC_URL`** pick the daemon's starting network and its URL (`POLICY_RPC_URL` applies to Sepolia only, must start with `http://` or `https://`, an empty value counts as unset). They are the active network and its default provider until the user picks one with `network_use`; from then on the store's `active` wins, across restarts. A sepolia pick other than `startup` also wins over `POLICY_RPC_URL`.
- **Per request.** `Ctx::request()` resolves the active network once at the start of each request, under the `busy` lock for anything that changes state, and the request runs on that `Ctx`, so a switch never lands mid-request. The daemon's shared `Ctx.net` is only the starting network.
- **Background passes.** The settling pass every 5 minutes (reconcile, deposit runs, the mandate scan) runs on `net::served()`: the active network plus every network with a pending ledger entry or a recurring contract or scan (`meta` `rp:` / `mandate_scan:` keys), each through its own provider. `speed_up` / `cancel` find the payment's network the same way. A chain ID from before an Ephemery reset is no longer served (INADEQUACIES #56).
- **Ephemery resets.** BatchPayer and RecurringPayer setups are saved per chain ID (`batch.json` `setup(chain_id, payer)`, `meta` `rp:<chain>:`), a saved BatchPayer is used only if its code is on chain, and the MandateExecutor is found by its code at its CREATE2 address (the deployer `0x4e59…956C` is in Ephemery's and Hoodi's genesis, checked 2026-11-13), so after a reset the engine deploys afresh on the next request. Old mandates and history rows keep their old chain ID as history. Weekly caps count per chain ID, so a reset starts a new week (INADEQUACIES #56).
- **Calibration** forks the network's first preset, never a user's provider (anvil's `--fork-url` is in argv).
- The RPC URL is **always passed**, in the `ETH_RPC_URL` environment variable rather than `--rpc-url`, so a keyed URL stays out of `ps`. Without it, `cast` falls back to localhost. Errors show only `scheme://host[:port]`.
- The chain ID is checked before every send and passed to `cast send` with `--chain`, so the signature is pinned to that chain.
- Addresses go to `cast` as full checksummed `0x` strings and values as integer wei. `cast` never resolves a name or parses a float here.
- `cast` runs through `std::process::Command` with an argument array, never through a shell. It must be on `PATH`.
- A provider can lie about what it reads back (balance, gas) and sees our IP, but it can't alter a signed transaction. The chain ID is part of the signature, which blocks replay on other networks.

## Recurring payments and batching (`f020202`)

`policy-engine batch <plan|setup|run|revoke|clear-pending|pause|resume|calibrate>`. A **mandate** is a standing instruction: pay this payee this amount every interval, from a start date, for N cycles. A **cycle** is one due date of one mandate. An **execution day** is one group of payments that go out together.

### Input: the `recurring` intent

`batch` reads only a pipeline output with `intent: "recurring"` ([PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md) 3.1, example `pipeline-outputs/valid/recurring.json`); anything else is refused (D57).

- The file goes through `input::parse` first, so every pipeline rule applies (equal list lengths, at most `MAX_PAYEES`, no repeated payee, real dates, `amounts[i] <= caps[i]`). A `pay` intent is refused with a pointer to `policy-engine run`, and `policy-engine run` refuses a `recurring` file with a pointer to `batch`.
- Each list index becomes a mandate: `every` `day` → every day, `week` → every 7 days, `month` → monthly, `Nd` → N days, `Nm` → N calendar months. Month intervals keep the start's day, clamped to the month's end (31 Jan → 28 Feb → 31 Mar for monthly, 31 Jan → 31 Mar → 31 May for `2m`). The high bit of the contract's `uint32 every` encodes multi-month intervals; zero remains monthly, and positive values without the high bit remain days. `counts` → cycles (1-1,000); `caps` → the mandate's per-payment cap, checked again before signing and shown on the approval screen (D42).
- The mandate id is derived from the payee: a name with spaces as `_`, or `addr-` plus the address's first 8 and last 4 hex digits. Progress is recorded per (chain, payer, id).
- `starts`: UTC days, years 2000-2199. A mandate with no record in `batch.json` is refused if it starts before today (D43).
- A payee name must be in the payee list (`batch` never prompts to add one). An unsaved address is a one-off payee with no cap, shown as such.

### Modules (`src/batch/`)

| Module | Job |
|---|---|
| `mandate.rs` | Strict parsing, calendar arithmetic, `due(cycle)`, `fingerprint()` |
| `profile.rs` | `GasProfile`: measured gas per chain; `fit_linear`; `TX_GAS_CAP` (2^24), `TXPOOL_MAX_TX_BYTES` (128 KiB) |
| `calibrate.rs` | Measures a profile from receipts on a throwaway anvil fork of the target chain |
| `plan.rs` | The pure decider: payments, execution days, per-day batch split, totals, break-even, notes |
| `explain.rs` | The plan report and the plain-language BatchPayer vs EIP-7702 explanation |
| `abi.rs` | Embedded bytecode (`policy-engine/contracts/bytecode/*.hex`), `pay(address[],uint256[])` calldata, CREATE2 executor address |
| `chain.rs` | The `cast` calls batching needs, under the same rules as `cast.rs` |
| `state.rs` | `batch.json`: setups, profiles, per-mandate progress |
| `run.rs` | The commands, the run approval screen, execution and recording |

### Contracts (`policy-engine/contracts/`, solc 0.8.30 pinned, no dependencies)

| Contract | Role |
|---|---|
| `BatchPayer` | Deployed by one payer (`owner` immutable). `pay(to[], amounts[])` is owner-only, forwards exactly `msg.value`, all-or-nothing, 2300-gas stipend per payee, holds nothing, stores nothing. `payChunk` (f020203, D49) is described under "Multi-payee pay runs". |
| `BatchExecutor` | EIP-7702 delegate shared by every payer on a chain, deployed at a fixed CREATE2 address (`0xB26016289b4E1bbD38e252D2459f69cb3Ff3cc8A` since D49) through `0x4e59b44847b379578588920cA78FbF26c0B4956C` with salt 0. `pay` only accepts `msg.sender == address(this)` (the account's own self-call). Stateless. Has `receive()` and the ERC-721 / ERC-1155 receiver hooks, so the delegated account still accepts ETH and NFTs. |
| `RecurringPayment` | The "one contract per mandate" baseline. Only measured, never deployed by the engine. |
| `RecurringPayer` | The daemon's deposit-paid recurring (D87): one per payer, holds the deposit and mandates (ids from 1 000 001); `runDue` by the owner or the executor key pays due cycles, honouring each mandate's `alignDays` and `skipMissed`. Shares `MandateLib` and the `CyclePaid` event with `MandateExecutor`. |
| `MandateExecutor` | EIP-7702 delegate for the daemon's recurring mandates (D85): shared, CREATE2 salt 0; the account registers mandates by self-call and each payee calls `collect` for due cycles; state lives in one ERC-7201 namespace; at most 1000 cycles per mandate. Shares `MandateLib`. |

`tests/batch_anvil.rs` fails if the embedded hex differs from `forge inspect`.

### Gas profile and calibration

`batch calibrate` (and `plan`/`setup`/`run` when the saved profile is missing or older than 30 days) starts `anvil --fork-url <source> --enable-tx-gas-limit`, creates a throwaway keystore in a temp HOME, funds it on the fork, and measures from receipts:

| Field | Measured as |
|---|---|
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
|---|---|---|
| Plain transfer, existing / new account | 21,000 / 21,000 | 21,000 / 204,600 |
| `RecurringPayment` deploy / first pay / next pay | 359,766 / 53,244 / 36,144 | 2,399,330 / 143,964 / 46,044 |
| `BatchPayer` deploy | 287,757 | 1,898,917 |
| `BatchPayer` per batch: fixed + per existing / per new payee | 22,369 + 10,150 / 35,150 | 22,369 + 12,898 / 196,498 |
| EIP-7702 delegation / executor deploy | 36,844 / 424,932 | 58,061 / 2,883,762 |
| Executor per batch: fixed + per existing | 22,362 + 10,233 | 16,362 + 12,933 |
| Block gas limit | 60,000,000 | 200,000,000 |

### The decision (`plan.rs`)

1. **Payments:** every unpaid cycle of every mandate, sorted by due date. Only the first payment ever to an empty account is marked `creates_account`, whichever mandate makes it.
2. **Execution days:** greedy from the earliest due date; a day takes every payment due within `--align-days` (default 0) after its first. Payments are never late, and are early by at most `--align-days`.
3. **Per day and method:** a payment is a batch candidate if its payee has no code and it costs less inside a batch than alone (`perExisting`/`perNew` < `plainExisting`/`plainNew`). Candidates are sorted by saving and packed into batches up to the limits below. A batch is kept only if its total saving exceeds `fixed`; everything else is a separate transfer.
4. **Limits per batch transaction:**
   - regular gas ≤ 95% of 2^24 (EIP-7825);
   - total gas ≤ `--block-share` (default 25%) of the block gas limit;
   - calldata ≤ 128 KiB − 2 KiB (geth's default tx-pool size limit);
   - without EIP-8037 all gas is regular, so both caps apply to everything. Under EIP-8037, account-creation gas is state gas outside the 2^24 cap but inside the block share.
5. **Totals over the whole schedule:** plain; one contract per mandate (deploy each mandate with cycles left, first and later `pay()`, plus the contract-call new-account surcharge); BatchPayer (setup unless already verified on chain); EIP-7702 (delegation unless delegated, plus the executor deploy unless it exists).
6. **Baseline:** the cheaper of plain and one-contract-per-mandate.
7. **Break-even:** the first execution day where the method's cumulative cost (setup up front) is at or below the baseline's cumulative cost; none if the method's final total is above the baseline's.
8. **Recommendation:** batch with the cheapest method that beats the baseline and batches at least one payment; otherwise don't batch. The user chooses the method in `batch setup` regardless.
9. **Rules of thumb printed with the plan:** minimum payees for one batch to beat separate transfers (`fixed / (plain − perExisting) + 1`), payees per day needed to recover setup within the schedule's cycles, and days needed with 5 payees.

Decisions are made in gas units, so they don't depend on the gas price (see INADEQUACIES).

### Commands

| Command | Sends | What it does |
|---|---|---|
| `batch plan <file>` | Nothing | Report: totals for all four ways, break-even day, recommendation, rules of thumb, notes. Suggests `--align-days 3` or `7` when that would make batching win. |
| `batch setup <file>` | Deploy or delegation | Prints the plan and both plain-language explanations, then a menu (BatchPayer, EIP-7702, Cancel; default Cancel). An approval screen, then `cast send`. EIP-7702 is not offered if the payer already has other code. |
| `batch run <file> [--skip-missed]` | Payments | Pays every unpaid cycle due on or before today (UTC), plus up to `--align-days` early. With `--skip-missed`, only each mandate's latest overdue cycle is paid and the earlier ones are recorded as skipped. One approval screen for every transaction, listing the skipped cycles too. A `recurring` request whose mandate has no record in `batch.json` and starts before today is refused here, in `plan` and in `setup` (D43). |
| `batch revoke <file>` | EIP-7702 only | Delegates to the zero address (clears the code). For BatchPayer, only forgets it. |
| `batch pause <file> <id>` | Nothing | Leaves the mandate out of every plan and run (it counts as fully done) until resumed. |
| `batch resume <file> <id> [--pay-missed]` | Nothing | Unpauses. Cycles that fell due while paused (due before today) are recorded as skipped, unless `--pay-missed`. |
| `batch clear-pending <file> <id> [--tx <hash>]` | Nothing | Resolves cycles with an unknown outcome: by receipt if a hash is known; otherwise the user says, and "not paid" needs the policy password if one is set. |
| `batch calibrate` | Nothing (fork only) | Measures and saves the profile. |

### `batch run` flow

```
recurring request + store (locked) + batch.json
  → setup check          BatchPayer: code hash + owner() == payer; 7702: code == 0xef0100 || executor
  → due payments         unpaid cycles with due <= today (+ align), in order per mandate
  → resolve::build       per payment; weekly total includes earlier payments in this run
  → policy::allows(false) per payment → over_cap_warning for each breach → one authorize_override
  → plan::day_plan       same split as `batch plan`
  → cast estimate        per batch; a batch whose estimate >= its payments sent separately,
                         or (no EIP-8037) > 2^24, is sent as separate transfers instead
  → cast::preflight      per separate transfer
  → balance check        sum(values) + sum(gas limit × max fee)
  → render_run + confirm
  → per transaction: store.reserve each payment → send → store.settle each → batch.json
```

- **Order:** separate transfers that create an account, then batches, then the other separate transfers. Execution stops at the first revert or error, so a mandate's later cycle is never paid before an earlier one.
- **Recording:** a mined batch settles every ledger entry with the same receipt. A revert marks them reverted and pays no cycle. An error leaves the entries pending and marks the cycles pending in `batch.json`, which blocks the mandate until `clear-pending`.
- **Approval screen:** sender and every payee as full addresses; per payment the amount, mandate id, cycle n/N, due date with OVERDUE/today/EARLY, cap usage or "one-off payee: no cap applies", a loud line for an overridden cap, and "creates it" for new accounts; per transaction the gas upper bound; the balance before and after (lower bound); the batched vs separate gas; "all or nothing"; the testnet notice.

### `batch.json`

Beside `store.json` (`state::path_for`), 0600, atomic rename, read and written only while the store lock is held.

- **`setups`:** `{chainId, payer, kind: batchPayer|delegated, contract, codeHash, txHash}`.
- **`profiles`:** one `GasProfile` per chain.
- **`progress`:** `{chainId, payer, mandate, fingerprint, paid, skipped[], paused, pending[]}`. `paid` counts cycles done (paid or skipped); `skipped` lists the ones never paid on purpose; `skipped` and `paused` are optional, so older files still load. The fingerprint covers payee, amount, start and interval (not the cycle count), so a changed schedule under the same id is refused, and a mandate can be extended.

### Compatibility with `f020201_smart_cont` (checked 2026-11-08 at `3d4b396`)

That branch adds a `RecurringPayments` hub and its `RecurringDelegate` (top-level `contracts/`, `docs/contracts/`). Its 33 forge tests pass (first run, with OpenZeppelin v5.4.0 and forge-std v1.10.0). `git merge-tree` of the two branches is clean: no shared path is edited by both except separate rows of the AGENTS.md layout table.

| | f020201 hub | f020202 batching (this branch) |
|---|---|---|
| Who starts a payment | The payee proposes, the payer accepts once | The payer, through a `recurring` request |
| Who sends each payment | Anyone (keeper bot) calls `processDue`; pulls from the payer | The payer, after an approval screen per run |
| Policy engine caps, ledger | Not applied to hub charges (only the hub's `maxAmount`) | Every payment goes through Cedar caps and the ledger |
| Tokens | One ERC-20 plus ETH | ETH only |
| Schedule | Fixed day intervals (1-365); missed periods skipped | Calendar months or day intervals; overdue paid unless `--skip-missed` |
| Pull or push | `Allowance` mode: ERC-20 approve + `transferFrom` pull (called `BatchPayer` until D45) | `BatchPayer`: a push contract the payer calls with a list |
| EIP-7702 delegate | `RecurringDelegate` (only the hub may call `pay`) | `BatchExecutor` (only the account itself may call `pay`) |

- **One delegation per account:** an EOA can delegate to only one of `RecurringDelegate` or `BatchExecutor`. Delegating to ours stops the hub's `Delegated7702` plans (they fail the hub's codehash check and retry 3 times); delegating to theirs makes `batch run` refuse 7702 batches. `batch setup` names the existing delegate and offers only BatchPayer when the account is delegated elsewhere. A wallet can still use the hub's `Allowance` (ERC-20 approval) mode alongside our 7702 mode, or our BatchPayer contract alongside the hub's 7702 mode. The two delegates stay separate (D44).
- **Taken from f020201 into this branch:** NFT receiver hooks on the 7702 delegate; fuzz tests; skipping missed cycles instead of a lump catch-up (`--skip-missed`, and `resume` skips by default); pause and resume per mandate.
- **Not taken, on purpose:** the permissionless keeper (it would pay without the engine's approval screen and caps); ERC-20 support (the engine is ETH-only, INADEQUACIES #4); hub-level admin (owner, global pause), which our stateless per-payer contracts don't need.

## Multi-payee pay runs (`f020203`)

A `pay` file with more than one payee (at most 100, D50) goes from `main.rs`, after resolution and Cedar, to `multi::run`. One payment keeps the original path above.

### Modes (D46)

| Mode | Transactions | One payment fails |
|---|---|---|
| A | One per payment | Only that payment fails; the rest are still sent |
| B (default) | One batch | The whole batch reverts |
| B.1 | One batch per chunk | Its chunk reverts; other chunks are paid |
| B.2 | One batch per chunk | It is skipped and its ETH refunded in the same transaction; the rest are paid |

Payees with code are always separate transactions. A chunk of one becomes a plain transfer. Separate transactions are outside every batch, so in mode B they succeed or fail on their own; the approval screen says so and labels the chunk "all or nothing for this chunk only" when the plan has any. Chunks are as large as the per-transaction limits allow (D34). Mode B that doesn't fit one transaction is refused (the user can switch the run behind the password).

### Modules (`src/multi/`)

| File | Job |
|---|---|
| `settings.rs` | `settings.json` beside the store: the saved `Mode` (the CLI's default B; the daemon asks each time, D123), the saved recurring method (`recurring`, D123) and each wallet's `Method` (contract or EIP-7702). 0600, atomic rename, only under the store lock. |
| `plan.rs` | The pure decider: `decide(mode, facts, costs, limits)` → chunks, separate transactions with reasons, estimated gas against mode A, `Verdict`. |
| `send.rs` | `execute`: broadcast every transaction with an explicit nonce (`cast send --async`), reusing the nonce of one that failed to broadcast; then watch receipts, detect the stuck head of the queue, and ask the `Operator` (speed up, cancel, wait, stop). `outcomes` maps receipts and logs to one `Outcome` per payment; `ledger_receipt` maps an outcome to how its ledger entry settles. |
| `screen.rs` | `lines` (pure approval screen), `approve` (ratatui pager: `y` send, `n`/Esc cancel, `m` change mode, arrows and PgUp/PgDn scroll), `report`. |
| `flow.rs` | `run` and `settings_cmd`, plus the terminal `Operator`. |

### `run` flow

1. Load `settings.json`. Check the chain ID. Read each payee's code and whether its account exists.
2. If the mode batches: the wallet's method (asked once if unset, saved without a password), the on-chain setup (verified as in `batch`; a BatchPayer must have today's runtime with `payChunk`, owner words normalised), and the gas profile (calibrated as in `batch`, D33).
3. `plan::decide`. If batching is needed and the method isn't set up, `batch`'s own setup step runs (deploy or delegation, with its own approval screen), then planning repeats.
4. Live `cast estimate` for every chunk (`payChunk` calldata) and every separate transfer. B.2 chunks sign with estimate + 10% + 15,000. Max fee 2 x gas price, tip `eth_maxPriorityFeePerGas` capped at the max fee. The balance must cover every value plus every gas limit at the max fee.
5. The approval screen, built only from resolved data, the plan and chain reads:
   - the run id, wallet and network;
   - the **mode reminder**: the mode in force, whether it is the saved choice or changed for this run, a worked example, the method, `[m]`, and a gas verdict against mode A (savings, or what A would save, noting a one-time setup);
   - each transaction in send order: chunk heading (what fails together) or separate heading (why), value, gas upper bound, then each payment with its id, name, full address, amount, cap usage and any override;
   - totals, balance before and after (lower bound), and the testnet notice.
6. `[m]`: policy password (3 tries; three wrong cancel the run, D47), then a mode for this run and optionally the default. Back to step 2.
7. `y`: every payment is reserved in the ledger, then `send::execute`. Each event (broadcast, mined, stuck, sped up, cancelled) prints one line.
8. Outcomes settle the ledger (paid → sent; failed, cancelled, not sent → reverted; unknown stays pending). The report lists every payment, then the unpaid ones again. Exit code 0 only if all were paid.

### Ids

| Id | Form | Where |
|---|---|---|
| Run | `R-` + 8 hex (time, process, payees, amounts) | Screen, report |
| Transaction | `C1`, `C2` (chunks), `S1`, `S2` (separate), in send order | Screen, report, watchdog prompts |
| Payment | `<run>-<tx>-P<n>`, `n` = position in the file | Screen, report |
| Chunk on chain | `keccak256("policy-engine/f020203/<run>/<tx>")` | `payChunk`'s `chunk` argument and both events |

### Contract: `payChunk` (D49)

`payChunk(bytes32 chunk, address[] to, uint256[] amounts, bool atomic)` on both `BatchPayer` (owner-only) and `BatchExecutor` (self-call only). Value checked first; `atomic` reverts on any failure; otherwise each failure logs `PaymentFailed(chunk, index, payee, amount)` and is refunded to the owner (kept in the account for the executor). Always logs `ChunkPaid(chunk, paid, failed, refunded)`. The engine trusts a chunk's outcome only from logs by the expected emitter, under its chunk id, whose summary matches the failure logs.

### Watchdog (D48)

| Event | Engine | User |
|---|---|---|
| Broadcast refused (pending nonce unchanged) | Nonce kept for the next transaction | Retry / Skip / Stop sending |
| `cast` errors but the pending nonce moved | Marked unknown, nonce counted as used | Told to check the explorer |
| Head of the queue unmined after 3 blocks, or base fee above its max fee | Shows what waits behind it and the proposed fees (both +12.5% at least; tip at least the node's suggestion; max fee at least 2 x base fee + tip) with the extra worst-case cost | Wait 3 more blocks / Speed up / Cancel (0-ETH self-send at the nonce) / Stop watching |
| Any version at the nonce mined | That receipt decides; a mined cancel means cancelled | |

### Tests

- Unit: the decider (modes, break-even at 3 payees, setup, code payees, lone payments, 100 payees on osaka and Sepolia profiles, refusal of B and chunking under tight limits), fee bumps and stuck detection, outcomes for every result, `payChunk` calldata against `cast calldata`, log parsing and trust rules, the screen and report text, pager keys, settings round trip and file mode.
- Forge: `payChunk` atomic and per-payment through BatchPayer and the delegated executor, value checked first, strangers refused, and a fuzz of exact value movement.
- `tests/multi_anvil.rs`: B.2 refund through a BatchPayer, a reverted B.1 chunk not blocking the next, a refused broadcast whose nonce is reused, a stuck transaction sped up (the replacement is what is mined, and the later one waited behind it), a stuck transaction cancelled, and B.2 through a 7702-delegated wallet.
