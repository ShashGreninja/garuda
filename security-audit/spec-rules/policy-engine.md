# Spec rules: policy engine, daemon, socket, wallet

## Revision for commit `1933a46f` (read before using any row)

The rows R-PE-001 to R-PE-124 were extracted at `d05e9c7`. Since then D131 cut the engine CLI,
D135 removed the `admin` socket message (every change is a `submit` intent, `hello.version` is
`2`), and D136-D155 added features. The rows below are **stale**: re-extract them from the
current ENGINE-SOCKET.md and PIPELINE-OUTPUT.md 3.7-3.9 into SPEC-RULES.md, using this table as
the map. Rows not listed still read correctly (re-check the quoted source anyway).

| Row | What changed | Now (source) |
|---|---|---|
| R-PE-008 | Version | `hello.version` must be `2`; `bad_version` otherwise (ENGINE-SOCKET §1, D135) |
| R-PE-032 | `ready` fields | Also `flagged` (absent when false, D138) and `cancel_due[]` (absent when empty, D137); `version: 2` (ENGINE-SOCKET §3) |
| R-PE-038, R-PE-040 | `admin pipeline_allow` | `settings` `allow_reads` (ENGINE-SOCKET §1, PIPELINE-OUTPUT 3.7) |
| R-PE-046 | `pipeline_allow` / `pipeline_deny` | `settings` `allow_reads` asks the policy password (already on: `ok`, nothing asked); `deny_reads` now shows a `confirm`, no password (PIPELINE-OUTPUT 3.7) |
| R-PE-057 | `rate` was `unsupported` | `rate` is answered whether reads are on or off, from Uniswap V3 QuoterV2 on Sepolia; USDT, unpinned assets and other networks are `unsupported` (ENGINE-SOCKET §2, §3; D136/D143) |
| R-PE-060 | Intents the daemon runs | Runs `pay`, `directory` (was `config`), `recurring`, `request`, `wallet`, `network`, `settings`, `preferences`, `mandate`, `deposit`, `tx_control`; reads `status`, `history`, `insight`, `activity`, `rate`; `swap` and Parsed intents `unsupported` (ENGINE-SOCKET §2) |
| R-PE-061 | "like the admin network ops" | `network` runs on the shared context and is refused as a `sequence` step; so is `settings` (`bad_request`, PIPELINE-OUTPUT 3.7) |
| R-PE-071 | `data: null` list | `null` for `directory`, `settings`, `preferences`, `network` `remove_rpc` and `calibrate` (ENGINE-SOCKET §3 `ok`) |
| R-PE-072, R-PE-093, R-PE-103, R-PE-114 | `admin payer_add` | Removed. Only the `wallet` intent adds a wallet: confirm, policy password, `keystore_file`, `keystore_password` (3 tries per request, not counted in the back-off) |
| R-PE-073 | `network_use`, `rpc_add`, `rpc_use`, `rpc_remove` | `network` intent: `use` (with or without `rpc`; a provider can't be chosen without switching to it), `add_rpc`, `remove_rpc`, `calibrate`; `data` `{network, chain_id, rpc}` for `use` and `add_rpc` (ENGINE-SOCKET §2, D135) |
| R-PE-074, R-PE-119 | `admin speed_up` / `cancel` | `tx_control` `speed_up` / `cancel` (`target`: a hash or `"stuck"`); an `approve` card with a speed pick; `over_limit` past `speedup_limit`; cancels never capped (D139) |
| R-PE-082 | "a Parsed `config` change" | a Parsed `directory` change; `activity` off Ephemery; `rate` cases above |
| R-PE-085, R-PE-121 | `recurring_fund` / `withdraw` / `rotate` | `deposit` intent `fund` / `withdraw` / `rotate`; `busy` while an executor run is being mined; `data` `{contract, executor}` |
| R-PE-087 | "Every admin op except ... resolves the active network first" | No longer stated; re-derive which intents can answer `bad_rpc` |
| R-PE-090 | Card list | `approve` for every payment, a recurring setup, a `mandate` request, a `deposit` request, `tx_control` `speed_up` / `cancel`, a BatchPayer deploy |
| R-PE-092, R-PE-105 | `password_set` | `settings` `change_password`: current password, then `new_password` (4+); `no_password` with none set |
| R-PE-096 | Confirm list | Adds `directory`, `preferences`, `settings` `deny_reads` (ENGINE-SOCKET §3 Prompts) |
| R-PE-106 | CLI | The CLI keeps only `daemon`, `password set`, `access-mode` (D131); `password set` is still the only way to set the first password |
| R-PE-113 | Over-cap prompt | The `password` prompt now carries `summary` (the payments' card with the preflight fee, over-cap ones marked) for `pay`; recurring overrides have none (D117, INADEQUACIES 69) |
| R-PE-115 | `admin batch_mode` | `preferences` `batch_mode` (`A`, `B`, `B.1`, `B.2`, `ask`) and `recurring_method` (`7702`, `batch_payer`, `ask`): policy password for any value; or `remember` on the `mode` prompt (policy password unless already the default) |
| R-PE-116 | `admin watchdog` | `preferences` `watchdog`: `false` needs the policy password; off still reports stuck payments (D139) |
| R-PE-117 | `admin rpc_add` | `network` `add_rpc` only |
| R-PE-118 | `admin clear_pending` | `tx_control` `clear_pending` |
| R-PE-120 | `admin mandate_*` | `mandate` intent (`pause`, `resume` with `pay_missed`, `cancel`, `revoke`) by `#<id>`, payee name, address or ENS; several matches open a `mode` pick (`#<id>` each, and `all`); `data` `{tx_hashes, mandates}` |
| R-PE-122 | Ops without a password | `network` `use` and `remove_rpc` (a confirm), `calibrate`, `directory` `tag_remove`: re-derive from ENGINE-SOCKET §3 and PIPELINE-OUTPUT 3 |
| R-PE-123, R-PE-124 | Password lists | Re-derive: adds `settings` `unflag`, `preferences` (`batch_mode`, `recurring_method`, `watchdog: false`, a higher `speedup_limit`), `remember` on a `mode` prompt, paying a retiring payee by name; removes "adding a wallet on the legacy CLI" |

## New rules since `d05e9c7` (starting points; complete them in SPEC-RULES.md)

| ID | Rule | Source | Area |
|---|---|---|---|
| R-PE-125 | `strike` (`why` cut to 200 characters) is not a request: never in `requests`, no prompt, no lock; three in ten minutes flag the session for 24 hours; `data` `{flagged}` true only for the strike that set it | ENGINE-SOCKET §2; D138 | S5 |
| R-PE-126 | `settings` `unflag` clears the flag early behind the policy password; not flagged: `ok`, nothing asked | PIPELINE-OUTPUT 3.7 | S6 |
| R-PE-127 | `settings` must be alone: a `settings` step in a `sequence` is `bad_request`; the gate refuses the plan first | PIPELINE-OUTPUT 3.7 | L5 |
| R-PE-128 | `preferences`: one `confirm` with a line per change; a field equal to what is saved is left out and needs nothing; all equal: `ok`, nothing asked; may be a `sequence` step | PIPELINE-OUTPUT 3.7 | L10 |
| R-PE-129 | `speedup_limit` `economy`/`normal`/`express` = 2x/4x/8x the first send's max fee; raising needs the policy password; a speed-up past it is `over_limit`, nothing signed | PIPELINE-OUTPUT 3.7; ENGINE-SOCKET §3; D139 | L6 |
| R-PE-130 | `query pending` marks `stuck: true` once a row has been pending 180 s (`watch::STUCK_AGE_SECS`), watchdog on or off | ENGINE-SOCKET §2 | L6 |
| R-PE-131 | The `mode` prompt comes before the card for a multi-payee `pay` (`A`, `B`, `B.1`, `B.2`) and a `recurring` (`7702`, `batch_payer`), with per-option estimates; `remember: true` saves the pick, with the policy password unless already the default | ENGINE-SOCKET §3; D123, D133 | L5 |
| R-PE-132 | Payees are retired, never deleted: a retired name is `unknown_payee` saying when it was retired; a payment to its old address is flagged on the card; retired names and addresses don't count for `duplicate_payee` | D137/D140; ENGINE-SOCKET §3 | L3 |
| R-PE-133 | Removing a payee a live mandate still pays makes it retiring: with ≤ 4 payments left the mandate finishes first; with more it pays once more, then the payee is retired and the mandate goes into `cancel_due`; a retiring payee can't get a new mandate (`payee_retiring`); paying it by name asks the policy password | D140 | L3 |
| R-PE-134 | `duplicate_payee` is refused before the confirm and carries the saved payee's `name` and `address` | ENGINE-SOCKET §3; D118 | L3 |
| R-PE-135 | `activity` answers only on Ephemery (else `unsupported`); `indexer_unavailable` when the indexer is unreachable, refuses the token, or is on another chain ID | ENGINE-SOCKET §3; D145 | L7 |
| R-PE-136 | On Ephemery with the token set and reads allowed, `query log`, `query sql`, `history` and `insight` first store new transfers from the indexer, unless every wallet synced in the last 30 s; a failure is logged and the read answers from what is stored | ENGINE-SOCKET §2 (Chain transfers); D147 | L7 |
| R-PE-137 | Chain rows carry `source: "chain"`, `direction`, `wallet`, `counterpartyName`, `counterpartyAddress`, `txId` `chain:<hash>`, a summary ending "Seen on chain by the indexer."; they are left out under `tags` or a `status` other than `confirmed`/`reverted`; the EIP-7708 copy is stored once | ENGINE-SOCKET §2; D147, D148, D150 | L7 |
| R-PE-138 | `direction`: `in` (chain rows only), `out`, `all`/absent; anything else `refused` | ENGINE-SOCKET §2; D148 | L7 |
| R-PE-139 | Chain transfers are never used to send, settle or count caps, and close no request | INADEQUACIES 77 | L2 |
| R-PE-140 | `query sql` / `insight` refuse an aggregate with no `GROUP BY` under `ORDER BY ... LIMIT n`, and a time column compared with date text; not a `LIMIT` with no `ORDER BY`, nor scalar `min(a,b)`/`max(a,b)`; the message names the mistake and the rewrite | ENGINE-SOCKET §2 (SQL refusals); D148, D151 | L7 |
| R-PE-141 | `query log` `limit` at most 1000; `format` `csv`/`json`; CSV RFC 4180, tags joined with `\|`, a field starting `=`, `+`, `-` or `@` gets a leading `'`; every answer fits one line, `truncated` set when rows are dropped or more match | ENGINE-SOCKET §2; D132 | L7 |
| R-PE-142 | The wallet saves exports as a new `0600` file in `~/wallet-exports` (dir `0700`) | FEATURES; D132 | S12 |
| R-PE-143 | `rate`: ETH and USDC on Sepolia only, an effective rate (fee and price impact), a 15 s cache for reads; default amount 0.01 ETH / 10 USDC | FEATURES; PIPELINE-OUTPUT 3.5; D136 | L14 |
| R-PE-144 | Executor re-sends: +25% fees at 30/10/5 minutes by the speed picked, up to 2x/4x/8x the first fee and never above 0.5% of the ETH paid; then it waits; pending ≥ 30 min is a warning in `query mandates` | INADEQUACIES 53; D139 | L4 |
| R-PE-145 | The wallet's `preference` reply only stages a change in the Preferences card; the value is ≤ 64 characters, no `://`, no control characters; never in `steps`/`plan`; never sent to the engine | PIPELINE-STDIO §4; D129, D130 | L10 |
| R-PE-146 | A `blocked` reply shows a security warning (reason cut to 200 characters) and counts one strike | PIPELINE-STDIO §4; D118 | S20 |
| R-PE-147 | Text without `/` always goes to the pipeline; only the forms `/help` lists are live | D137, D138 | L10 |
| R-PE-148 | The pipeline child is restarted on the next message after it dies; the message it was working on is not re-run | PIPELINE-STDIO §1; D137 | L10 |
| R-PE-149 | `wallet-host` never forwards `submit`, `sequence` or `admin` from the browser; menu `action`s become fixed templates filled from validated fields | extension/README.md; Extension D150 | S17 |
| R-PE-150 | `wallet-host` relays a `prompt` to the browser only when its `re` is the host's open request; an answer is accepted only for a prompt in its open set | extension/RED-TEAM.md finding 1 (mitigation 3); `prompt_allowed` | S17 |
| R-PE-151 | `wallet-host` drops `pe-clients` right after connecting, before any file is written; its log is `$XDG_STATE_HOME/ef-wallet/wallet-host.log` (dir 0700, file 0600, `O_NOFOLLOW`), message types only | extension/RED-TEAM.md finding 2 | S12 |
| R-PE-152 | Extension attachments: at most 8 files, 600 KB in all, sent only on the `pay` the assistant makes | FEATURES; Extension D151 | L13 |
| R-PE-153 | Only the engine says a request succeeded; the extension shows fixed sentences for what the wallet can't do | Extension D158 | L13 |
| R-PE-154 | `FLOWTRACE=1` works only in dev mode; a password answer is never parsed or written; secret-looking keys are masked; trace files 0600 in a 0700 dir | FLOWTRACE.md; `wallet/src/trace.rs`; pipeline D61, D63 | S12 |
| R-PE-155 | The web reader pins the validated address for the fetch and refuses compressed bodies | pipeline D73 | S4 |
| R-PE-156 | Model API keys live in `~/.config/wallet/<provider>.key` (or the provider's env var), `0600`; picking a remote provider in the Preferences card is the consent; the status line is red when a role is remote | PIPELINE-STDIO §5; ENGINE-SOCKET §4; D136 | L10 |

| ID | Rule (one sentence, concrete, with the numbers) | Source (file § / decision id) | Area | 
|---|---|---|---|
| R-PE-001 | The daemon listens on `/run/policy-engine/engine.sock` by default; `policy-engine daemon --socket` changes the path. | docs/ENGINE-SOCKET.md §1 | S5 |
| R-PE-002 | The socket is mode 0660 with group `pe-clients`, so only processes holding `pe-clients` (and root) can connect. | docs/ENGINE-SOCKET.md §1; D72 | S5 |
| R-PE-003 | The socket is bound under `umask 0117`, so it is 0660 from the first moment it exists. | docs/policy-engine/ARCHITECTURE.md (daemon, Process hardening) | S5 |
| R-PE-004 | The engine records the peer's login name from `SO_PEERCRED` (the effective uid at `connect`) as the approver; it cannot tell which program connected. | docs/ENGINE-SOCKET.md §1; D72 | S5 |
| R-PE-005 | Framing is one JSON object per line, UTF-8, `\n`-terminated, at most 1 MiB per line. | docs/ENGINE-SOCKET.md §1 | S5 |
| R-PE-006 | A line that is too long or is not a known message gets `done` with code `bad_message` and `re: ""`, and the connection stays open. | docs/ENGINE-SOCKET.md §1 | S5 |
| R-PE-007 | Unknown fields are refused in every socket message. | docs/ENGINE-SOCKET.md §1 | S5 |
| R-PE-008 | `hello.version` must be `1`; a wrong version is answered with code `bad_version`. | docs/ENGINE-SOCKET.md §1, §3 (done codes) | S5 |
| R-PE-009 | At most 32 connections are served at once (`daemon::MAX_CONNECTIONS`); a further one is closed at accept, without a message. | docs/ENGINE-SOCKET.md §1; D90 | S5 |
| R-PE-010 | Each connection uses one thread and one descriptor, and the thread spawn is fallible (a failed spawn must not take the daemon down). | D90; docs/policy-engine/ARCHITECTURE.md (Daemon limits) | S5 |
| R-PE-011 | An `accept` error backs off 100 ms to 1 s and is logged once. | D90 | S5 |
| R-PE-012 | A write to a client that stops reading times out after 10 s (`conn::WRITE_TIMEOUT`) and ends that connection, its request and its hold on the lock. | docs/ENGINE-SOCKET.md §1; D90 | S5 |
| R-PE-013 | `hello` is optional: other messages are handled without it. | docs/ENGINE-SOCKET.md §1 | S5 |
| R-PE-014 | `hello` is answered with `ready`, not `done`. | docs/ENGINE-SOCKET.md §2 | S5 |
| R-PE-015 | A `hello` whose store can't be loaded gets `done` code `engine_error` instead of `ready`. | docs/ENGINE-SOCKET.md §3 (done codes) | S5 |
| R-PE-016 | Every client message has an `id` of 1 to 64 characters from `A-Z a-z 0-9 _ . : -`; any other id is `bad_message` (the id is echoed and logged). | docs/ENGINE-SOCKET.md §1; D90 | S5 |
| R-PE-017 | A client message `id` is unique per connection. | docs/ENGINE-SOCKET.md §1 | S5 |
| R-PE-018 | Every engine message about a request carries `re: <id>` of that request. | docs/ENGINE-SOCKET.md §1 | S5 |
| R-PE-019 | A request ends with exactly one `done`. | docs/ENGINE-SOCKET.md §1 | S5 |
| R-PE-020 | `submit` (except read intents), `sequence` and `admin` take one process-wide lock, so state changes run one at a time. | docs/policy-engine/ARCHITECTURE.md (daemon, Concurrency) | S5 |
| R-PE-021 | `query` takes no lock (and reads `store.json` without the store lock), so a second client can read while the first waits at a card. | docs/policy-engine/ARCHITECTURE.md (Concurrency, Pipeline queries); D70 | S5 |
| R-PE-022 | While a prompt is open, other requests on the same connection get `busy`. | docs/ENGINE-SOCKET.md §3 | S5 |
| R-PE-023 | While a prompt is open, an `answer` naming another prompt gets `busy`. | docs/ENGINE-SOCKET.md §2 | S5 |
| R-PE-024 | An `answer` whose `re` is the prompt's `id` is the only way a request moves past a prompt. | docs/ENGINE-SOCKET.md §2; docs/policy-engine/ARCHITECTURE.md (Protocol) | S5 |
| R-PE-025 | A prompt waits at most 10 minutes (`conn::PROMPT_TIMEOUT`, 600 s); then the request ends with code `expired`. | docs/ENGINE-SOCKET.md §3; D107 | S5 |
| R-PE-026 | The prompt deadline is fixed once at `now + 600 s` when the prompt is sent; lines the client sends meanwhile (keep-alives, or one line trickled byte by byte) do not extend it. | D107 (BUG-02); docs/ENGINE-SOCKET.md §3 | S5 |
| R-PE-027 | Lines already buffered are not read past the prompt deadline. | D107 (BUG-02) | S5 |
| R-PE-028 | Each line read from the socket is zeroized after parsing, because it may hold a password. | docs/policy-engine/ARCHITECTURE.md (Process hardening) | S6 |
| R-PE-029 | The daemon sets `PR_SET_DUMPABLE=0` and `RLIMIT_CORE=0` at start. | docs/policy-engine/ARCHITECTURE.md (Process hardening) | S6 |
| R-PE-030 | The systemd unit runs the daemon as `User=policy-engine` with `NoNewPrivileges`, `ProtectSystem=strict`, `ProtectHome`, `PrivateTmp`, `MemoryDenyWriteExecute`, an empty capability set and `LimitCORE=0`. | docs/policy-engine/ARCHITECTURE.md (Process hardening) | S6 |
| R-PE-031 | The systemd unit sets `MemoryMax=1G`, `TasksMax=128` and `LimitNOFILE=256`. | docs/policy-engine/ARCHITECTURE.md (Daemon limits); D90 | S5 |
| R-PE-032 | `ready` carries `version`, `network`, `chain_id`, `rpc`, `networks[]`, `payers`, `password_set`, `pipeline_reads` and `watchdog`. | docs/ENGINE-SOCKET.md §3 | S5 |
| R-PE-033 | `ready.network`, `chain_id` and `rpc` are the active network's; `chain_id` is 0 when Ephemery's provider can't be reached. | docs/ENGINE-SOCKET.md §3 | L9 |
| R-PE-034 | `ready.networks[]` lists every pinned network as `{name, rpc, rpcs[]}`, its providers ordered `startup` (only when the start URL isn't a preset), the built-in presets, then the user's. | docs/ENGINE-SOCKET.md §2 (Networks), §3 | L9 |
| R-PE-035 | `ready.pipeline_reads` says whether reads answer: the stored flag in `dev` mode, always `true` in `setgid` mode. | docs/ENGINE-SOCKET.md §1; D93 | S5 |
| R-PE-036 | `ready.watchdog` reports the watchdog setting. | D90; docs/policy-engine/ARCHITECTURE.md (Admin) | L6 |
| R-PE-037 | `accessMode` lives in `store.json`, is `dev` by default (omitted), and is set only by `policy-engine access-mode dev` or `setgid` run as the engine user; no socket message changes it. | D93; docs/ENGINE-SOCKET.md §1 | S5 |
| R-PE-038 | In `dev` mode `query` messages are `refused` until `admin pipeline_allow`. | docs/ENGINE-SOCKET.md §1, §2 | S5 |
| R-PE-039 | In `setgid` mode `/usr/local/bin/wallet` is `root:pe-clients` mode `2750` with an ACL giving the login `r-x`, and the login is not in `pe-clients`, so only that binary run by that user (and root) can connect. | D93 | S5 |
| R-PE-040 | In `setgid` mode `query` and the read intents answer without `pipeline_allow`. | docs/ENGINE-SOCKET.md §1; D93 | S5 |
| R-PE-041 | In `setgid` mode the approver is still the user's login, because setgid changes the gid only and `SO_PEERCRED` reports the effective uid. | D93 | S5 |
| R-PE-042 | The wallet drops `pe-clients` right after `connect` (`setresgid(real, real, real)`), so files the user names and children it starts run with the user's own groups and nothing it starts inherits the group. | D93 | L10 |
| R-PE-043 | `setup-engine-user.sh` without `--mode` keeps the installed mode (whether `wallet` has the setgid bit). | D93 | S5 |
| R-PE-044 | `setup-engine-user.sh --mode setgid` removes the login from the group, installs the setgid wallet, then opens reads; `--mode dev` closes reads first, then installs a plain wallet and adds the login back. | D93 | S5 |
| R-PE-045 | `status` `settings.pipeline_reads` is true whenever reads answer (true in `setgid` mode whatever the stored flag), and `settings.access_mode` names the mode. | D93; docs/PIPELINE-OUTPUT.md §3.5 | L7 |
| R-PE-046 | `admin pipeline_allow` asks the policy password and sets `pipelineReads` in `store.json`, which stays on until `pipeline_deny` and never expires; `pipeline_deny` asks nothing. | D70; docs/policy-engine/ARCHITECTURE.md (Admin) | S6 |
| R-PE-047 | `submit` carries `request` (one pipeline output) and optional `attachments[]`, each `{filename, content}` with the bytes base64; `tags` is no longer a `submit` field. | docs/ENGINE-SOCKET.md §2; D91 | S5 |
| R-PE-048 | A `submit` that doesn't parse is answered `bad_request`, and only its `done` is kept in `responses` (no `requests` row). | docs/ENGINE-SOCKET.md §2 | L7 |
| R-PE-049 | A request whose `requested_at` is over 600 s old (`STALE_AFTER`) or over 60 s ahead (`FUTURE_SLACK`) of the engine's clock is answered `stale`; nothing runs. | docs/ENGINE-SOCKET.md §2, §3; docs/PIPELINE-OUTPUT.md §2.1 rule 9; D91 | S5 |
| R-PE-050 | The `stale` check runs before anything is recorded: a stale request leaves no `requests` row and no metadata. | D107 (BUG-03); docs/ENGINE-SOCKET.md §2 | S5 |
| R-PE-051 | A read intent (`status`, `history`, `insight`) submitted while pipeline reads are off is `refused` before anything is recorded. | docs/ENGINE-SOCKET.md §2; D107 (BUG-03) | S5 |
| R-PE-052 | A `submit` carrying attachments on any intent but `pay` is refused (`bad_request`) before anything is written. | docs/ENGINE-SOCKET.md §3 (Attachments); D107 (BUG-03) | S6 |
| R-PE-053 | Every other `submit` writes one `requests` row (`run_id`, `requested_at`, `received_at`, `decided_at`, `intent`, `request_sha256`, `approver`, `code`). | docs/ENGINE-SOCKET.md §2; docs/PIPELINE-OUTPUT.md §9; D91 | L7 |
| R-PE-054 | A request's metadata is stored only once the request ends `ok`; a refused, declined, `unsupported` or failed request keeps just its `requests` row. | D107 (BUG-03); docs/PIPELINE-OUTPUT.md §9 | L7 |
| R-PE-055 | `requests.decided_at` is when the user answered the card (`Conn::decided_at`). | D91; docs/policy-engine/ARCHITECTURE.md (Requests) | L7 |
| R-PE-056 | Read intents (`status`, `history`, `insight`) are answered in `done.data` with no card and without taking the lock. | docs/ENGINE-SOCKET.md §2; docs/PIPELINE-OUTPUT.md §3 | S5 |
| R-PE-057 | `rate` is answered `unsupported` whether pipeline reads are on or off. | docs/ENGINE-SOCKET.md §2 | L7 |
| R-PE-058 | A Parsed intent is validated in full, recorded, and answered `done` with `ok: false`, code `unsupported`, a message naming what isn't built, and `data: {"intent": "<intent>"}`; nothing is sent. | docs/PIPELINE-OUTPUT.md §3.4; D91 | S5 |
| R-PE-059 | A Parsed intent that fails validation is `bad_request`, as for any intent. | docs/PIPELINE-OUTPUT.md §3.4 | S5 |
| R-PE-060 | The daemon runs `pay`, `config`, `recurring`, `request`, `wallet` and `network`, answers the reads `status`, `history` and `insight`, and answers `swap`, `mandate`, `deposit`, `tx_control` and `rate` with `unsupported`. | policy-engine/README.md (intro); docs/PIPELINE-OUTPUT.md §3 | S5 |
| R-PE-061 | The `network` intent runs on the daemon's shared context like the admin network ops and is refused as a `sequence` step. | docs/ENGINE-SOCKET.md §2; D92 | L9 |
| R-PE-062 | The `wallet` intent runs on the shared context (it needs no chain); inside a `sequence` it runs on the request's context, so the provider must be up. | docs/ENGINE-SOCKET.md §2; D105 | S6 |
| R-PE-063 | `sequence.steps[]` holds 1 to 8 steps, each `{request, attachments[]}` exactly as a `submit` carries. | docs/ENGINE-SOCKET.md §2; D78 | L5 |
| R-PE-064 | Sequence steps run in order under one lock, so no other request lands between them. | docs/ENGINE-SOCKET.md §2; D78 | L5 |
| R-PE-065 | Each sequence step asks exactly as its own `submit` would (a config `confirm` and policy password, a payment's card and keystore password). | docs/ENGINE-SOCKET.md §2; D78 | L5 |
| R-PE-066 | The first sequence step that doesn't succeed (fails or is declined) ends the request with its code; later steps don't run. | docs/ENGINE-SOCKET.md §2; D78 | L5 |
| R-PE-067 | A `sequence` answers `data.steps[]` with `{ok, code, message, data}` per step that ran. | docs/ENGINE-SOCKET.md §2 | L5 |
| R-PE-068 | Each sequence step is checked against the store as it is when that step starts, so a pay sees the payee the config step just saved and still meets its caps and its card. | D78 | L5 |
| R-PE-069 | `done` `ok` for `pay` carries `data: {"txs": [...]}`, each entry with `payee_address`, `status`, `tx_hash`, `tag`, `tag_source` and `summary`. | docs/ENGINE-SOCKET.md §3 | L7 |
| R-PE-070 | `done` `ok` for `recurring` carries `data: {tx_hash, mandates: [<mandate row>]}`, plus `contract` and `executor` when `method: "batch_payer"`. | docs/ENGINE-SOCKET.md §2, §3; D85; D87 | L4 |
| R-PE-071 | `done` `ok` for `config` and for `tag_remove`, `watchdog`, `batch_mode`, `calibrate`, `password_set`, `pipeline_allow` and `pipeline_deny` carries `data: null`. | docs/ENGINE-SOCKET.md §2, §3 | S5 |
| R-PE-072 | `done` `ok` for `payer_add` and the `wallet` intent carries `data: {name, address}`. | docs/ENGINE-SOCKET.md §2, §3; D105 | S6 |
| R-PE-073 | `done` `ok` for the `network` intent, `network_use`, `rpc_add` and `rpc_use` carries `data: {network, chain_id, rpc}`; `remove_rpc` and `rpc_remove` carry `null`. | docs/ENGINE-SOCKET.md §2, §3 | L9 |
| R-PE-074 | `done` `ok` for `speed_up` and `cancel` carries `data: {tx_hash, first_hash}`. | docs/ENGINE-SOCKET.md §2, §3 | L6 |
| R-PE-075 | Code `declined` means the user said no or cancelled; nothing is changed or sent. | docs/ENGINE-SOCKET.md §3 (done codes) | S5 |
| R-PE-076 | Codes `wrong_password`, `weak_password`, `no_password` and `locked` mean nothing changed and nothing was sent. | docs/ENGINE-SOCKET.md §3 (done codes) | S6 |
| R-PE-077 | Code `policy_denied` is returned when Cedar says no even with the policy password. | docs/ENGINE-SOCKET.md §3 (done codes) | S7 |
| R-PE-078 | Codes `preflight_failed`, `keystore_mismatch` and `signing_failed` mean the request stopped before anything was sent. | docs/ENGINE-SOCKET.md §3 (done codes) | S8 |
| R-PE-079 | Codes `not_sent` and `unknown_outcome` mean some or all payments didn't go through, or may have; `data.txs` says which per payment. | docs/ENGINE-SOCKET.md §3 (done codes) | L6 |
| R-PE-080 | A payment with an unknown outcome stays pending, with its hash recorded, until reconciled; `speed_up` and `cancel` take that hash. | docs/ENGINE-SOCKET.md §3 (done codes) | L6 |
| R-PE-081 | Code `refused` is for a `query` or read intent the engine won't answer: reads off, the SQL sandbox refused it, a history filter it can't read, or an unsaved payee in `status.payees`. | docs/ENGINE-SOCKET.md §3 (done codes) | S6 |
| R-PE-082 | Code `unsupported` covers: a Parsed intent, a non-ETH asset, tags on `recurring`, a Parsed `config` change, and `recent` with `results` (valid, recorded, not built). | docs/ENGINE-SOCKET.md §3 (done codes); D91 | S5 |
| R-PE-083 | Code `unsupported` is also returned for an unsaved ENS name off Sepolia, a payer whose account runs code other than the engine's executors, foreign code at the MandateExecutor address, a contract payee on `batch_payer`, and a multi-payee pay from a wallet whose saved batching method is EIP-7702; these carry `data: null`. | docs/ENGINE-SOCKET.md §3 (done codes) | L5 |
| R-PE-084 | For `unsupported`, `data.intent` names the intent for Parsed intents and fields, and `recent` with `results` carries `{query, results}`. | docs/ENGINE-SOCKET.md §3 (done codes) | S5 |
| R-PE-085 | Code `busy` also covers `recurring_fund`, `recurring_withdraw` and `recurring_rotate` while an executor run is still being mined. | docs/ENGINE-SOCKET.md §3 (done codes) | L4 |
| R-PE-086 | Code `bad_rpc` means the provider reports a chain ID that isn't its network's, or can't be reached; nothing changed. | docs/ENGINE-SOCKET.md §3 (done codes); D92 | S10 |
| R-PE-087 | Every admin op except the network ops and `speed_up` / `cancel` resolves the active network first, so any of them can answer `bad_rpc`. | docs/ENGINE-SOCKET.md §2 | L9 |
| R-PE-088 | Everything that needs the policy password answers `no_password` while none is set. | docs/ENGINE-SOCKET.md §2; D90 | S6 |
| R-PE-089 | The `approve` prompt carries `card` and `wrong_tries`; it is answered with `secret` (the payer's keystore password, which approves and signs), `approve` (the password plus the user's tag changes) or `cancel` (declines). | docs/ENGINE-SOCKET.md §3 (Prompts) | S8 |
| R-PE-090 | An `approve` card is sent for every payment, a recurring setup, each mandate op, `recurring_fund` / `recurring_withdraw` / `recurring_rotate`, `speed_up` / `cancel`, and a BatchPayer deploy (a card with no payments). | docs/ENGINE-SOCKET.md §3 (Prompts); D74 | S8 |
| R-PE-091 | The `password` prompt carries `reason`, `details[]` and `wrong_tries`; it is answered with `secret` (the policy password) or `cancel`. | docs/ENGINE-SOCKET.md §3 (Prompts) | S6 |
| R-PE-092 | The `new_password` prompt is sent for `password_set` after the old password and takes `secret` of 4 or more characters. | docs/ENGINE-SOCKET.md §3 (Prompts); D104 | S6 |
| R-PE-093 | The `keystore_password` prompt carries `wallet` and `wrong_tries`, is used by `payer_add` and the `wallet` intent's `add`, and proves which address the keystore holds. | docs/ENGINE-SOCKET.md §3 (Prompts) | S6 |
| R-PE-094 | The `keystore_file` prompt carries `wallet` and is answered `keystore` (with the Foundry keystore file's JSON, still encrypted, at most 8 KiB) or `cancel`; it is sent only for the `wallet` intent's `add`, after the policy password. | docs/ENGINE-SOCKET.md §3 (Prompts); D105 | S6 |
| R-PE-095 | The `confirm` prompt carries `lines[]` (`text`, `needs_password`) and is answered `yes` or `no` (`cancel` stops a `clear_pending`). | docs/ENGINE-SOCKET.md §3 (Prompts) | S5 |
| R-PE-096 | A `confirm` is used for a `config` request, each stuck payment in `clear_pending`, a `request` create / `mark_paid` / `cancel`, the `network` intent's `use` and `remove_rpc`, and the `wallet` intent. | docs/ENGINE-SOCKET.md §3 (Prompts) | S5 |
| R-PE-097 | The `stuck` prompt carries engine-written `lines[]` (the payments, why it is stuck, what waits behind it, a failed last try) and `choices[]`, and is answered `choice` with `wait`, `speed_up`, `cancel` or `stop`; any other answer stops watching. | docs/ENGINE-SOCKET.md §3 (Prompts); D83 | L6 |
| R-PE-098 | Wrong policy passwords and wrong keystore passwords on an `approve` card are counted per kind (policy, keystore) across requests and restarts, in `tries.json` next to the store (not in `store.json`). | docs/ENGINE-SOCKET.md §3; D90 (BUG-04) | S6 |
| R-PE-099 | The third wrong password in a row ends the request with `locked`, and the engine refuses that password's requests for 30 s, doubling per further wrong guess, up to 15 minutes. | docs/ENGINE-SOCKET.md §3; D90 (BUG-04) | S6 |
| R-PE-100 | A right password resets the wrong-guess counter and back-off for that kind. | docs/ENGINE-SOCKET.md §3; D90 | S6 |
| R-PE-101 | The `locked` message says how long to wait. | docs/ENGINE-SOCKET.md §3 (done codes) | S6 |
| R-PE-102 | The back-off is capped, not a hard lockout: the wait never exceeds 15 minutes and needs no manual reset (about 96 guesses a day). | D90; D104 | S6 |
| R-PE-103 | `keystore_password` (adding a wallet) allows 3 tries per request, ends with `wrong_password`, and is not counted in the cross-request back-off. | docs/ENGINE-SOCKET.md §3; docs/policy-engine/ARCHITECTURE.md (Daemon limits) | S6 |
| R-PE-104 | The policy password must have at least 4 characters (`password::MIN_LEN`), in the CLI's `password set`, the daemon's `new_password` and the wallet; a shorter one is `weak_password`. | D104; docs/ENGINE-SOCKET.md §3 | S6 |
| R-PE-105 | The first policy password is never set over the socket: `password_set` only changes an existing one (the old password first, then `new_password`), and with none set answers `no_password`. | D90 (BUG-12); docs/ENGINE-SOCKET.md §2 | S6 |
| R-PE-106 | The first policy password is set only by `policy-engine password set` as the engine user at a terminal (run by `setup-engine-user.sh` and `demo.sh`). | D90 (BUG-12); docs/policy-engine/ARCHITECTURE.md (Admin) | S6 |
| R-PE-107 | Only a peppered Argon2id hash of the policy password is stored, as `pepper1:<PHC>` in `store.json`; the pepper is 32 random bytes in the `pepper` file (0600) next to the store, used as Argon2id's secret input. | D104; docs/policy-engine/ARCHITECTURE.md (Caps and the policy password) | S6 |
| R-PE-108 | The pepper is created exclusively by the first `password::hash` (written whole under a temporary name and hard-linked into place); `password::verify` never creates one. | D104 | S6 |
| R-PE-109 | A peppered hash whose pepper is missing matches nothing, and a pepper that is missing, the wrong size or unreadable makes `verify` an error, not a wrong guess (it never adds to the back-off). | D104 | S6 |
| R-PE-110 | A bare PHC string (a hash from before D104) still verifies (`Verified::Legacy`); the daemon then sets a peppered hash in memory, saved only with the request's next store save. | D104 | S6 |
| R-PE-111 | The policy password is held in `Zeroizing<String>` and has no flag, environment variable or file-path input. | docs/policy-engine/ARCHITECTURE.md (Caps and the policy password) | S6 |
| R-PE-112 | The cap-override flow can never create a policy password. | docs/policy-engine/ARCHITECTURE.md (Caps and the policy password) | S6 |
| R-PE-113 | Overriding a cap on a payment needs the policy password (`prompt.password`); one password covers every over-cap payment of the request. | docs/ENGINE-SOCKET.md §3 (Prompts); D6; D30 | L2 |
| R-PE-114 | `admin payer_add` asks the policy password first, then the keystore password (`prompt.keystore_password`). | docs/ENGINE-SOCKET.md §2; D90 (BUG-09) | S6 |
| R-PE-115 | `admin batch_mode` (`mode`: `A`, `B`, `B.1` or `B.2`) always needs the policy password, in either direction. | docs/ENGINE-SOCKET.md §2; D81; D47 | L5 |
| R-PE-116 | `admin watchdog` with `on: false` needs the policy password; with `on: true` it needs nothing. | docs/ENGINE-SOCKET.md §2; D90 (BUG-10) | L6 |
| R-PE-117 | `admin rpc_add` and the `network` intent's `add_rpc` ask the policy password before the daemon calls the URL. | docs/ENGINE-SOCKET.md §2; D92 | S10 |
| R-PE-118 | Marking a payment not paid in `clear_pending` needs the policy password, asked once per run. | docs/ENGINE-SOCKET.md §2; D77 | L6 |
| R-PE-119 | `admin speed_up` and `cancel` show an `approve` card (keystore password) and need no policy password. | docs/ENGINE-SOCKET.md §2; D83 | L6 |
| R-PE-120 | `admin mandate_pause`, `mandate_resume`, `mandate_cancel` and `mandate_revoke` each show an `approve` card (keystore password) and need no policy password. | docs/ENGINE-SOCKET.md §2; D85; D90 | L4 |
| R-PE-121 | `admin recurring_fund`, `recurring_withdraw` and `recurring_rotate` each show an `approve` card. | docs/ENGINE-SOCKET.md §2; D87; D88 | L4 |
| R-PE-122 | `admin network_use`, `rpc_use`, `rpc_remove`, `calibrate` and `tag_remove` ask no password. | docs/ENGINE-SOCKET.md §2; docs/policy-engine/ARCHITECTURE.md (Admin) | S6 |
| R-PE-123 | What needs the policy password in full: overriding a cap, adding a payee, raising or removing a cap, removing a capped payee, allowing pipeline reads, changing the password, adding a wallet on the daemon, adding an RPC provider, turning the watchdog off, changing the batching mode, and marking a payment not paid. | docs/policy-engine/ARCHITECTURE.md (Caps and the policy password) | S6 |
| R-PE-124 | What does not need the policy password: adding a first cap, lowering a cap, adding a tag, and adding a wallet on the legacy CLI. | docs/policy-engine/ARCHITECTURE.md (Caps and the policy password) | S6 |
<!--APPEND-->
