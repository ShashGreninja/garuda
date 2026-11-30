# SPEC-RULES: every testable rule the docs state (commit `1933a46f`)

One row per rule. Phase 2B tests each row in its area; Phase 2A surfaces use the rows that fall
in their surface. Rows are taken from the docs as they read at `1933a46f`; where a doc is stale or
contradicts another doc or the code, the row is still here (with the doc it comes from) and the
conflict is listed under "Doc contradictions" at the end.

- **IDs:** `R-PE` engine, daemon, socket, wallet TUI; `R-PL` pipeline (CaMeL, readers, gate,
  interpreter, models, flowtrace); `R-EX` browser extension and `wallet-host`; `R-IX` chain
  indexer, `activity`, chain rows in history; `R-RT` `rate`.
- **R-PE-001..156** keep the IDs of `spec-rules/policy-engine.md`. Rows that file's "Revision"
  table marked stale (and a few more found stale on re-reading) are rewritten from the current
  docs and marked **(rev)**. R-PE-125..156 were starting points and are completed here.
- **Area:** S1..S21 surfaces and L1..L14 logic areas from `FABLE-PROMPT.md` Phase 2A / 2B.
- **Sources:** `ES` = `docs/ENGINE-SOCKET.md`, `PO` = `docs/PIPELINE-OUTPUT.md`, `PS` =
  `docs/PIPELINE-STDIO.md`, `PE-ARCH` / `PE-INAD` / `PE-ISS` = `docs/policy-engine/{ARCHITECTURE,
  INADEQUACIES,ISSUES}.md`, `D<n>` = policy-engine DECISIONS, `ExtD<n>` = its "Extension D<n>",
  `PL-D<n>` = `docs/pipeline/DECISIONS.md`, `PL-ARCH` / `PL-INAD` / `PL-ISS` = the pipeline doc
  set, `new/X` = `docs/pipeline/new/X.md`, `FEAT` = `docs/FEATURES.md`, `EXT-README` =
  `extension/README.md` (note: modified in the working tree, not committed), `EXT-CAMEL` =
  `docs/policy-engine/EXTENSION-CAMEL.md`, `IX-API` = `docs/policy-engine/INDEXER-API.md`,
  `RT` = `extension/RED-TEAM.md`.
- **Decision-number warning:** ES, PO, FEAT and INADEQUACIES cite the PR #50 / swap decisions by
  their pre-merge numbers (rate "D136", retirement "D137", strikes "D138", speed-up limit "D139").
  In DECISIONS.md those are D143, D140, D141 and D142 (D136-D139 there are other decisions). Rows
  below cite the DECISIONS.md heading number, with the doc's own number in brackets where it
  differs. See contradiction C1.

## R-PE: engine, daemon, socket, wallet

| ID | Rule (one sentence, concrete, with numbers) | Source (file § / decision id) | Area |
|---|---|---|---|
| R-PE-001 | The daemon listens on `/run/policy-engine/engine.sock` by default; `policy-engine daemon --socket` changes the path. | ES §1 | S5 |
| R-PE-002 | The socket is mode 0660 with group `pe-clients`, so only processes holding `pe-clients` (and root) can connect. | ES §1; D72 | S5 |
| R-PE-003 | The socket is bound under `umask 0117`, so it is 0660 from the first moment it exists. | PE-ARCH (Process hardening) | S5 |
| R-PE-004 | The engine records the peer's login name from `SO_PEERCRED` (the effective uid at `connect`) as the approver; it cannot tell which program connected. | ES §1; D72; PE-INAD 41 | S5 |
| R-PE-005 | Framing is one JSON object per line, UTF-8, `\n`-terminated, at most 1 MiB per line. | ES §1 | S5 |
| R-PE-006 | A line that is too long or is not a known message gets `done` with code `bad_message` and `re: ""`, and the connection stays open. | ES §1 | S5 |
| R-PE-007 | Unknown fields are refused in every socket message. | ES §1 | S5 |
| R-PE-008 | (rev) `hello.version` must be `2` (version 2 since D135, no `admin` message); any other version is answered `bad_version`, and an `admin` message is not a known message (`bad_message`). | ES §1, §3; D135 | S5 |
| R-PE-009 | At most 32 connections are served at once (`daemon::MAX_CONNECTIONS`); a further one is closed at accept, without a message. | ES §1; D90 | S5 |
| R-PE-010 | Each connection uses one thread and one descriptor, and the thread spawn is fallible (a failed spawn must not take the daemon down). | D90; PE-ARCH (Daemon limits) | S5 |
| R-PE-011 | An `accept` error backs off 100 ms to 1 s and is logged once. | D90 | S5 |
| R-PE-012 | A write to a client that stops reading times out after 10 s (`conn::WRITE_TIMEOUT`) and ends that connection, its request and its hold on the lock. | ES §1; D90 | S5 |
| R-PE-013 | `hello` is optional: other messages are handled without it. | ES §1 | S5 |
| R-PE-014 | `hello` is answered with `ready`, not `done`. | ES §2 | S5 |
| R-PE-015 | A `hello` whose store can't be loaded gets `done` code `engine_error` instead of `ready`. | ES §3 (done codes) | S5 |
| R-PE-016 | Every client message has an `id` of 1 to 64 characters from `A-Z a-z 0-9 _ . : -`; any other id is `bad_message` (the id is echoed and logged). | ES §1; D90 | S5 |
| R-PE-017 | A client message `id` is unique per connection. | ES §1 | S5 |
| R-PE-018 | Every engine message about a request carries `re: <id>` of that request. | ES §1 | S5 |
| R-PE-019 | A request ends with exactly one `done`. | ES §1 | S5 |
| R-PE-020 | (rev) `submit` (except read intents) and `sequence` take one process-wide busy lock, so state changes run one at a time; `settings`, `preferences`, `tx_control`, `network` and `wallet` run on the shared context but still take the lock. | PE-ARCH (Concurrency); D135 | S5 |
| R-PE-021 | `query` takes no lock (and reads `store.json` without the store lock), so a second client can read while the first waits at a card. | PE-ARCH (Concurrency, Pipeline queries); D70 | S5 |
| R-PE-022 | While a prompt is open, other requests on the same connection get `busy`. | ES §3 | S5 |
| R-PE-023 | While a prompt is open, an `answer` naming another prompt gets `busy`. | ES §2 | S5 |
| R-PE-024 | An `answer` whose `re` is the prompt's `id` is the only way a request moves past a prompt. | ES §2; PE-ARCH (Protocol) | S5 |
| R-PE-025 | A prompt waits at most 10 minutes (`conn::PROMPT_TIMEOUT`, 600 s); then the request ends with code `expired`. | ES §3; D107 | S5 |
| R-PE-026 | The prompt deadline is fixed once at `now + 600 s` when the prompt is sent; lines the client sends meanwhile (keep-alives, or one line trickled byte by byte) do not extend it. | D107 (BUG-02); ES §3 | S5 |
| R-PE-027 | Lines already buffered are not read past the prompt deadline. | D107 (BUG-02) | S5 |
| R-PE-028 | Each line read from the socket is zeroized after parsing, because it may hold a password. | PE-ARCH (Process hardening) | S6 |
| R-PE-029 | The daemon sets `PR_SET_DUMPABLE=0` and `RLIMIT_CORE=0` at start. | PE-ARCH (Process hardening) | S6 |
| R-PE-030 | The systemd unit runs the daemon as `User=policy-engine` with `NoNewPrivileges`, `ProtectSystem=strict`, `ProtectHome`, `PrivateTmp`, `MemoryDenyWriteExecute`, an empty capability set and `LimitCORE=0`. | PE-ARCH (Process hardening) | S6 |
| R-PE-031 | The systemd unit sets `MemoryMax=1G`, `TasksMax=128` and `LimitNOFILE=256`. | PE-ARCH (Daemon limits); D90 | S5 |
| R-PE-032 | (rev) `ready` carries `version: 2`, `network`, `chain_id`, `rpc`, `networks[]`, `payers`, `password_set`, `pipeline_reads`, `watchdog`, plus `flagged` (absent when false) and `cancel_due[]` (absent when empty). | ES §3; D140, D141 [ES: D137, D138] | S5 |
| R-PE-033 | `ready.network`, `chain_id` and `rpc` are the active network's; `chain_id` is 0 when Ephemery's provider can't be reached. | ES §3 | L9 |
| R-PE-034 | `ready.networks[]` lists every pinned network as `{name, rpc, rpcs[]}`, its providers ordered `startup` (only when the start URL isn't a preset), the built-in presets, then the user's. | ES §2 (Networks), §3 | L9 |
| R-PE-035 | `ready.pipeline_reads` says whether reads answer: the stored flag in `dev` mode, always `true` in `setgid` mode. | ES §1; D93 | S5 |
| R-PE-036 | (rev) `ready.watchdog` reports the `preferences` `watchdog` setting. | PE-ARCH (Changing settings, preferences); D90, D127 | L6 |
| R-PE-037 | `accessMode` lives in `store.json`, is `dev` by default (omitted), and is set only by `policy-engine access-mode dev` or `setgid` run as the engine user; no socket message changes it. | D93; ES §1 | S5 |
| R-PE-038 | (rev) In `dev` mode `query` messages (and the read intents but `rate`) are `refused` until a `settings` `allow_reads` request succeeds. | ES §1, §2; PO 3.7 | S5 |
| R-PE-039 | In `setgid` mode `/usr/local/bin/wallet` is `root:pe-clients` mode `2750` with an ACL giving the login `r-x`, and the login is not in `pe-clients`, so only that binary run by that user (and root) can connect. | D93 | S5 |
| R-PE-040 | (rev) In `setgid` mode `query` and the read intents answer without `settings` `allow_reads`. | ES §1; D93 | S5 |
| R-PE-041 | In `setgid` mode the approver is still the user's login, because setgid changes the gid only and `SO_PEERCRED` reports the effective uid. | D93 | S5 |
| R-PE-042 | The wallet drops `pe-clients` right after `connect` (`setresgid(real, real, real)`), so files the user names and children it starts run with the user's own groups and nothing it starts inherits the group. | D93 | L10 |
| R-PE-043 | `setup-engine-user.sh` without `--mode` keeps the installed mode (whether `wallet` has the setgid bit). | D93 | S5 |
| R-PE-044 | `setup-engine-user.sh --mode setgid` removes the login from the group, installs the setgid wallet, then opens reads; `--mode dev` closes reads first, then installs a plain wallet and adds the login back. | D93 | S5 |
| R-PE-045 | `status` `settings.pipeline_reads` is true whenever reads answer (true in `setgid` mode whatever the stored flag), and `settings.access_mode` names the mode. | D93; PO 3.5 | L7 |
| R-PE-046 | (rev) `settings` `allow_reads` asks the policy password (reason names the change) and sets `pipelineReads` in `store.json`, which never expires; already on: `ok`, nothing asked; `deny_reads` shows a `confirm` and asks no password. | PO 3.7; PE-ARCH (Changing settings); D70 | S6 |
| R-PE-047 | `submit` carries `request` (one pipeline output) and optional `attachments[]`, each `{filename, content}` with the bytes base64; `tags` is no longer a `submit` field. | ES §2; D91 | S5 |
| R-PE-048 | A `submit` that doesn't parse is answered `bad_request`, and only its `done` is kept in `responses` (no `requests` row). | ES §2 | L7 |
| R-PE-049 | A request whose `requested_at` is over 600 s old (`STALE_AFTER`) or over 60 s ahead (`FUTURE_SLACK`) of the engine's clock is answered `stale`; nothing runs. | ES §2, §3; PO 2.1 rule 9; D91 | S5 |
| R-PE-050 | The `stale` check runs before anything is recorded: a stale request leaves no `requests` row and no metadata. | D107 (BUG-03); ES §2 | S5 |
| R-PE-051 | (rev) A read intent (`status`, `history`, `insight`, `activity`) submitted while pipeline reads are off is `refused` before anything is recorded; `rate` is answered whether reads are on or off. | ES §2; D107 (BUG-03); D143 | S5 |
| R-PE-052 | A `submit` carrying attachments on any intent but `pay` is refused (`bad_request`) before anything is written. | ES §3 (Attachments); D107 (BUG-03) | S6 |
| R-PE-053 | Every other `submit` writes one `requests` row (`run_id`, `requested_at`, `received_at`, `decided_at`, `intent`, `request_sha256`, `approver`, `code`). | ES §2; PO §9; D91 | L7 |
| R-PE-054 | A request's metadata is stored only once the request ends `ok`; a refused, declined, `unsupported` or failed request keeps just its `requests` row. | D107 (BUG-03); PO §9 | L7 |
| R-PE-055 | `requests.decided_at` is when the user answered the card (`Conn::decided_at`). | D91; PE-ARCH (Requests) | L7 |
| R-PE-056 | (rev) Read intents (`status`, `history`, `insight`, `activity`, `rate`) are answered in `done.data` with no card and without taking the lock. | ES §2; PO §3 (Reads) | S5 |
| R-PE-057 | (rev) `rate` is Live: answered whether reads are on or off, from Uniswap V3 QuoterV2 on Sepolia through `cast call`; USDT, unpinned assets and other networks are `unsupported` (details: R-RT rows). | ES §2, §3; PO 3.5; D143 [ES: D136] | L14 |
| R-PE-058 | A Parsed intent is validated in full, recorded, and answered `done` with `ok: false`, code `unsupported`, a message naming what isn't built, and `data: {"intent": "<intent>"}`; nothing is sent. | PO 3.4; D91 | S5 |
| R-PE-059 | A Parsed intent that fails validation is `bad_request`, as for any intent. | PO 3.4 | S5 |
| R-PE-060 | (rev) The daemon runs `pay`, `directory`, `recurring`, `request`, `wallet`, `network`, `settings`, `preferences`, `mandate`, `deposit` and `tx_control`; answers the reads `status`, `history`, `insight`, `activity` and `rate`; and answers `swap` (and the Parsed `directory` changes) `unsupported`. | ES §2; PO §3 | S5 |
| R-PE-061 | (rev) `network` runs on the daemon's shared context and is refused as a `sequence` step (`bad_request`), and so is a `settings` step ("send it on its own"). | ES §2; PO 3.7; D92, D135 | L9 |
| R-PE-062 | The `wallet` intent runs on the shared context (it needs no chain); inside a `sequence` it runs on the request's context, so the provider must be up. | ES §2; D105 | S6 |
| R-PE-063 | `sequence.steps[]` holds 1 to 8 steps, each `{request, attachments[]}` exactly as a `submit` carries. | ES §2; D78 | L5 |
| R-PE-064 | Sequence steps run in order under one lock, so no other request lands between them. | ES §2; D78 | L5 |
| R-PE-065 | (rev) Each sequence step asks exactly as its own `submit` would (a `directory` `confirm` and policy password, a `preferences` confirm, a payment's `mode` prompt and card and keystore password). | ES §2; D78 | L5 |
| R-PE-066 | The first sequence step that doesn't succeed (fails or is declined) ends the request with its code; later steps don't run. | ES §2; D78 | L5 |
| R-PE-067 | A `sequence` answers `data.steps[]` with `{ok, code, message, data}` per step that ran. | ES §2 | L5 |
| R-PE-068 | (rev) Each sequence step is checked against the store as it is when that step starts, so a `pay` sees the payee the `directory` step just saved and still meets its caps and its card. | D78 | L5 |
| R-PE-069 | `done` `ok` for `pay` carries `data: {"txs": [...]}`, each entry with `payee_address`, `status`, `tx_hash`, `tag`, `tag_source` and `summary`. | ES §3 | L7 |
| R-PE-070 | `done` `ok` for `recurring` carries `data: {tx_hash, mandates: [<mandate row>]}`, plus `contract` and `executor` when `method: "batch_payer"`. | ES §2, §3; D85; D87 | L4 |
| R-PE-071 | (rev) `done` `ok` carries `data: null` for `directory`, `settings`, `preferences`, `network` `remove_rpc` and `network` `calibrate`. | ES §3 (`ok`) | S5 |
| R-PE-072 | (rev) Only the `wallet` intent adds a wallet (the `admin payer_add` op is gone); its `done` `ok` carries `data: {name, address}`. | ES §2, §3; D105, D135 | S6 |
| R-PE-073 | (rev) The `network` intent has `use` (with or without `rpc`; a provider can't be chosen without switching to it), `add_rpc`, `remove_rpc` and `calibrate`; `done` `ok` `data` is `{network, chain_id, rpc}` for `use` and `add_rpc`. | ES §2, §3; D135 | L9 |
| R-PE-074 | (rev) `tx_control` `speed_up` / `cancel` (`target` a `0x` hash of 64 hex or `"stuck"`) answer `done` `ok` with `data: {tx_hash, first_hash}`. | ES §3; PO 3.8 | L6 |
| R-PE-075 | Code `declined` means the user said no or cancelled; nothing is changed or sent. | ES §3 (done codes) | S5 |
| R-PE-076 | Codes `wrong_password`, `weak_password`, `no_password` and `locked` mean nothing changed and nothing was sent. | ES §3 (done codes) | S6 |
| R-PE-077 | Code `policy_denied` is returned when Cedar says no even with the policy password. | ES §3 (done codes) | S7 |
| R-PE-078 | Codes `preflight_failed`, `keystore_mismatch` and `signing_failed` mean the request stopped before anything was sent. | ES §3 (done codes) | S8 |
| R-PE-079 | Codes `not_sent` and `unknown_outcome` mean some or all payments didn't go through, or may have; `data.txs` says which per payment (`status` `cancelled`: a cancel was mined at its nonce). | ES §3 (done codes); D83 | L6 |
| R-PE-080 | A payment with an unknown outcome stays pending, with its hash recorded, until reconciled; `speed_up` and `cancel` take that hash. | ES §3 (done codes) | L6 |
| R-PE-081 | Code `refused` is for a `query` or read intent the engine won't answer: reads off, the SQL sandbox refused it, a history filter it can't read, or an unsaved payee in `status.payees`. | ES §3 (done codes) | S6 |
| R-PE-082 | (rev) Code `unsupported` covers: a Parsed intent, `activity` off Ephemery, a non-ETH asset, tags on `recurring`, a Parsed `directory` change, `recent` with `results`, and `rate` for USDT, an unpinned asset or a network other than Sepolia. | ES §3 (done codes); D91, D143, D145 | S5 |
| R-PE-083 | Code `unsupported` is also returned for an unsaved ENS name off Sepolia, a payer whose account runs code other than the engine's executors, foreign code at the MandateExecutor address, a contract payee on `batch_payer`, and a multi-payee pay from a wallet whose saved batching method is EIP-7702; these carry `data: null`. | ES §3 (done codes) | L5 |
| R-PE-084 | For `unsupported`, `data.intent` names the intent for Parsed intents and fields, `recent` with `results` carries `{query, results}`, and the rest carry `data: null`. | ES §3 (done codes) | S5 |
| R-PE-085 | (rev) Code `busy` also covers a `deposit` request (`fund`, `withdraw`, `rotate`) while an executor run is still being mined. | ES §3 (done codes); PO 3.8 | L4 |
| R-PE-086 | Code `bad_rpc` means the provider reports a chain ID that isn't its network's, or can't be reached; nothing changed; a request on Ephemery gets it when the active provider is down. | ES §3 (done codes); D92 | S10 |
| R-PE-087 | (rev) Requests resolve the active network once at their start (`Ctx::request()`); `settings`, `preferences`, `tx_control`, `network` and `wallet` run on the shared context, "so a provider that is down doesn't block them"; which intents can answer `bad_rpc` must be re-derived from code (no doc lists them now). | PE-ARCH (How RPC works, Per request); D135 | L9 |
| R-PE-088 | Everything that needs the policy password answers `no_password` while none is set. | ES §2, §3; D90 | S6 |
| R-PE-089 | (rev) The `approve` prompt carries `card` and `wrong_tries`; it is answered `secret` (the payer's keystore password, approving and signing), `approve` (the password, the user's tag changes and, on a card with `speed`, the picked speed `economy`/`normal`/`express`) or `cancel`. | ES §3 (Prompts); D139 | S8 |
| R-PE-090 | (rev) An `approve` card is sent for every payment, a recurring setup, a `mandate` request, a `deposit` request, `tx_control` `speed_up` / `cancel`, and a BatchPayer deploy (a card with no payments). | ES §3 (Prompts); D74, D135 | S8 |
| R-PE-091 | (rev) The `password` prompt carries `reason`, `details[]`, `wrong_tries` and an optional `summary` card (for an over-cap `pay` and for paying a retiring payee; absent otherwise and for recurring); it is answered `secret` (the policy password) or `cancel`. | ES §3 (Prompts); D117 | S6 |
| R-PE-092 | (rev) `settings` `change_password` asks the current password (`password`), then `new_password`, whose `secret` must be 4 or more characters; with none set it answers `no_password`. | ES §3 (Prompts); PO 3.7; D104 | S6 |
| R-PE-093 | (rev) The `keystore_password` prompt carries `wallet` and `wrong_tries`, is used only by the `wallet` intent's `add`, and proves which address the keystore holds. | ES §3 (Prompts); D135 | S6 |
| R-PE-094 | The `keystore_file` prompt carries `wallet` and is answered `keystore` (the Foundry keystore file's JSON, still encrypted, at most 8 KiB) or `cancel`; it is sent only for the `wallet` intent's `add`, after the policy password, and the file never comes from the request. | ES §3 (Prompts); D105 | S6 |
| R-PE-095 | The `confirm` prompt carries `lines[]` (`text`, `needs_password`) and is answered `yes` or `no` (`cancel` stops a `clear_pending`). | ES §3 (Prompts) | S5 |
| R-PE-096 | (rev) A `confirm` is used for a `directory` request, a `preferences` request, `settings` `deny_reads`, each stuck payment in `clear_pending`, a `request` create / `mark_paid` / `cancel`, the `network` intent's `use` and `remove_rpc`, and the `wallet` intent. | ES §3 (Prompts) | S5 |
| R-PE-097 | (rev) The `stuck` prompt carries engine-written `lines[]` and `choices[]`, and is answered `choice` with `wait`, `speed_up`, `cancel` or `stop` (`remember` ignored); any other answer stops watching. | ES §3 (Prompts); D83 | L6 |
| R-PE-098 | Wrong policy passwords and wrong keystore passwords on an `approve` card are counted per kind (policy, keystore) across requests and restarts, in `tries.json` next to the store (not in `store.json`). | ES §3; D90 (BUG-04) | S6 |
| R-PE-099 | The third wrong password in a row ends the request with `locked`, and the engine refuses that password's requests for 30 s, doubling per further wrong guess, up to 15 minutes. | ES §3; D90 (BUG-04) | S6 |
| R-PE-100 | A right password resets the wrong-guess counter and back-off for that kind. | ES §3; D90 | S6 |
| R-PE-101 | The `locked` message says how long to wait. | ES §3 (done codes) | S6 |
| R-PE-102 | The back-off is capped, not a hard lockout: the wait never exceeds 15 minutes and needs no manual reset (about 96 guesses a day). | D90; D104; PE-INAD 61 | S6 |
| R-PE-103 | (rev) `keystore_password` (adding a wallet with the `wallet` intent) allows 3 tries per request, ends with `wrong_password`, and is not counted in the cross-request back-off. | ES §2, §3; PE-ARCH (Daemon limits) | S6 |
| R-PE-104 | The policy password must have at least 4 characters (`password::MIN_LEN` = `engine_proto::MIN_POLICY_PASSWORD`), in `password set`, the daemon's `new_password` and the wallet; a shorter one is `weak_password`. | D104; ES §3 | S6 |
| R-PE-105 | (rev) The first policy password is never set over the socket: `settings` `change_password` only changes an existing one (current password first, then `new_password`), and with none set answers `no_password`. | D90 (BUG-12); ES §3; PO 3.7 | S6 |
| R-PE-106 | (rev) The engine CLI keeps only `daemon`, `password set` and `access-mode` (D131); `policy-engine password set` as the engine user at a terminal (run by `setup-engine-user.sh` and `demo.sh`) is the only way to set the first password. | D131; D90 (BUG-12); PE-ARCH (Flow, Changing settings) | S6 |
| R-PE-107 | Only a peppered Argon2id hash of the policy password is stored, as `pepper1:<PHC>` in `store.json`; the pepper is 32 random bytes in the `pepper` file (0600) next to the store, used as Argon2id's secret input. | D104; PE-ARCH (Caps and the policy password) | S6 |
| R-PE-108 | The pepper is created exclusively by the first `password::hash` (written whole under a temporary name and hard-linked into place); `password::verify` never creates one. | D104 | S6 |
| R-PE-109 | A peppered hash whose pepper is missing matches nothing, and a pepper that is missing, the wrong size or unreadable makes `verify` an error, not a wrong guess (it never adds to the back-off). | D104 | S6 |
| R-PE-110 | A bare PHC string (a hash from before D104) still verifies (`Verified::Legacy`); the daemon then sets a peppered hash in memory, saved only with the request's next store save. | D104 | S6 |
| R-PE-111 | The policy password is held in `Zeroizing<String>` and has no flag, environment variable or file-path input. | PE-ARCH (Caps and the policy password) | S6 |
| R-PE-112 | The cap-override flow can never create a policy password. | PE-ARCH (Caps and the policy password) | S6 |
| R-PE-113 | (rev) Overriding a cap on a `pay` needs the policy password (`password` prompt, asked after preflight, before any batch deploy, with `summary` = the payments' card with the preflight fee and the over-cap ones marked); one password covers every over-cap payment of the request; a recurring override has no `summary`. | ES §3 (Prompts); D117; PE-INAD 69 | L2 |
| R-PE-114 | (rev) Adding a wallet (`wallet` `add`) asks a `confirm`, then the policy password, then `keystore_file`, then `keystore_password`; `declined` for a no or for any answer to `keystore_file` other than `keystore`. | ES §2; D105, D135 | S6 |
| R-PE-115 | (rev) `preferences` `batch_mode` (`A`, `B`, `B.1`, `B.2`, `ask`) and `recurring_method` (`7702`, `batch_payer`, `ask`) need the policy password for any value; a `mode` prompt pick with `remember: true` saves the default, asking the policy password unless it is already the default. | PO 3.7; ES §3 (mode); D123, D135 | L5 |
| R-PE-116 | (rev) `preferences` `watchdog: false` needs the policy password, `watchdog: true` needs none; off still reports stuck payments (`unknown_outcome` says why, `pending` marks `stuck`, the next card says it queues). | PO 3.7; D142 [PO: D139] | L6 |
| R-PE-117 | (rev) `network` `add_rpc` asks the policy password (no confirm) before the daemon calls the URL, then checks its chain ID. | ES §2; PO §3 (network); D92 | S10 |
| R-PE-118 | (rev) `tx_control` `clear_pending`: marking a payment not paid needs the policy password, asked once per run. | ES §2; PO 3.8; D77 | L6 |
| R-PE-119 | (rev) `tx_control` `speed_up` and `cancel` show an `approve` card (keystore password) and need no policy password; a speed-up over `speedup_limit` is `over_limit` before any card; a cancel is never capped. | ES §3; PO 3.8; D142 [ES: D139] | L6 |
| R-PE-120 | (rev) The `mandate` intent (`pause`, `resume` with optional `pay_missed`, `cancel`, `revoke`) resolves references by `#<id>`, payee name, address or ENS; several matches open a `mode` pick (`#<id>` each, and `all`); one `approve` card, no policy password; `data` `{tx_hashes, mandates}`. | PO 3.8; ES §3; D135 | L4 |
| R-PE-121 | (rev) The `deposit` intent's `fund`, `withdraw` and `rotate` each show one `approve` card; `data` `{contract, executor}`. | PO 3.8; ES §3; D87, D88, D135 | L4 |
| R-PE-122 | (rev) No policy password: `network` `use` and `remove_rpc` (a confirm), `network` `calibrate` (no prompt at all), `directory` `tag_add` / `tag_link` / `tag_unlink` / `tag_remove`, `settings` `deny_reads` (a confirm), `preferences` `watchdog: true` or a lower `speedup_limit` (a confirm), a one-off `mode` pick. | ES §3; PO 3.2, 3.7, §3 (network); D123 | S6 |
| R-PE-123 | (rev) The policy password is needed for: overriding a cap; `payee_add`; raising or removing a cap; removing a capped payee; `settings` `allow_reads`, `change_password` (current) and `unflag`; adding a wallet; `network` `add_rpc`; `preferences` `batch_mode` / `recurring_method` (any value), `watchdog: false`, a higher `speedup_limit`; `remember` on a `mode` prompt (unless already the default); marking a payment not paid; paying a retiring payee by name. | ES §3 (Prompts); PO 3.2, 3.7; D123, D140, D141 | S6 |
| R-PE-124 | (rev) Never asked the policy password: adding a first cap, lowering a cap, adding/linking/unlinking/hiding a tag, removing an uncapped payee (confirm only). | PE-ARCH (What doesn't); PO 3.2 | S6 |
| R-PE-125 | `strike` (`why` cut to 200 characters, control characters dropped) is not a request: never recorded in `requests`, no prompt, no lock, no password; three within 10 minutes (`WINDOW` 600 s, `FLAG_AT` 3) flag the session for 24 hours (`FLAG_SECS`); `data` `{flagged}` is true only for the strike that set the flag. | ES §2; D141 [ES: D138] | S20 |
| R-PE-126 | `settings` `unflag` clears the flag (and the strike list) early behind the policy password, whose `reason` names the change; not flagged: `ok`, nothing asked. | PO 3.7; D141 | S20 |
| R-PE-127 | A `settings` request must be alone: a `settings` step in a `sequence` is `bad_request` naming the change ("send it on its own"); the pipeline's gate refuses such a plan first. | PO 3.7, §3 (Several requests); D135 | L5 |
| R-PE-128 | `preferences` shows one `confirm` with a line per real change (`batching mode: B → B.1`, `needs_password` set per the table), then the policy password once if any line needs it; a field equal to what is saved is left out and needs nothing; all equal: `ok`, nothing asked; may be a `sequence` step or one of several requests. | PO 3.7 | L10 |
| R-PE-129 | `speedup_limit` `economy` / `normal` (default, absent from `store.json`) / `express` = a speed-up's new max fee at most 2x / 4x / 8x the first send's max fee; raising needs the policy password, lowering a confirm only; past it the speed-up is `over_limit` with nothing signed, also for `speed_up` on a `stuck` prompt. | PO 3.7; ES §3 (`over_limit`); D142 | L6 |
| R-PE-130 | `query pending` marks a row `stuck: true` once it has been pending 180 s (`watch::STUCK_AGE_SECS`), watchdog on or off; a collected recurring cycle is never pending. | ES §2 (pending); D142 | L6 |
| R-PE-131 | The `mode` prompt comes before the card for a multi-payee `pay` (`A`, `B`, `B.1`, `B.2`, each with an `estimate`) and a `recurring` (`7702`, `batch_payer`, no estimate); the saved default is marked (`saved`), none assumed when unset; `remember: true` saves the pick, with the policy password unless already the default. | ES §3 (mode); D123, D133 | L5 |
| R-PE-132 | Payees are retired, never deleted: a retired name is `unknown_payee` saying when it was retired and that an address still works; a payment to a retired payee's old address is flagged on the card ("was \"<name>\"'s address, retired on …"), with the active payee's current address when one has the name; retired names and addresses don't count for `duplicate_payee`. | D140; ES §3 [D137] | L3 |
| R-PE-133 | Removing a payee that a live mandate (active or paused, payments left, on the active network) still pays makes it retiring: with ≤ 4 payments left (`RETIRE_WAIT_CYCLES`) the mandate finishes first; with more it pays once more, then the payee is retired and the mandate goes into `cancelDue` / `ready.cancel_due`; a retiring payee can't get a new mandate (`payee_retiring`); paying it by name asks the policy password (reason `a payee is retiring`). | D140; ES §3 | L3 |
| R-PE-134 | `duplicate_payee` (a `payee_add` naming an address or a name already saved and not removed earlier in the same request; name and address looked up separately) is refused before the confirm and carries the saved payee's `name` and `address`. | ES §3; D118 | L3 |
| R-PE-135 | `activity` answers only on Ephemery (checked before the indexer is contacted, else `unsupported` with `data: {"intent": "activity"}`); `indexer_unavailable` when the indexer is unreachable, refuses the token, or reports another chain ID. | ES §3; PO 3.9; D145, D154 | L7 |
| R-PE-136 | On Ephemery with the token set and reads allowed, `query log`, `query sql`, `history` and `insight` first store new transfers from the indexer, unless every wallet synced in the last 30 s; a failure is logged and the read answers from what is stored. | ES §3 (Chain transfers); D147 | L7 |
| R-PE-137 | Chain rows carry `source: "chain"`, `direction` (`in`, `out`, `self`), `wallet`, `counterpartyName`, `counterpartyAddress`, `txId` `chain:<hash>` and a summary ending "Seen on chain by the indexer."; engine rows carry `source: "engine"`; chain rows are left out under `tags` or a `status` other than `confirmed`/`reverted`; the EIP-7708 copy is stored once, as ETH. | ES §3 (Chain transfers); D147, D148, D150 | L7 |
| R-PE-138 | `query log` / `history` `direction`: `in` (received; chain rows only), `out` (the engine's payments and chain rows sent), `all` or absent; anything else is `refused`. | ES §3 (Chain transfers); PO §3 (history); D148 | L7 |
| R-PE-139 | Chain transfers are never used to send, settle or count caps, close no request, and a sync writes only `chain_transfers` and its `meta` keys, never `transactions`, caps, pending payments or requests. | PE-INAD 77; D147 | L2 |
| R-PE-140 | `query sql` and `insight` refuse an aggregate with no `GROUP BY` under `ORDER BY ... LIMIT n` and a time column (`at`, `*_at`, `block_time`) compared with `datetime()`, `date()`, a date string or `strftime('%s', ...)`; not a `LIMIT` with no `ORDER BY`, nor scalar `min(a,b)` / `max(a,b)`; the `refused` message names the mistake and, when the shape allows, the rewrite; the checks are `engine_proto::sql`, shared with the wallet. | ES §3 (SQL refusals); D148, D151 | L7 |
| R-PE-141 | `query log` `limit` 0 = 20, at most 1000 (`MAX_LOG_ROWS`); `format` `rows` (default) / `csv` / `json`; CSV is RFC 4180 with tags joined by `\|` and a leading `'` on a field starting `=`, `+`, `-` or `@` (also tab and CR, D132); every answer fits one line, dropping rows from the oldest end, and an export sets `truncated` when rows were dropped or more match than `limit`. | ES §2 (log); D132 | L7 |
| R-PE-142 | The wallet saves an export as a new file `~/wallet-exports/history-<UTC date>-<time>.<csv\|json>`: folder `0700`, file `0600`, `create_new` with `O_NOFOLLOW` (nothing overwritten, no symlink followed); it is a typed command only, so no model or document can make the wallet write a file. | FEAT (Reads); D132 | S12 |
| R-PE-143 | `rate`: ETH and USDC on Sepolia only, an effective rate (fee and price impact included), a 15 s cache for reads; default amount 0.01 ETH / 10 USDC (full rules: R-RT). | FEAT (Rates); PO 3.5; D143 | L14 |
| R-PE-144 | Executor re-sends of a deposit-paid run: +25% (or today's fee if higher) every 30 / 10 / 5 minutes for Economy / Normal / Express, up to 2x / 4x / 8x the first send's max fee, and the re-send's max fee × gas never above 0.5% of the ETH the run pays (`VALUE_CAP_BPS = 50`) but never below the first send's own fee; at the ceiling the run waits, not re-signed; pending ≥ 30 minutes is a warning in `query mandates`. | D139; PE-INAD 53 | L4 |
| R-PE-145 | The wallet's `{"intent":"preference"}` reply only stages a change in the Preferences card (applied with Enter); `name` is one of `default_wallet`, `batch_mode`, `recurring_method`, `watchdog`, `reads`, `planner_provider`, `extractor_provider`, `planner_model`, `extractor_model`; `value` ≤ 64 characters, no `://`, no control characters; never inside `steps`/`plan`; never sent to the engine. | PS §4 (reply); D129, D130, D136 | S3 |
| R-PE-146 | A `{"blocked": "<why>"}` reply refuses the request, shows a security warning with the reason cut to 200 characters, and counts one strike (sent to the engine as a `strike` message). | PS §4; D118, D141 | S20 |
| R-PE-147 | Text not starting with `/` always goes to the pipeline child (after the prompt guard), never to the parser, whatever its first word; `/` text runs only the forms `/help` lists, and any other `/` form answers "That command isn't available. Use /help for all the available commands." and is not sent to the pipeline either. | D137, D138; PE-ARCH (Routing) | L10 |
| R-PE-148 | If the pipeline child dies, the wallet says so and restarts it on the next message; the message it was working on is not re-run (by the child or the parser). | PS §1; D137 | L10 |
| R-PE-149 | `wallet-host` never forwards `submit`, `sequence` or `admin` from the browser; menu `action`s become fixed-template intents built from validated fields (details: R-EX). | EXT-README; ExtD150; PE-INAD Ext 74 (Narrowed) | S17 |
| R-PE-150 | `wallet-host` relays a `prompt` to the browser only when its `re` is the host's open request (`prompt_allowed`), and accepts an `answer` only for a prompt in its open set. | RT finding 1 (mitigation 3, Status) | S17 |
| R-PE-151 | `wallet-host` drops `pe-clients` before writing its first log line; its log is `$XDG_STATE_HOME/ef-wallet/wallet-host.log` (else `~/.local/state/ef-wallet/`), dir 0700, file 0600 (also enforced on an older file), opened `O_NOFOLLOW`, one line per message with its type only. | RT finding 2 (Status) | S12 |
| R-PE-152 | Extension attachments: at most 8 files, 600 KB in all, sent only on the `pay` the assistant makes; other requests go without them and the user is told; dropped when the turn ends. | FEAT; ExtD151 | L13 |
| R-PE-153 | Only the engine's `done` (and its card) says a request succeeded; the extension sends no model text before a request and shows fixed sentences for what the wallet can't do. | ExtD158 | L13 |
| R-PE-154 | `FLOWTRACE=1` works only in dev mode (the setgid wallet ignores it and never passes it); a line carrying a `secret` is never parsed or written; secret-looking keys are masked and base64 cut; trace files are 0600 in a 0700 dir under `$XDG_STATE_HOME/ethereum-wallet/flowtrace/`. | new/FLOWTRACE; PL-D61, PL-D63 | S12 |
| R-PE-155 | The web reader connects each hop to the validated public address (hostname kept for TLS and Host) and refuses a response declaring a non-identity content encoding before reading the body. | PL-D73; new/WEB (Fetch rules) | S4 |
| R-PE-156 | Model API keys live in `~/.config/wallet/<provider>.key` (`0600`) or the provider's env var (`GROQ_API_KEY`, `OPENAI_API_KEY`, `OPENROUTER_API_KEY`, `CUSTOM_API_KEY`), which wins; picking a remote provider in the Preferences card is the consent; the status line shows a remote role in red. | PS §5; ES §4; D136; PE-ARCH (Model settings) | S21 |
| R-PE-157 | The pipeline can't send a `strike`: it only emits intents, and `strike` is a socket message only the client sends. | ES §2 (strike); D141; PL-D66 | S20 |
| R-PE-158 | `ready.cancel_due[]` lists, as `{payer, id, payee}`, mandates of retired payees on this network still to be cancelled; the client offers each one's cancel card; a due cancel is dropped once the mandate is no longer live (`settle_retiring`). | ES §3; D140 | L3 |
| R-PE-159 | `ready.flagged` is present (true) only while a flag set by three strikes in ten minutes is less than 24 hours old; a restarted wallet shows the flag again and follows `ready.flagged` both ways. | ES §3; D141 | S20 |
| R-PE-160 | The flag allows nothing and blocks nothing the engine would accept; a strike needs no password because it can only add warnings (a client can flag, never unflag). | D141 (Safety); PE-INAD 70 | S20 |
| R-PE-161 | `query.what` is one of `sql` (+`sql`), `schema`, `caps`, `directory`, `log`, `tx` (+`hash`), `tags`, `pending`, `mandates`, `context`, `recent` (+`limit`, `results`), `responses` (+`limit`); `recent` with `results: true` is `unsupported`. | ES §2 | S5 |
| R-PE-162 | `query log` `since` takes `7d`, `24h`, `30m`, `YYYY-MM-DD`, `YYYY-MM`, `YYYY`; `until` takes an absolute date of the same forms, nothing relative; `month` `YYYY-MM`; a filter that can't be read is `refused` (not `bad_request`). | ES §2 (log); PO §3 (history) | L7 |
| R-PE-163 | `query log` `tags[]` requires all listed tags; an unknown tag matches nothing (never `unknown_tag`). | ES §2 (log); PO 3.3 | L7 |
| R-PE-164 | `query log` `status` is one of `pending`, `sent`, `reverted`, `confirmed`, `abandoned`, `dropped`; rows come newest first with camelCase keys (`occurredUtc`, `payeeName`, `payeeAddress`, `amountDisplay`, `tags`, `txHash`, ...). | ES §2 (log) | L7 |
| R-PE-165 | `format: csv` answers `{format: "csv", rows, truncated, csv}` written by the engine (`log::csv`); `format: json` answers `{format: "json", rows, truncated, data}`; both hold the engine's own payments only (no chain rows). | ES §2 (log); D132, D152 | L7 |
| R-PE-166 | `query tx` answers `{transaction, attachments[{filename, filetype, sha256, size}], same_transaction[], receipt[], node_errors[]}`, never the engine's file path; `receipt` is engine-written sentences, empty when none saved; a payment the node refused is found by the hash it was refused under, `status: abandoned`. | ES §2 (tx); D103 | L7 |
| R-PE-167 | `query responses` `limit` 0 = 20, at most 200, newest first, `[{at, at_utc, re, kind, run_ids, peer, ok, code, message, truncated}]`, `data` left out (kept in the table). | ES §2 (responses); D103 | L7 |
| R-PE-168 | `query mandates` answers `{chain_id, mandates[...], deposits[...]}`; `paid`, `collectable_*` and `next_due` are read from the chain (`null` if the call fails); for `batch_payer` `collectable_*` is what the next run pays; `deposits[].warnings` say when the deposit or the executor's gas won't cover what is left. | ES §2 (mandates); D85, D87, D88 | L4 |
| R-PE-169 | A history row for a collected recurring cycle carries `mandate` (`<payee name or address> #<id>`) and `cycle` (`3/12`, 1-based); other rows leave both out. | ES §2; D86 | L7 |
| R-PE-170 | `clear_pending` first settles every pending payment whose transaction has a receipt, then sends one `confirm` per payment still pending on this chain whose nonce another transaction already used: `yes` marks it not paid (policy password once), `no` leaves it, any other answer stops; `data` `{settled, cleared, left, waiting}`. | ES §2; PO 3.8; D77 | L6 |
| R-PE-171 | A pending payment whose nonce is not used yet is never offered as "not paid" by `clear_pending` (it is counted in `waiting`). | ES §2; D82 | L6 |
| R-PE-172 | The daemon runs the settling pass at start and every 5 minutes, skipped while a request is open (`try_lock`), on the active network and on every other network with a pending payment or a recurring contract or scan, each through its own provider. | ES §2; PE-ARCH (Settling, Background passes); D92 | L6 |
| R-PE-173 | `network` `use` (with or without `rpc`) checks the provider's `eth_chainId` against the network's pin before saving the switch; a wrong chain or an unreachable provider is `bad_rpc` and nothing changes. | ES §2 (Networks); D92 | L9 |
| R-PE-174 | `remove_rpc` of the provider a network was using puts that network back on its first provider. | ES §2 (Networks) | L9 |
| R-PE-175 | The engine never sends a provider's URL back: messages show only `scheme://host[:port]`. | ES §2 (Networks); PE-ARCH (How RPC works) | S12 |
| R-PE-176 | `tx_control` `speed_up` and `cancel` work on the payment's own network, active or not. | ES §2; PO 3.8 | L6 |
| R-PE-177 | A card's `speed` pick is one of `engine_proto::SPEEDS`; an unknown value, or one on a card that offered none, is ignored; the pipeline never sets the speed. | D139 | S8 |
| R-PE-178 | The `mode` prompt's options carry `code`, `label`, `example` and, on the batching prompt, `estimate` `{transactions, gas, max_fee_eth, setup_gas, live}`; `gas` and `max_fee_eth` are absent when the batch can't be estimated before the BatchPayer exists; `saved` is absent until a default is saved. | ES §3 (mode); D133 | L5 |
| R-PE-179 | A `mode` pick for a `mandate` reference or `"stuck"` ignores `remember`; for `"stuck"` each option is a hash (`label` payee and amount, `example` how long it has waited). | ES §3 (mode); PO 3.8; D135 | L6 |
| R-PE-180 | A `stuck` prompt comes (watchdog on) when a payment is not mined after 3 blocks (`STUCK_BLOCKS`), is under the base fee, or is not mined 60 s after it was sent or after the last answer; `speed_up` and `cancel` choices are followed by an `approve` card. | ES §3 (stuck); D83; PE-ARCH (Watchdog) | L6 |
| R-PE-181 | The `approve` card is built from resolved data only: `network`, `chain_id`, `payer_name`, `payer_address`, `balance_eth`, `payments[]` (`payee_name` or null, `payee_address`, `saved`, `amount_eth`, `tx_cap_eth`, `weekly_cap_eth`, `week_total_eth` including this payment, `over_cap`, `tag`, `tag_source`, `suggested_tag`, `tag_is_new`), `total_eth`, `max_fee_eth`, `tags[]`, engine-written `notes[]`, `files[]`. | ES §3 (The card) | S8 |
| R-PE-182 | A payment's card tag is the payee's linked tag (`linked`), else the request's suggestion (`suggested`, `tag_is_new` when no such tag exists), else `uncategorized` (`none`); `suggested_tag` appears only when it differs from `tag`. | ES §3 (Tags on the card); PO 3.3; D91 | L7 |
| R-PE-183 | Tag edits on the card are checked against the name rules; new tags and links are written only after approval, a decline writes nothing; `data.txs[].tag_source` is `chosen` for an edit and `created` for a new tag. | ES §3 (Tags on the card); D91 | L7 |
| R-PE-184 | `summary` (on `data.txs[]`, `query log`, `query tx`, `query pending`, `history`, `status.pending`) is one sentence from a fixed template filled only with resolved data; the weekly-cap sentence appears only in `txs[]`, for a sent payment to a payee with a weekly cap. | ES §3 (Summaries); D95 | L7 |
| R-PE-185 | An unsaved ENS payee is looked up on Sepolia only (`cast resolve-name`, then `cast lookup-address` for the reverse name); on another network the request is `unsupported` with `data: null`; a saved ENS payee pays from the address it was saved with, on any network, and isn't looked up again. | ES §3 (ENS); PO §1; D106 | L3 |
| R-PE-186 | A failed ENS lookup is `unknown_payee` for `pay`, `recurring` and `request`, and `bad_request` for `payee_add`. | ES §3 (ENS); PO 3.2 | L3 |
| R-PE-187 | A looked-up ENS address that belongs to a saved payee pays that payee with its caps, and the card says so. | ES §3 (ENS); PE-ARCH (Resolution rules) | L3 |
| R-PE-188 | ENS names are accepted for `request.counterparty`, `recurring` payees, `tag_link`/`tag_unlink` (saved ENS payees only) and `status.payees` (saved only; otherwise `refused`). | ES §3 (ENS) | L3 |
| R-PE-189 | The card's `notes[]` start with one engine-written line per ENS name: the address it resolved to and whether the primary name agrees (a warning when it names another name), or that it is a saved payee not looked up again; a `payee_add` with `ens` adds the same line to its `confirm`. | ES §3 (ENS); D106 | S8 |
| R-PE-190 | The first batch from a wallet sends an `approve` card with no payments and a deploy note first; approving it deploys the BatchPayer (CREATE address from payer and nonce, code checked against today's runtime), then the payments' card follows. | ES §3 (Several payees); PE-ARCH (Several payees) | L5 |
| R-PE-191 | In modes B, B.1 and B.2 the payments to accounts without code go in one `payChunk` call to the payer's BatchPayer; the rest are plain transfers; `data.txs[].status` is `sent`, `failed`, `reverted`, `not_sent` or `unknown`, with `tx_hash`. | ES §3 (Several payees); D81 | L5 |
| R-PE-192 | Attachments: at most 8 per payment, all inside the 1 MiB line; a name is 1-64 of `a-z A-Z 0-9 space . _ -` and can't start with `.`; the type is the extension lowercased (`bin` if none); an attachment off `pay`, more than 8 files, a bad name or an empty file is `bad_request`. | ES §3 (Attachments); D79 | S6 |
| R-PE-193 | Approved attachment files are stored once by content (`attachments/<sha256>`, dir 0700, file 0600, `.tmp` then rename, before any row) and linked to every history row of the payment; the card's `files[]` shows `name, size bytes, sha256 <12 hex>`. | ES §3 (Attachments, The card); PE-ARCH (Attachment files) | S12 |
| R-PE-194 | Every `done` for a `submit` or `sequence` is recorded in `responses` with its run ids, peer, code, message (at most 8 KiB) and `data` (dropped, with `truncated`, over 64 KiB); answers to `query` messages are not recorded. | ES §3 (What is recorded); D103 | S12 |
| R-PE-195 | Every receipt read is kept raw in `receipts`; a broadcast the node refuses is kept in `node_errors` with its message scrubbed of the provider URL's secrets. | ES §3 (What is recorded); D103 | S12 |
| R-PE-196 | `unknown_tag` is returned only for a `directory` `tag_link` to a tag that doesn't exist and isn't added in the same request; `history` filters never return it. | ES §3; PO 3.3 | L7 |
| R-PE-197 | `exists` answers a wallet name or keystore address already added (`wallet`) and a provider name already taken (`add_rpc`). | ES §3 | L9 |
| R-PE-198 | `tx_control` `speed_up`/`cancel` answer `not_found` (no such transaction from the daemon, or nothing pending for `"stuck"`), `not_pending` (settled), `already_mined` (its nonce is used) or `cancelled` (a speed-up after a cancel). | ES §3 | L6 |
| R-PE-199 | `mandate` answers `not_found` when no mandate matches a reference or the wallet has none, and `cancelled` when a mandate transaction was cancelled at its nonce; a `recurring` setup or deposit transaction cancelled at its nonce is `cancelled` too. | ES §3 | L4 |
| R-PE-200 | With the watchdog off, an `unknown_outcome` message says why the payment isn't mined (max fee under the base fee, or not mined within the 30 s wait, with the nonce) and that later payments from the wallet wait behind it; `recurring` setups the same. | ES §3; D142 | L6 |
| R-PE-201 | A new `pay` card from a wallet with pending payments on the network carries an engine-written line saying how many are pending (and how many stuck) and that this one is mined only after them. | D142 | S8 |
| R-PE-202 | Clients show the card and every prompt exactly from the engine's fields and never let model output answer a prompt; only the user's keystrokes do. | ES §4 | S8 |
| R-PE-203 | Clients read passwords without echo, send them once, wipe the buffer, and never log them or put them in a model's context. | ES §4 | S12 |
| R-PE-204 | Clients show query rows and the SQL to the user and never send rows back to the model. | ES §4; PO §8 | S1 |
| R-PE-205 | The old shape `{payer, payee, amount}` with no `intent` is rejected as "missing or invalid intent". | PO §1 (Retired shape); D30 | S6 |
| R-PE-206 | An amount is a JSON string of decimal ETH, more than zero, at most 18 decimals, never a JSON number. | PO §1, 3.1 | L1 |
| R-PE-207 | Every field an intent lists is required unless marked optional; any other field is rejected (`deny_unknown_fields`). | PO §1, 2.1 rule 3 | S6 |
| R-PE-208 | The top level is one JSON object: arrays, multiple objects and a trailing second document are rejected. | PO §1 | S6 |
| R-PE-209 | A payee starting `0x`/`0X` is an address: exactly 40 hex characters, valid EIP-55 or all lowercase; a malformed one is rejected, never treated as a name. | PO §1; D5, D25 | L3 |
| R-PE-210 | A payee containing a `.` is an ENS name: ASCII `.eth` only, trimmed and lowercased first (`Alice.ETH` accepted), labels `[a-z0-9-]` of 1-63 characters with no `-` at either end, at most 255 bytes; anything else with a dot is rejected, never looked up. | PO §1; D106 | L3 |
| R-PE-211 | A name is 1-32 characters after trimming, matching `[a-z0-9 _-]`, compared case-insensitively and never fuzzy-matched; the engine trims and lowercases before checking. | PO §1 (Name rules) | L3 |
| R-PE-212 | `intent` is required (no default to `pay`); an unknown intent is rejected with `unknown intent "<value>"`, never the nearest one; the retired `config` intent is unknown (no alias). | PO 2.1 rules 1-2, 3.2; D135 | S6 |
| R-PE-213 | An intent's tag and fields must agree: `"intent": "pay"` plus an `every` field fails. | PO 2.1 rule 3 | S6 |
| R-PE-214 | `requested_at` (integer unix seconds UTC) is required on every intent; `meta` is optional. | PO 2.1 rule 9; §1 | S5 |
| R-PE-215 | The engine stores `meta` with the request and never branches on it, shows it on the card or repeats it in `done.message`. | PO 2.1 rule 10; §9 | S8 |
| R-PE-216 | Parallel lists all have the same length, at least 1; differing lengths reject the whole file; the engine never truncates, pads or reuses a value from another index. | PO 2.4 rule 1 | L5 |
| R-PE-217 | A payee appears at most once per file: a repeat of the same name, or of the same address in any case, is `bad_request` at parse; a name (or ENS name) and the address it resolves to are caught after resolution with `duplicate_payee`. | PO 2.4 rule 4 | L5 |
| R-PE-218 | At most 100 payees per file (`input::MAX_PAYEES`); a longer file is rejected as a whole; a chunk whose gas estimate exceeds one transaction's limit is `bad_request`. | PO 2.4 rule 5; D50 | L5 |
| R-PE-219 | The approval card shows each payee next to its own amount (and schedule), so the user checks list alignment. | PO 2.4 rule 6 | S8 |
| R-PE-220 | `recurring` `starts[i]` is `YYYY-MM-DD` (UTC days, years 2000-2199) and must not be before today (UTC): `bad_request` when it runs. | PO 3.1; PE-ARCH (Recurring); D43 | L4 |
| R-PE-221 | `recurring` `every[i]` is `day`, `week`, `month`, `Nd` (N 1-36,500) or `Nm` (N 1-1,200); month intervals keep the start day, clamped to the end of shorter months (`2m` from 31 Jan → 31 Mar, 31 May). | PO 3.1 (Answers for recurring); input/recurring.rs:57-67 | L4 |
| R-PE-222 | `recurring` `counts[i]` is a JSON integer ≥ 1 (`4.0` and `"4"` rejected), at most 1,000 (checked when it runs, `bad_request`). | PO 3.1; PE-ARCH (Recurring) | L4 |
| R-PE-223 | `recurring` `caps[i]` is required (no default), follows the amount rules, and `amounts[i]` > `caps[i]` rejects the whole file (equal allowed). | PO 3.1; D31 | L4 |
| R-PE-224 | `recurring` `method` is `"7702"` (default) or `"batch_payer"`; `deposit_cycles` ≥ 1 (absent = whole schedule), `align_days` 0-31 (default 0) and `skip_missed` (default false) are `batch_payer` only: with `method` absent or `7702` any of them makes the file invalid. | PO 3.1 (Optional) | L4 |
| R-PE-225 | At approval, Cedar checks each recurring amount against the payee's tx cap and the worst 7-day window (cycles in a week × amount, plus what live mandates already reserve) against the weekly cap; `align_days` widens the window (all cycles one run can pay count). | PO 3.1; D107 | L2 |
| R-PE-226 | A `recurring` with any tag set or any non-ETH asset is `unsupported`. | PO §3 (recurring), 3.3; ES §3 | L4 |
| R-PE-227 | On the recurring `mode` prompt the user's pick wins over `method`; a pick that differs drops the other method's fields (to `batch_payer`: whole schedule deposited, `align_days` 0, `skip_missed` false); it is asked after the start-date check and before Cedar. | PO 3.1; D123 | L4 |
| R-PE-228 | `directory` `changes` holds 1 to 20 objects, each with a `change` kind and no unknown fields; none is applied until the user approves the whole list on one `confirm`. | PO 3.2; D71 | L3 |
| R-PE-229 | `payee_add` takes `name`, then exactly one of `address` or `ens`, optional `tx_cap` / `weekly_cap` (amounts; `"none"` not accepted), and always needs the policy password. | PO 3.2; D69 | S6 |
| R-PE-230 | `payee_add` with `ens` and no `name` uses the name's first label; a first label over 32 characters is `bad_request` ("give one with name"); a failed Sepolia lookup is `bad_request`; off Sepolia `unsupported`. | PO 3.2; D106 | L3 |
| R-PE-231 | `payee_set_cap` takes `name` and at least one of `tx_cap` / `weekly_cap`; `"none"` removes that cap, a left-out field keeps it; the policy password is needed when either cap goes up or is removed. | PO 3.2 | L2 |
| R-PE-232 | `payee_remove` needs the policy password when the payee has a cap; the payee is retired, not deleted. | PO 3.2; D140 | L3 |
| R-PE-233 | `tag_add`, `tag_link` (`payee` name or address, `tag` existing or added earlier in the same request), `tag_unlink` and `tag_remove` never need the policy password. | PO 3.2 | L7 |
| R-PE-234 | `tag_remove` hides a tag from new payments (past payments keep it); `uncategorized` can't be removed; an unknown tag is `bad_request`. | PO 3.2 | L7 |
| R-PE-235 | `payee_rename`, `tag_rename` and `wallet_set_cap` are Parsed: validated, then the whole `directory` request is `unsupported`. | PO 3.2 | S6 |
| R-PE-236 | If any `directory` change can't apply (unknown payee, duplicate name or address) the whole file is rejected before anything is shown (preview on a copy of the store); a successful one answers `data: null`. | PO 3.2; PE-ARCH (`config` preview) | L3 |
| R-PE-237 | `tags[]` on `pay`/`recurring` is an optional parallel list of names (name rules) or `null`; `assets[]` is an optional parallel list of symbols of 1-11 letters or digits, uppercased, absent = all ETH, any non-ETH asset `unsupported`. | PO 3.3 | L1 |
| R-PE-238 | `status` `sections[]` is any of `wallets`, `caps`, `mandates`, `deposits`, `pending`, `settings`, `tags`, `payees`, `requests`, `retired` (absent = all); an unknown section is rejected. | PO §3 (status), §5 (invalid examples) | L7 |
| R-PE-239 | `status` `wallets` is `[{name, address, balance_eth}]` with `balance_eth` from the chain (`null` if the call fails); `caps` has `weekly_left_eth` per payee = the cap left this week. | PO 3.5 | L2 |
| R-PE-240 | `status` `settings` holds network, `rpc`, chain ID, batching mode, watchdog, `speedup_limit`, pipeline reads (true whenever reads answer), access mode and `password_set`; `batch_mode` and `recurring_method` read `ask` until a default is saved. | PO 3.5; D123, D142 | L10 |
| R-PE-241 | `status` `payees` is `[{name, address, tag, status}]` with `status` `active` or `retiring`; `retired` is `[{name, address, status: "retired", retired_on}]` (a UTC day). | PO 3.5; D140 | L3 |
| R-PE-242 | `status` `requests` is every payment request on this network, newest first, `{id, counterparty_name, counterparty_address, wallet, amount_eth, status, uri, created_at, settled_at}`, `status` `pending` / `paid` / `cancelled`; `payees[]` narrows it. | PO 3.5 | L8 |
| R-PE-243 | `request` `action` is `create` (default), `mark_paid` or `cancel`; a field the action doesn't take is `bad_request`; there is no `memo` field. | PO 3.6 | L8 |
| R-PE-244 | `request` `create`: `wallet` follows the payer name rules (never an address), `counterparty` the payee rules (saved name, address or ENS, looked up as for a payment), `amount` the amount rules, `asset` optional 1-11 letters/digits (absent = ETH, else `unsupported`). | PO 3.6 | L8 |
| R-PE-245 | `request` `id` (for `mark_paid`, `cancel`) is a JSON integer ≥ 1. | PO 3.6 | L8 |
| R-PE-246 | An approved `create` answers `data: {id, uri, amount_eth, asset, network, chain_id}` with `uri` = `ethereum:<wallet address>@<chain id>?value=<wei>` (EIP-681); nothing is sent or signed. | PO 3.6; D102 | L8 |
| R-PE-247 | `create` answers `declined`, `unknown_payer` (unknown wallet), `unknown_payee` (a name that isn't a saved payee) and `bad_request` (counterparty equal to the receiving wallet). | PO 3.6 | L8 |
| R-PE-248 | `mark_paid` / `cancel` show a `confirm` naming the request (number, amount, counterparty, wallet); on approval it becomes `paid` / `cancelled` and `settled_at` is set; `data: {id, status}`; `not_found` when no such request on this network, `not_pending` when already paid or cancelled; nothing is checked on chain. | PO 3.6; PE-INAD 59 | L8 |
| R-PE-249 | A cancelled request's link still works if the counterparty pays it. | PO 3.6 | L8 |
| R-PE-250 | `settings` takes one `action` (`change_password`, `allow_reads`, `deny_reads`, `unflag`) and no other field; a `settings` request carrying a password is invalid. | PO §3, 3.7, §5 | S6 |
| R-PE-251 | `preferences` needs at least one of `batch_mode`, `recurring_method`, `watchdog`, `speedup_limit`; an empty one is invalid; `batch_mode: ask` / `recurring_method: ask` clear the saved default. | PO §3, 3.7, §5; D123 | L10 |
| R-PE-252 | `mandate` takes `payer`, `action` (`pause`, `resume`, `cancel`, `revoke`), `mandates[]` (required for all but `revoke`, refused with `revoke`) and `pay_missed` (`resume` only, default false). | PO §3 (mandate), §5 | L4 |
| R-PE-253 | A `mandate` reference `"#<id>"` names that mandate (`not_found` if the payer has none); a payee name, address or ENS name matches the payer's mandates to that payee in a state the action applies to (`pause`: active; `resume`: paused; `cancel`: active or paused); none `not_found`; several a `mode` pick plus `all`. | PO 3.8 | L4 |
| R-PE-254 | The resolved mandate set, without repeats, goes on one `approve` card; each mandate then gets its own transaction, in the order given, signed with the one keystore password; a deposit-paid mandate (id 1,000,001 and up) goes to its RecurringPayer. | PO 3.8; D87 | L4 |
| R-PE-255 | A mandate in the wrong state named by `#<id>` is `bad_request`. | PO 3.8 | L4 |
| R-PE-256 | `revoke` cancels every EIP-7702 mandate of the wallet and removes the delegation: two transactions, one card; `data` `{tx_hashes, mandates}` like the other actions. | PO 3.8; D135 | L4 |
| R-PE-257 | `deposit` `fund` takes `deposit` and/or `gas`; `withdraw` takes `amount` (an amount or `"all"`) and optional `sweep_gas`; `rotate` takes no other field; each is one `approve` card; no RecurringPayer `not_found`; nothing to add or withdraw, or more than the deposit, `bad_request`. | PO §3 (deposit), 3.8 | L4 |
| R-PE-258 | `deposit` `rotate` makes a new executor key, the payer signs `setExecutor`, and the old key sends its gas money to the new one. | PO 3.8; D88 | L4 |
| R-PE-259 | `tx_control` `target` is `"stuck"` or a `0x` hash of 64 hex the user typed; `clear_pending` takes no `target` (one with a target is invalid). | PO §3 (tx_control), §5 | L6 |
| R-PE-260 | `tx_control` `cancel` replaces the payment with a 0 ETH send to the payer at its nonce (21,000 gas). | PO 3.8; D142 | L6 |
| R-PE-261 | `network` `network` is `sepolia`, `ephemery`, `hoodi` or `anvil` (an unpinned name is `bad_request` when it runs); `rpc` is required for `add_rpc` and `remove_rpc`; `url` is for `add_rpc` only, `http(s)://`, at most 512 bytes, no whitespace; `calibrate` takes neither and its `network` must be the active network (`bad_request` otherwise). | PO §3 (network) | L9 |
| R-PE-262 | `network` `calibrate` asks nothing, measures that chain's gas on an anvil fork of the network's first preset (never a user's provider or `POLICY_RPC_URL`), takes minutes, and answers `data: null`. | PO §3 (network); PE-ARCH (Gas profile and calibration) | L12 |
| R-PE-263 | `network` with an unknown provider is `not_found`; presets and `startup` can't be removed (`bad_request`); at most 32 user-added providers, URLs at most 512 bytes. | PO §3 (network); PE-ARCH (network intent, Providers) | L9 |
| R-PE-264 | `wallet` takes `action: "add"` (the only one; `create` is invalid) and `name` (name rules without spaces; it becomes the keystore file's name); no file, path, password or key field (a request carrying a keystore path is invalid). | PO §3 (wallet), §5; D105 | S6 |
| R-PE-265 | `wallet` `add` refuses `bad_request` at 32 wallets, for a keystore over 8 KiB, or a name that isn't a plain account name; the keystore (scrypt memory at most 256 MiB) is stored still encrypted, 0600, in `~/.foundry/keystores/<name>` of the engine user, never over an existing file. | ES §2; PE-ARCH (wallet add, Wallets from a prompt) | S6 |
| R-PE-266 | No intent carries a chain ID; only `network` names a network or a provider, and every other intent runs on the network the user picked. | PO §7 | S10 |
| R-PE-267 | No intent may carry a private key, seed phrase, keystore path or password. | PO §7 | S6 |
| R-PE-268 | Anything the pipeline adds for display (a memo, a reason) is never shown on the approval screen as fact; the screen's title comes from the parsed `Request` variant, never from the `intent` string. | PO §7, 4.2 | S8 |
| R-PE-269 | A parse failure stops the run; nothing is sent. | PO §7 | S6 |
| R-PE-270 | `query sql` refuses anything but a single `SELECT`, tables other than those `query schema` lists, functions outside a fixed list (no `load_extension`, `ATTACH`, `PRAGMA` or table-valued functions), and queries running longer than 2 seconds. | PO §8; PE-ARCH (`query sql` sandbox) | S6 |
| R-PE-271 | `query sql` answers `{columns, rows, truncated}`, `truncated` over 1000 rows or 256 KiB; a value over 16 KiB is refused (`SQLITE_LIMIT_LENGTH`); queries run one at a time; `insight` with an empty `sql` is rejected at parse. | PO §8; PE-ARCH (Daemon limits) | S6 |
| R-PE-272 | The SQL sandbox is the read-only `Reader` connection (`SQLITE_OPEN_READ_ONLY`, `query_only=ON`), an authorizer allowing only `SELECT`, recursive CTEs, reads of `query::TABLES` in `main` and `query::FUNCTIONS`, one statement, `stmt.readonly()` checked. | PE-ARCH (`query sql` sandbox) | S6 |
| R-PE-273 | `query context` holds names only: `{wallets, payees: [{name, tag}], tags, network, rpc, networks: [{name, rpcs}], mandates: [label], pending, requests: [label]}` on the active network; a mandate label reads `netflix #3: 0.01 ETH/month from savings, active` (`(unsaved payee)`, `ETH/N days`); a request label `alice #3: 0.5 ETH into savings`. | PO §8 | S1 |
| R-PE-274 | `query recent` `limit` 0 = 20, at most 100, newest first, `[{requested_at, received_at, intent, meta}]` with `user`-trust meta only (`query::USER_META`). | PO §8; query.rs `MAX_RECENT` | S1 |
| R-PE-275 | `query caps` gives per payee `{tx_cap_eth, weekly_cap_eth, week_total_eth, weekly_left_eth, recurring_reserved_eth}` on the daemon's network; a cap not set is `null`; the weekly total counts sent and pending payments over the last 7 days plus what live mandates can still collect this week. | PO §8; D85 | L2 |
| R-PE-276 | `query schema` lists `transactions`, `tags`, `transaction_tags`, `mandates`, `mandate_events`, `requests`, `request_meta` (user ids only), `payee_tags`, `payment_requests`, `receipts`, `node_errors`, `responses`, and (D147) `chain_transfers` and the view `all_transfers`; `request_meta_derived` is never readable. | PO §8, §9; D147 | S6 |
| R-PE-277 | `meta` IDs are the strings `"100"` to `"999"`, at most 32 per request; a value is a string (≤ 8 KiB), a number, a bool, or a list of ≤ 16 of those; null and objects are refused; the whole object ≤ 32 KiB. | PO §9, 4.1 | S6 |
| R-PE-278 | An unknown meta ID in range is accepted and stored, never acted on; IDs not in the `user` list are `derived` and stored in `request_meta_derived`, never returned to the model. | PO §9 | S1 |
| R-PE-279 | An unknown address is a one-off payee with no prompt and no cap ("no cap applies" on the card); a typed address that belongs to another saved payee uses that payee's caps and warns about the name mismatch; each name maps to one address and each address to one name. | PE-ARCH (Resolution rules); D52 | L3 |
| R-PE-280 | Caps are optional per payee, in wei, apply across all the user's wallets; the per-transaction cap limits the value (gas not counted); the weekly cap limits the rolling 7-day total on this chain including this payment, counted from the `store.json` ledger plus mandate reservations. | PE-ARCH (Caps) | L2 |
| R-PE-281 | Over a cap, three wrong policy-password tries cancel the request. | PE-ARCH (Caps) | L2 |
| R-PE-282 | Cedar gets gwei as `Long`: amounts rounded up, caps rounded down, caps above `i64::MAX` gwei clamped down; an amount too large for `Long` stops the run. | PE-ARCH (Cedar); PE-INAD 10 | S7 |
| R-PE-283 | The Cedar policy is a conditional `permit` only (default deny), compiled in with `include_str!`, strictly validated on every evaluation; any evaluation error stops the run with an error, never an allow. | PE-ARCH (Cedar); AGENTS.md | S7 |
| R-PE-284 | Preflight runs in order: `cast chain-id` equals the configured chain ID; balance; `eth_gasPrice` → max fee = 2×; reject `balance < amount + 21,000 × maxFee`; `cast estimate`; reject an estimate over 100,000 gas, then `balance < amount + gasUnits × maxFee`. | PE-ARCH (Preflight); D56 | S8 |
| R-PE-285 | On Ephemery only, a payee with no code may estimate up to 300,000 gas (`MAX_NEW_ACCOUNT_GAS`), the code read only when the estimate is over 100,000 and a failed read refusing; elsewhere over 100,000 is refused without reading code. | D149, D154 | S8 |
| R-PE-286 | The unsigned transaction uses exactly `gasUnits` as gas limit and the preflight `maxFee` as EIP-1559 max fee, with the chain ID passed to `cast mktx --chain`. | PE-ARCH (Preflight, How RPC works); D19 | S8 |
| R-PE-287 | The card carries both full 42-character EIP-55 addresses, the amounts, gas and total as upper bounds ("at most"), the balance after, known-payee or one-off status, cap usage, tags, notes and the network with its chain ID. | PE-ARCH (Approval card) | S8 |
| R-PE-288 | Signing decrypts the payer's Foundry keystore in-process with the card's password, signs each unsigned transaction, checks the signed one against it (same nine fields, signed by the payer) and wipes the key when the call returns; the decrypted key's address must equal the payer's (`keystore_mismatch`); a wrong password re-shows the card (3 tries). | PE-ARCH (Signing, Sign); D74 | S8 |
| R-PE-289 | The key never leaves the daemon process (no argv, env, pipe, file or socket) and `--private-key` is never used. | PE-ARCH (Signing); AGENTS.md | S8 |
| R-PE-290 | The hash (keccak256 of the signed bytes) is recorded in both ledgers before `cast publish` (write-ahead) and removed again if the node refuses the transaction; the RPC URL goes in `ETH_RPC_URL`, never `--rpc-url`; `cast` stderr is passed through `cast::scrub`. | PE-ARCH (Settling, Sign publish); D54, D83 | S8 |
| R-PE-291 | Receipt `status: 0x1` is success, `0x0` reverted; with no receipt the entry stays pending and still counts toward the weekly cap until settled. | PE-ARCH (Sign, publish and receipt); D55, D77 | L2 |
| R-PE-292 | `cast` runs through `std::process::Command` with an argument array, never a shell; addresses go as full checksummed `0x` strings and values as integer wei. | PE-ARCH (How RPC works) | S8 |
| R-PE-293 | Networks are pinned in `cast::PINS`: `sepolia` 11155111, `ephemery` 39438165..=39438999, `hoodi` 560048, `anvil` 31337 (preset `http://127.0.0.1:8545`); `cast::pin()` accepts those four names case-insensitively and any other name is an error. | PE-ARCH (How RPC works); D92 | S10 |
| R-PE-294 | A provider's `eth_chainId` must be in its pin's range when added, when switched to and before every send; for Ephemery it is also read at the start of each request. | PE-ARCH (Chain ID checks) | S10 |
| R-PE-295 | `POLICY_RPC_URL` applies to Sepolia only, must start `http://` or `https://`, and an empty value counts as unset; after the user picks a provider, the store's `active` wins across restarts. | PE-ARCH (`--network` and `POLICY_RPC_URL`) | S10 |
| R-PE-296 | `Ctx::request()` resolves the active network once at each request's start (under the busy lock for state changes), so a switch never lands mid-request. | PE-ARCH (Per request) | L9 |
| R-PE-297 | Weekly caps count per chain ID, so an Ephemery reset starts a new week; a chain ID from before a reset is no longer served by the background passes. | PE-ARCH (Ephemery resets); PE-INAD 56 | L2 |
| R-PE-298 | `store.json`'s directory is 0700 and its files 0600; writes are atomic (`store.tmp` then rename); an exclusive lock on `store.lock` is held for each state-changing request, and a second holder fails straight away. | PE-ARCH (`store.json`) | S12 |
| R-PE-299 | Loading `store.json` validates names in normal form, plain keystore account names (`a-z 0-9 . _ -`, not starting `.`), no repeated name or address, providers on pinned networks with http(s) URLs and names that don't shadow a preset, and `active` naming pinned networks only; a failure stops every command. | PE-ARCH (`store.json`); D53 | S12 |
| R-PE-300 | Ledger entries `pending` and `sent` count toward the weekly cap; `reverted` entries don't. | PE-ARCH (`store.json` Ledger) | L2 |
| R-PE-301 | `policy-engine.db`: directory 0700, database 0600, WAL, `synchronous=FULL`, `busy_timeout=5s`, foreign keys on, `-wal`/`-shm` chmodded 0600 after every write; `Writer` is the only writer. | PE-ARCH (`policy-engine.db`) | S12 |
| R-PE-302 | A history row is written `pending` before broadcast, so a crash leaves a pending row (settled once it has a hash). | PE-ARCH (Write-ahead); D83 | L6 |
| R-PE-303 | Every payment's nonce is recorded in its history row before broadcast; `publish` stops at the first transaction that fails to publish and settles the later ones not sent. | PE-ARCH (Nonces); D82 | L6 |
| R-PE-304 | A replacement raises both fees by at least 12.5%, the tip to at least the node's suggestion and the max fee to at least 2 × base fee + tip; a mined cancel settles its payments `dropped` (gas only); whichever version is mined decides the outcome. | PE-ARCH (Watchdog); D48, D83 | L6 |
| R-PE-305 | `recurring` checks the payer's code: empty or the BatchExecutor → delegate, the MandateExecutor → plain self-call, anything else `unsupported`; a missing MandateExecutor is deployed through the CREATE2 deployer first; one card for every mandate. | PE-ARCH (Recurring); D85 | L4 |
| R-PE-306 | `batch_payer` refuses payees with code, makes the payer's executor key if none (`executors/<payer address>.json`, encrypted with `executors/password`), and its executor sends `runDue(ids)` for due mandates with no prompt. | PE-ARCH (Recurring from a deposit); D87, D88 | L4 |
| R-PE-307 | Mode semantics: A one tx per payment (only the failing one fails); B one batch (whole batch reverts); B.1 one batch per chunk (its chunk reverts); B.2 skips and refunds a failing payment in the same tx; payees with code always separate; a chunk of one is a plain transfer; mode B that doesn't fit one transaction is refused. | PE-ARCH (Modes); D46 | L5 |
| R-PE-308 | `payChunk` checks value first; `atomic` reverts on any failure, else each failure logs `PaymentFailed` and is refunded; `ChunkPaid` is always logged; the engine trusts a chunk outcome only from logs by the expected emitter, under its chunk id `keccak256("policy-engine/f020203/<run>/<tx>")`, whose summary matches the failure logs; logs that don't add up leave the payments pending. | PE-ARCH (payChunk, Chunk ids, Several payees) | L12 |
| R-PE-309 | `BatchPayer.pay` is owner-only, forwards exactly `msg.value`, all-or-nothing, 2300-gas stipend per payee, holds and stores nothing; `BatchExecutor.pay` accepts only `msg.sender == address(this)` and lives at `0xB26016289b4E1bbD38e252D2459f69cb3Ff3cc8A` (CREATE2 salt 0). | PE-ARCH (Contracts) | S9 |
| R-PE-310 | `MandateExecutor` allows at most 1000 cycles per mandate; `RecurringPayer` mandate ids start at 1,000,001 and `runDue` is callable by the owner or the executor key only, paying only due cycles (honouring `alignDays`, `skipMissed`). | PE-ARCH (Contracts); D87 | S9 |
| R-PE-311 | `tests/bytecode.rs` fails if the embedded contract hex differs from `forge inspect`. | PE-ARCH (Contracts, Tests); D131 | S9 |
| R-PE-312 | B.2 chunks sign with the success-path estimate + 10% + 15,000 gas; every other transaction with the raw estimate. | PE-INAD 27; PE-ISS I22 | L5 |
| R-PE-313 | Calibration fits batches of 1, 10 and 20 payees to a line and rejects it if any point is off by more than 1%. | PE-ARCH (Gas profile and calibration) | L12 |
| R-PE-314 | `batch.json` and `settings.json` are 0600, written by atomic rename, read and written only under the store lock. | PE-ARCH (`batch.json`, `settings.rs`) | S12 |
| R-PE-315 | The batching-mode estimates cost at most two extra RPC calls per prompt; a failure only leaves that option without an estimate; `max_fee_eth` is gas × the preflight max fee (same bound as the card). | D133 | L5 |
| R-PE-316 | The cap override (`override_caps`) runs after preflight and before batching: a payment that can't go never asks for the password, and no BatchPayer is deployed before the password is right. | D117 | L2 |
| R-PE-317 | The wallet's pipeline child starts only from `<repo>/.venv` (dev; `--pipeline` dev only) or `/opt/ef-pipeline/venv` after `check_owned` (root-owned and not group- or other-writable up to `/`), through `wallet --sandbox-exec`, with a cleared environment and `HOME`/`TMPDIR` = a private 0700 session dir removed on exit. | PE-ARCH (The `wallet` client); D110 | S4 |
| R-PE-318 | The wallet forwards the child's `query` lines on `engine.sock` only for `context`, `schema` and `recent` (without results); anything else is answered `refused` without reaching the engine. | PS §4; PE-ARCH (Pipeline child) | S3 |
| R-PE-319 | Wallet attachments are at most 512 KiB in all, copied 0600 into the session dir and named to the pipeline; the wallet adds the bytes to the `submit` (or `sequence` step) the reply's `attach` map names; no file text goes into a prompt. | PE-ARCH (Attachments); PS §4 | S3 |
| R-PE-320 | The wallet rounds ETH it draws in chat and panel half-up to 6 decimals (`<0.000001` for a non-zero value that rounds to 0) and shortens addresses, but the approval card, confirms and over-cap summary keep exact amounts and full addresses; values sent to the model stay exact. | D114, D119 | L1 |
| R-PE-321 | The card's Total is added exactly in the wallet (`fmt::add_eth`, 18-decimal integers), never rounded. | D117 | L1 |
| R-PE-322 | Hovering a short address shows the full one only from addresses the wallet already holds, and shows nothing when two known addresses share the short form. | D119, D124 | S21 |
| R-PE-323 | A mouse click on `[ Approve and sign ]` goes through the same path as the key; the keystore password must still be typed before Approve does anything; a click behind a popup does nothing. | D119 | S21 |
| R-PE-324 | The wallet's new-policy-password popup refuses below "Fair" strength; the engine's own minimum (4) is unchanged; the checklist reads "At least 4 characters (12 or more is better)". | D117, D137 | S21 |
| R-PE-325 | The header network badge is `● LOCAL · test funds` (green) for anvil, `● TESTNET · <name>` (yellow) for sepolia, ephemery and hoodi, `▲ UNKNOWN NETWORK` (red) for anything else. | D116 | L10 |
| R-PE-326 | The header balance is a quiet `status` `wallets` submit on `ready` and at most every 2 minutes (`BALANCE_EVERY`); a `ready` with another network or chain id drops the old balances and reads the new ones at once. | D116, D126 | L10 |
| R-PE-327 | Home's numbers come from three fixed read-only `query sql` (`sent` and `confirmed` rows on the current chain, filtered by the default wallet), never from the model, refreshed every 30 s; without reads each tile says to `allow reads`. | D116, D126 | L10 |
| R-PE-328 | An engine refusal whose code is in `POLICY_CODES` (`policy_denied`, `no_password`, `wrong_password`, `weak_password`, `locked`) is shown as `⛔ POLICY BLOCK`. | D118 | L10 |
| R-PE-329 | The wallet's prompt guard refuses known injection and bypass phrases (phrases only, never bare words), hidden Unicode (zero-width, bidi controls and isolates) and long base64 runs before the model; a refused prompt isn't sent and counts one strike. | D118; PE-INAD 70 | S20 |
| R-PE-330 | The wallet checks a `payee_add` against the directory it holds (any letter case) before sending and doesn't send a duplicate; a sequence holding one sends nothing. | D118 | L3 |
| R-PE-331 | `/clear` empties the chat and the recent turns sent to the model; the engine's records are untouched. | D125 | L10 |
| R-PE-332 | Picking a network from the header list runs `network <name>` (the engine still confirms); picking the current network sends nothing. | D125 | L10 |
| R-PE-333 | The default wallet (`use wallet`, header list, Preferences) only fills `payer` in requests that name none, holds until the wallet closes, also sets the child's `default_payer`, and falls back to the first wallet if removed. | D126, D130 | L10 |
| R-PE-334 | Clipboard copies go out with OSC 52 and also `wl-copy`, `xsel` or `xclip` when installed; selections copy shortened addresses and hashes in full. | D124 | S21 |
| R-PE-335 | `models.json` is in `$XDG_CONFIG_HOME/wallet/` (or `~/.config/wallet/`), 0600 in a 0700 dir, written to a temp file and renamed; the Extractor `null` means same as the Planner; a bad file is moved to `models.json.bad` on the next save. | PE-ARCH (Model settings); D136 | S21 |
| R-PE-336 | `models::to_config` maps `ollama` → `local` at `127.0.0.1:11434` and any other provider → a `remote` endpoint named after it (`custom-planner` / `custom-extractor` for custom), always `fallback: null`, `on_fail: "off"`, timeouts 60 s and 90 s. | D136; PS §5 | S21 |
| R-PE-337 | A `custom` provider URL must be `https://`, or `http://` to localhost or 127.0.0.1, with no quotes or whitespace; keys must be letters, digits, `_`, `-` or `.`. | D128 | S21 |
| R-PE-338 | Engine settings changed in the Preferences card run their typed command, so the engine still asks for the policy password. | D127; PE-ARCH (Preferences) | L10 |
| R-PE-339 | The wallet's slash commands that change settings, preferences or records build the same intents the pipeline would and send them as `submit` (no typed-only door). | PO §3 (Typed commands); D135 | L10 |
| R-PE-340 | `settings`, `preferences` and `tx_control` run on the daemon's shared context (like `network` and `wallet`), so a provider that is down doesn't block them; all still take the busy lock. | D135 | L9 |
| R-PE-341 | `/add wallet <name> <file>` answers the engine's `keystore_file` prompt with that file. | D135 | S21 |
| R-PE-342 | The executor's speed is picked on the BatchPayer recurring setup's card (Economy, Normal default, Express), kept per mandate in history meta `rp_speed:<chain>:<wallet>:<mandate>`; a run uses the fastest speed among the mandates it pays; an `rp_run:` entry from before the speed change is Normal with its own fee as first and no value cap. | D139 | L4 |
| R-PE-343 | A retired payee's name can be saved again for another address and its address under any name; the confirm line says whose it was. | D140 | L3 |
| R-PE-344 | The wallet draws a `password` prompt with reason `a payee is retiring` as "Payment not accepted" with a smaller "continue paying the retiring payee" line for the password; contacts mark retiring payees and hide retired ones (`/contacts --a` adds them). | ES §3; D140 | L10 |
| R-PE-345 | The engine keeps strike times in history meta `guard_strikes` (only the last 10 minutes) and the flag time in `guard_flagged_at`. | D141 | S20 |
| R-PE-346 | `wallet` `add` reads `~/.foundry/keystores` for the user's file pick only; the engine never creates a user's wallet. | ES §3 (keystore_file); D105 | S6 |
| R-PE-347 | The settling pass (`reconcile`) settles every pending hash from one receipt lookup, in both ledgers; `clear_pending`'s "not paid" calls `settle_not_paid` and `Writer::abandon` on the linked row. | PE-ARCH (Settling); D77 | L6 |
| R-PE-348 | The engine's `requested_at` is the pipeline's clock and is only checked for staleness, not trusted as fact. | PE-INAD 55 | S5 |
| R-PE-349 | The wallet's side panel history is a quiet `log` query (`limit` 20) refreshed on `ready` and every 30 s while no request is open, only while reads are on. | PE-ARCH (Wallet side panel); D84 | L10 |
| R-PE-350 | The `wallet` sends a request written inside the model's chat line only when it is a read (`status`, `history`, `insight`, `rate`, `activity`). | D151 (Wallet) | L10 |
| R-PE-351 | The wallet sends `engine_proto::sql::repair`-ed SQL for every `insight` (the pipeline's and a condition's read) and every `query sql`; SQL `repair` can't rewrite goes as it is and the engine still refuses it. | D154 | L7 |
| R-PE-352 | `history 5` (a bare number of up to three digits) sets `query log`'s `limit`, and the wallet cuts the table to the limit. | D115 | L7 |
| R-PE-353 | The `contacts` read, `context` and `recent` reads in the wallet are debug reads shown as JSON; every other read is a table, never raw JSON; pipeline output and SQL lines are hidden until `/debug on`. | D115 | L10 |

## R-PL: pipeline (CaMeL, stdio, sandbox, readers, gate, interpreter, models, flowtrace)

| ID | Rule (one sentence, concrete, with numbers) | Source (file § / decision id) | Area |
|---|---|---|---|
| R-PL-001 | The pipeline never holds `engine.sock`, never sees an engine prompt and never sees a password; engine reads go out as `query` lines the front end relays. | PS (intro); PL-D49, PL-D55; new/SECURITY | S3 |
| R-PL-002 | The child is started as `<repo>/.venv/bin/python -I -m pipeline.serve` (dev) or only `/opt/ef-pipeline/venv/bin/python -I -m pipeline.serve` after the ownership check (setgid), with the environment cleared, then only `LANG`, `HOME`, `TMPDIR` (both the session dir) and the §6 variables. | PS §1; PL-ISS I41 | S4 |
| R-PL-003 | The child calls `prctl(PR_SET_DUMPABLE, 0)` as its first statement; every pipeline process calls `no_dump()` first and starts its children with `python -I`. | PS §1; PL-D55, PL-D59 | S4 |
| R-PL-004 | The session dir is a private `0700` temp dir per run passed as `TMPDIR`; attached files are copied into it before `attach` names them; it is the only place the child may write. | PS §1 | S4 |
| R-PL-005 | One child per wallet run; stdin EOF makes it exit; its stderr goes to `$TMPDIR/pipeline.log`, never to the screen. | PS §1 | S12 |
| R-PL-006 | One `turn`, `attach`, `ping` or `config` at a time: the wallet sends the next only after the current one's final answer (`reply`, `attached`, `pong`, `ok` or `error`). | PS §1 (Order) | S3 |
| R-PL-007 | Stdio framing: one JSON object per line, UTF-8, at most 1 MiB (`engine_proto::MAX_LINE`); a longer line is a protocol error and the reader closes the pipe. | PS §2 | S3 |
| R-PL-008 | Every object has `type`; unknown types and unknown fields are refused (`error` `bad_message`) on both sides. | PS §2 | S3 |
| R-PL-009 | A message expecting an answer carries `id` (1-64 of `[A-Za-z0-9_.:-]`) and its answer `re`; wallet ids start with `w`, pipeline ids with `p`. | PS §2 | S3 |
| R-PL-010 | `hello` (wallet → pipeline) carries `version` 1, `mode` (`dev`/`setgid`), `config` and the engine's last `ready` verbatim; the pipeline's `hello` answers `version` 1, `documents` and `web` booleans, and the wallet refuses attachments / URLs locally when they are false. | PS §3, §4 | S3 |
| R-PL-011 | A `turn` carries `segments` `[{kind: "typed" \| "paste", text}]` (bracketed paste → `paste`) and an optional code-written `hint` shown to the P-LLM as context, never as the user's words. | PS §3; D112 | S1 |
| R-PL-012 | `answer` values: `true`/`false` for `confirm`; option index or `null` for `choose`; `once`, `always` or `never` for `fallback`. | PS §3 | S3 |
| R-PL-013 | `note` carries `results: [{intent, code}]` of the last message so a follow-up can be planned; result rows never go back. | PS §3; new/SECURITY | S1 |
| R-PL-014 | `ui` `say` prints a progress line; `show` shows text verbatim in a panel (safety reports are code-written); `confirm` and `choose` ask the user; `fallback` asks once / always / never. | PS §4 | S3 |
| R-PL-015 | `reply` shapes: `{"chat"}` → `Reply::Chat` labelled as the assistant, never on a card; `{"blocked"}`; `{"intent":"preference"}`; a single request → `Reply::Submit`; `{"steps": [...]}` → `Reply::Sequence`; `{"plan": [...]}` → `Reply::Plan` with `if` items reading `balance` (wallet), `weekly_left` (payee) or `sql`, plus `op` and `value`. | PS §4 (The reply object) | S3 |
| R-PL-016 | Requests arrive as the gate built them (`requested_at` and meta set, names lowercased, addresses checksummed); the wallet fills only what is missing (`requested_at`, meta 102/105, 200/201/202 for a plan) and never overwrites a field the pipeline set. | PS §4 | S3 |
| R-PL-017 | The pipeline never sends file contents: the wallet keeps `handle → file` from `attached` and adds the bytes to the `submit` (or `sequence` step) that the `attach` map names. | PS §4 | S3 |
| R-PL-018 | `config` rules: `backend` `local` (Ollama at `local.host`) or `remote` (an endpoint named in `remote`); `on_fail` `auto`/`ask`/`off`; a failure is unreachable, timed out, or JSON still invalid after one repair. | PS §5; new/MODELS | S1 |
| R-PL-019 | `local.host` must be loopback (`127.0.0.1`, `localhost`): local calls are not masked. | PS §5; PL-D58; new/MODELS | S4 |
| R-PL-020 | `remote` `base_url` is `https://` only, except `http://127.0.0.1` / `localhost`; any URL with a user, password, query or fragment is refused, and the URL is never echoed in the error. | PS §5; new/MODELS (Settings) | S4 |
| R-PL-021 | `Settings.from_config` reads no files and no environment and refuses with `E_CONFIG`: unknown keys, missing required keys, bad backend/endpoint pairing, bad `on_fail`, `safety` not `easy`/`medium`/`hard`, `default_payer` not string or null, a timeout not a number in (0, 600]. | new/MODELS (Settings) | S3 |
| R-PL-022 | Config defaults: `fallback` null, `on_fail` `off`, `local` `http://127.0.0.1:11434` / 60 s, endpoint `key` empty / `timeout` 90 s, `safety` `medium`. | PS §5; new/MODELS | S3 |
| R-PL-023 | Keys are `pydantic.SecretStr` with `repr=False` and appear in no repr, log or error; error and ping messages come from `models.describe()` (status, "timed out", "unreachable", exception class), never `str(exc)`. | new/MODELS | S12 |
| R-PL-024 | Every `remote` call is masked: P-LLM masks wallet and payee names, emails and phone numbers; Q-LLM masks those plus addresses (`CloudMasker(mask_addresses=True)`); `local` calls are not masked; tokens in the reply are mapped back before validation. | new/MODELS (Roles, Masking); PL-D58 | S14 |
| R-PL-025 | OpenRouter always gets `provider.data_collection: deny`, sent only when the endpoint host is `openrouter.ai`. | new/MODELS; PL-D58 | S14 |
| R-PL-026 | A local primary is checked with `ollama_has(host, model)` (one `/api/tags`, cached 60 s); the model's JSON is validated against the full schema with one repair message; `cloud_allowed=False` makes a remote reference count as a failure. | new/MODELS (A call); PL-D60 | S1 |
| R-PL-027 | Local calls use `temperature=0` and `num_ctx` 16384 for each role (`PLLM_NUM_CTX`, `QLLM_NUM_CTX`); Ollama's `format` schema drops length/item bounds, but the reply is still validated against the full schema. | new/MODELS; PL-D60 | S1 |
| R-PL-028 | `ping` makes one real call with system prompt `Reply with exactly {"ok": true}` and user text `ping` (no user data), timeout `min(30 s, configured)`. | new/MODELS (`ping`) | S3 |
| R-PL-029 | Landlock is applied by `wallet --sandbox-exec`, which drops `pe-clients`, restricts itself and then `exec`s the interpreter; with no Landlock the wallet warns once and runs unsandboxed in dev mode, and refuses in setgid mode. | PS §6; D110 | S4 |
| R-PL-030 | Sandbox read+execute: the install (`<repo>` dev, `/opt/ef-pipeline` setgid), `/usr`, `/lib`, `/lib64`, `/etc` and the target of `/etc/resolv.conf`, `/proc`, `/sys/devices/system/cpu`, `/dev/urandom`, a uv interpreter's prefix, the Playwright browsers dir and the injection model dir; read+write: the session dir, `/dev/shm`, `/dev/null`; everything else (rest of `$HOME`, keystores, wallet settings) not reachable. | PS §6 | S4 |
| R-PL-031 | Sandbox TCP connect only to port 443, the port of `local.host` and the port of any loopback `remote` endpoint (ports, not hosts); a `config` that changes the set restarts the child. | PS §6; PE-INAD 66 | S4 |
| R-PL-032 | Variables passed to the child: `LANG`, `HOME`, `TMPDIR`, `PLAYWRIGHT_BROWSERS_PATH`, `INJECTION_MODEL_DIR`, `HF_HUB_OFFLINE=1`, and `FLOWTRACE=1` only in dev mode with `FLOWTRACE=1`; tracing adds no sandbox access. | PS §6; new/FLOWTRACE | S4 |
| R-PL-033 | Ingest drops a message holding a known secret format before any model call (`E_SENSITIVE_INPUT`); the scan covers typed URLs before anything is fetched, and a dropped turn holding a URL suggests `/rpc add`. | new/SECURITY; PL-D65; D137 | S1 |
| R-PL-034 | User-typed addresses are replaced by vault tokens `<ADDR_n>` and never reach a model or the interpreter (the child gets no vault). | new/SECURITY; new/INTERPRETER | S1 |
| R-PL-035 | The P-LLM never sees document content or file names (handles and extension only); the Q-LLM never sees the request. | new/SECURITY | S1 |
| R-PL-036 | Read results never go back to a model: session memory keeps codes only. | new/SECURITY; PO §8 | S1 |
| R-PL-037 | A message that only asks to fetch, open, get, read, show, visit, look at or summarize a `$web`/`$doc`/`$paste` handle with no action is a chat reply; a program must queue at least one intent, else the gate rejects it (`E_PLAN_REJECTED`). | PL-D62 | L11 |
| R-PL-038 | The interpreter parses a Python subset over `ast` and never executes it: no `exec`, `eval`, `compile` or import. | new/INTERPRETER | S2 |
| R-PL-039 | `check()` refuses with `E_SCRIPT_REJECTED`: `import`, `def`, `class`, `lambda`, `while`, `try`, `with`, `global`, `del`, f-strings, arithmetic, slices, tuple targets, `*args`/`**kwargs`, attribute access on anything but a record, names starting `_`, assigning to a tool name, calls to anything not in the catalog. | new/INTERPRETER (The language) | S2 |
| R-PL-040 | Interpreter limits: script 6000 characters, 80 statements, 20,000 evaluation steps, loops/comprehensions 100 items, 8 queued requests, 6 `qllm_extract` calls, 8 schemas of ≤ 12 fields, wall time `PIPELINE_INTERPRETER_TIMEOUT` (default 600 s), result 4 MB. | new/INTERPRETER (Limits) | S2 |
| R-PL-041 | No branching on documents: an `if` test, comprehension filter or index whose value is `untrusted` (or a `Pick`, `Record`, `DocRef`) stops the program. | new/INTERPRETER rule 1; new/SECURITY | S2 |
| R-PL-042 | Every intent call is validated at its line: unknown arguments refused; the default wallet fills a missing `payer` (`config` provenance); amounts become exact decimal strings with no exponent; checked against the pydantic model once per pick option; a failure is `E_SCRIPT_FAILED` naming the line. | new/INTERPRETER rule 2 | S2 |
| R-PL-043 | Interpreter error messages name the line and the rule, never document text. | new/INTERPRETER rule 3 | S2 |
| R-PL-044 | `read_balance`, `weekly_left`, `insight_value` return a handle allowed only on one side of an `if` test against a number literal (`>`, `>=`, `<`, `<=`, `==`, `!=`); both branches run; names assigned inside a branch are dropped after it; a handle's argument may not come from a document; every branch's request counts toward the 8-request limit. | new/INTERPRETER rule 4; PL-D56 | S2 |
| R-PL-045 | A `DocRef` can only be passed to `qllm_extract`; a DocRef or whole record as an intent argument is an error. | new/INTERPRETER (Values) | S2 |
| R-PL-046 | A `RecordChoice` (one record asked, several different stated) makes a pick group; every pick of the same group takes the same index, so fields of different records never mix. | new/INTERPRETER (Values); new/GATE step 1 | S1 |
| R-PL-047 | `fetch_web` accepts only a `$web` handle (a URL argument is refused); an unusable page stops the program with its reason (`E_WEB_UNAVAILABLE`, `E_DOCUMENT_BLOCKED`, `E_CANCELLED`). | new/INTERPRETER (Tools); PL-D44 | S1 |
| R-PL-048 | The interpreter child gets the program, schemas, attached files' paths, default wallet and wallet names, model settings; it does not get the conversation, the address vault, the engine socket path (`POLICY_ENGINE_SOCKET` stripped) or the UI. | new/INTERPRETER (The separate process) | S2 |
| R-PL-049 | The parent trusts only the child's last stdout line, parsed and shape-checked; a crash, timeout, non-zero exit or oversized output is `E_INTERPRETER`. | new/INTERPRETER | S2 |
| R-PL-050 | Gate field rule: `untrusted` + `never` → `E_FLOW_BLOCKED`; `untrusted` + `confirm` → a confirmation line `<field> = <value> (read from <file>) [unverified parts]`; `untrusted` + `free`, `config`, `tool` → accepted. | new/GATE step 2 | S1 |
| R-PL-051 | Gate: a literal `payer` must be a wallet the engine lists (else `E_UNGROUNDED`); a literal payee must be an `<ADDR_n>` in the vault, a typed `#<id>`, a name typed as a whole word, or an ENS name typed whole; a raw `0x…` literal is always refused. | new/GATE step 2; PL-D57 | S1 |
| R-PL-052 | Gate: a literal `request_id` must be a number the user typed or the `#<n>` of a `query context` request label. | new/GATE step 2; PL-D57 | L8 |
| R-PL-053 | Gate: a literal amount equal to a number the user typed (bare = ETH; `gwei`/`wei` converted) passes; otherwise it gets a confirmation line "worked out by the assistant, not typed by you"; number words always lead to a confirmation. | new/GATE step 2; PL-INAD 7 | L1 |
| R-PL-054 | Gate: a literal `typed` field must appear in the user's messages (`"stuck"` allowed); hashes and `#<id>` are grounded only by what the user typed. | new/GATE step 2; PL-D65 | S1 |
| R-PL-055 | Gate picks: the document's candidate records are shown (code-formatted, with a taint note) for the user to choose one; no choice → `E_CANCELLED`. | new/GATE step 1 | S1 |
| R-PL-056 | All confirmation lines go in one `UI.confirm`; "no" → `E_CANCELLED`. | new/GATE step 3; PL-INAD 9 | S1 |
| R-PL-057 | Gate finish: `<ADDR_n>` → the vault's EIP-55 address anywhere in the payload; payee/payer/tag/ENS names lowercased and trimmed; addresses checksummed; payer equal to a payee, or a request's `wallet` equal to its `counterparty`, → `E_SAME_WALLET`. | new/GATE step 4 | L3 |
| R-PL-058 | Gate conditions: an `if`'s argument is checked like the field it names (`wallet` like a payer, `payee` like a payee, `sql` free), its number like an amount (not typed → a confirmation line), then it becomes `{"read", <arg>, "op", "value"}`. | new/GATE step 4 | S1 |
| R-PL-059 | Gate envelope: `requested_at` = when the user sent the message; meta 100 `pipeline 0.2.0 (pllm-interpreter)`, 101 `<backend>:<model>`, 102 `typed`, 105 the prompt as typed (addresses restored), 106 the program, 200/201/202 prompt id, part, parts, 404/600 the one document's sha256 and score, 700 the question (reads). | new/GATE step 5 | L11 |
| R-PL-060 | Gate final check: `intents.parse_output` → `dump`; a failure is `E_PAYLOAD_INVALID`. | new/GATE step 6 | S1 |
| R-PL-061 | Gate mode: any request inside a condition → `plan` (items in program order); else one request → `single`; a `directory` followed by anything → `sequence` (a `network` request in it is `E_PLAN_REJECTED`); otherwise `parts` (one `submit` each). | new/GATE step 7 | L5 |
| R-PL-062 | Gate: a `settings` request with any other request, in any mode or branch (another submit, a sequence step, a branch, a second settings) is refused first (`_settings_alone`, `E_PLAN_REJECTED`), the detail naming the change and saying to send it on its own. | new/GATE step 7; PL-D65, PL-D66 | S1 |
| R-PL-063 | Gate attachments: only a top-level `pay` that used an attached file carries its handle; a `pay` inside a plan branch carries none; web pages and pastes have no file. | new/GATE step 8; PL-INAD 32 | L11 |
| R-PL-064 | The gate does not resolve names, check caps or decide tags: the engine does, on its card. | new/GATE (does not do) | L11 |
| R-PL-065 | Every field of `directory`, `settings`, `preferences`, `mandate`, `deposit`, `tx_control` and `activity` is `untrusted="never"`: a value read from a document is `E_FLOW_BLOCKED`. | PL-D65, PL-D72; new/SECURITY | S1 |
| R-PL-066 | Document values for payees and amounts need the user's yes (`confirm` policy); a document value can never become a saved payee address. | new/SECURITY | S1 |
| R-PL-067 | `add_rpc` from chat: the typed URL is a `$webN` handle the planner never sees; the planner writes `url="$web1"` and the gate puts the typed URL back. | PL-D65 | S10 |
| R-PL-068 | Every request from one prompt carries the same `requested_at`; independent parts are one `submit` each sharing meta 200 with 201 (1-based part) and 202 (parts); in a plan every request written is numbered, in branches not taken too. | PO 2.1 rule 9, §3 (Several requests, Conditions) | L11 |
| R-PL-069 | A clarification question (`AskClarification`) stays inside the pipeline; nothing is sent to the engine for it. | PO 2.1 rule 8 | S15 |
| R-PL-070 | The pipeline emits canonical names (trimmed, lowercase), writes `PipelineOutput` with `model_dump_json()`, and never builds the JSON by hand or from LLM text. | PO §1, 4.1 | L11 |
| R-PL-071 | Conditions are the plan's: the interpreter plans the read, the wallet reads the value and runs one branch, and the value never goes back to the pipeline or a model; a condition can never loosen a cap. | PO §3 (Conditions); PS §4; PL-D50, PL-D56 | S1 |
| R-PL-072 | `query recent` gives the model only `user`-trust meta; `derived` meta (4xx, 5xx, 6xx documents, web, pricing) never goes back to the model. | PO §8, §9 | S1 |
| R-PL-073 | Analytics: the model gets the user's question plus `query schema` and nothing else (no documents, no data), writes one `SELECT`, and the rows and SQL are shown to the user, never back to the model. | PO §8 (Analytics flow) | S1 |
| R-PL-074 | Meta 105 is the prompt as typed; pasted text never appears there (the `$pasteN` placeholder is kept). | PO §9; new/PASTE | S12 |
| R-PL-075 | Meta 405 lists every document value as `<field path>:L<lines>(<reliability>)` joined by `; `, line numbers across the whole document from 1; 601 is the least reliable entry (`verified` < `reliable_unverified` < `unreliable_unverified`); 600 = 1.0 if any line was flagged, else M; 604 the level(s); 605 S (< 1 on any sent request). | PO §9, 9.1; PL-D40 | L11 |
| R-PL-076 | Meta 404/600 are set only when a request used exactly one document. | PL-INAD 10 | L11 |
| R-PL-077 | Documents are prepared at attach time in a separate short process (`python -m pipeline.readers.document`) before any model sees them; the interpreter later builds its DocRef from the prepared JSON and never opens the file. | new/DOCUMENT-SAFETY (Where it runs); PL-D39 | S1 |
| R-PL-078 | Line tags: `verified`, `unverified` (text layer read, OCR disagreed; text-layer content), `ocr_only`, `white_text` (any hidden kind, whole line, tag characters decoded), `injection` (classifier-flagged); every line is classified, white text included. | new/DOCUMENT-SAFETY (Line tags); PL-D37 | S1 |
| R-PL-079 | `injection` lines never reach the Q-LLM at any level; `white_text` lines reach it only at `easy`; `unverified` and `ocr_only` are read and labelled `reliable_unverified` / `unreliable_unverified`. | new/DOCUMENT-SAFETY; PL-D37 | S1 |
| R-PL-080 | A withheld line's content is replaced by `"Injection detected"` or `"White text detected"` wherever it is stored or traced; its real text appears only in the report shown to the user. | new/DOCUMENT-SAFETY (Placeholders) | S12 |
| R-PL-081 | An address that appeared on a withheld line is a suspect: the Q-LLM extractor drops any record using it, even from a readable line; addresses on withheld lines are refused everywhere. | new/DOCUMENT-SAFETY; PL-ARCH (Document path) | S1 |
| R-PL-082 | Risk score `S = max(I/I_max, r/r_max, [u > u_max], W, m·[M ≥ 0.4], a·[I ≥ 1])` with I = Ic + WT (WT counted on medium and hard), r = I/N, u = U/T (0 when T = 0), M the highest chunk score, W a whole 40-line chunk blamed. | new/DOCUMENT-SAFETY (Variables, Risk score); PL-D38 | S1 |
| R-PL-083 | Level limits: `easy` I_max ∞, r_max 20 %, u_max ∞, m 0, a 0.25, white text not counted and read, never asks; `medium` (default) 3, 10 %, 50 %, 0.25, 0.5, counted, withheld, asks; `hard` 1, 10 %, 35 %, 0.5, 0.5, counted, withheld, asks. | new/DOCUMENT-SAFETY (Limits table) | S1 |
| R-PL-084 | Bands: S = 0 proceed; 0 < S < 0.5 report; 0.5 ≤ S < 1 ask ("Still proceed …?"; no = not attached); S ≥ 1 block; easy turns ask into report; a report is shown whenever there are `injection` or `white_text` lines, even at S = 0; no readable line left → block. | new/DOCUMENT-SAFETY (Bands) | S1 |
| R-PL-085 | W (a whole 40-line chunk blamed) blocks at every level; with N = 8 one flagged line (12.5 %) blocks on medium. | new/DOCUMENT-SAFETY; PL-INAD 16, 17 | S1 |
| R-PL-086 | The report is built by `decide.report_text` from the decision only and is never sent to a model. | new/DOCUMENT-SAFETY (The report) | S1 |
| R-PL-087 | The safety level comes from `config.safety`, the wallet's `safety easy\|medium\|hard` command (not saved between runs, no extra confirmation) or `PIPELINE_INJECTION_LEVEL` in tests; default medium; it applies only to documents attached from then on. | new/DOCUMENT-SAFETY (Setting the level); PL-ISS I32 | S1 |
| R-PL-088 | Without the classifier model every document is blocked (fail closed). | PL-INAD 18 | S1 |
| R-PL-089 | A secret inside a document blocks it (secret scan of the readable lines in `prepare`). | new/SECURITY; new/DOCUMENT-SAFETY | S1 |
| R-PL-090 | The injection classifier is `icefireman/injection_classifier_eth@89c8fc5a`, downloaded once into the git-ignored `pipeline/injection/models/`, loaded offline (`HF_HUB_OFFLINE=1`). | new/DOCUMENT-SAFETY; PS §6; PL-ARCH | S13 |
| R-PL-091 | The URL finder counts `https://…`, `http://…` (upgraded to https), `www.…`, bare `name.tld[/path]` with a real public suffix and lower-case TLD, and Markdown links; it does not count e-mails, ENS names, numbers, versions, masked tokens, IP addresses, `localhost`, or file names with a country-code ending unless written with https://, www. or a path. | new/WEB (Finding addresses) | S1 |
| R-PL-092 | Found URLs are normalised (lower-case host, IDNA, trailing dot and fragment dropped); a non-ASCII host is shown with its `xn--` form; the same address twice in a conversation gets one handle fetched once; addresses inside a long paste are never fetched. | new/WEB | S1 |
| R-PL-093 | Every web address becomes `$webN` and is fetched and checked when the message arrives, before the P-LLM; an unusable page (fetch failed, can't be checked, blocked, declined) doesn't stop the message: the P-LLM sees "could not be read". | new/WEB; PL-D44 | S1 |
| R-PL-094 | Fetch rules: HTTPS only, GET only, port 443, no user:password, IP-address hosts refused, every resolved address public (loopback, private, link-local incl. 169.254.169.254, CGNAT, multicast, reserved, IPv4-mapped IPv6 refused), at most 3 redirects each re-checked and within the same registrable domain, 2 MB, 10 s for the whole fetch, no compression, proxy variables ignored, content type `text/html` or `application/xhtml+xml`. | new/WEB (Fetch rules) | S4 |
| R-PL-095 | Each hop connects to a validated address with the original hostname used for TLS and Host; connections are not reused across hops; responses declaring compression are refused before the body is read. | new/WEB; PL-D73 | S4 |
| R-PL-096 | Fetch errors name the host and the reason, never page text. | new/WEB (Fetch rules) | S1 |
| R-PL-097 | The browser check runs Playwright's pinned headless Chromium with page JavaScript off; stylesheets (≤ 30, 1 MB each) and images (≤ 40, 5 MB each) load only through `safe_fetch`; scripts, fonts, frames, XHR and media are refused, and navigation to any other URL is refused; no Chromium → the page is not read. | new/WEB (browser check); PL-D43 | S4 |
| R-PL-098 | A text node is hidden when it has no layout box, `visibility` hidden/collapse, cumulative opacity < 0.1, font < 4 px, text alpha < 0.1, every box off the page, every box under 2 px, clipped away, WCAG contrast < 1.25 with the background (skipped over images), or covered by an opaque element. | new/WEB (browser check) | S1 |
| R-PL-099 | `hidden_ui` (web only): hidden by no layout box, visibility, clipping or tiny box inside page furniture, or one short hidden label (≤ 4 words, no digits, no address/ENS); withheld on medium/hard, read on easy, classified (flagged → `injection`), addresses suspect, not counted in WT, I or S. | new/WEB (Lines); PL-D48 | S1 |
| R-PL-100 | A visible line carrying a link target with an address, ENS name or e-mail is `unverified` (the link is never visited); text OCR'd from a visible image ≥ 24 px is `ocr_only`; pages taller than 16,000 px are checked against a viewport ending there. | new/WEB (Lines); PL-D47 | S1 |
| R-PL-101 | Never lines: comments, `<script>`, `<style>`, `<template>`, frames, `<noscript>`, `<head>`, `<meta>`, JSON-LD, `title`/`aria-label` tooltips, SVG `<title>`/`<desc>`, plain navigation links. | new/WEB (Lines) | S1 |
| R-PL-102 | Every web line is NFKC-normalised with invisible format, variation selector, emoji, private-use and control characters removed; look-alike letters are flagged, never rewritten, folded to Latin only in the classifier's copy, and a page with flagged look-alike words is at least `report`. | new/WEB (Lines, Decision); PL-D47 | S1 |
| R-PL-103 | A paste of ≤ 160 characters (`PASTE_INLINE_MAX`) stays inline as typed text (masked, not classified); a longer one becomes `$pasteN` and is classified; a paste of text already typed in this or an earlier message counts as typed. | new/PASTE (Routing); PL-D45 | S1 |
| R-PL-104 | Every paste is secret-scanned first (`E_SENSITIVE_INPUT`); web addresses inside a `$pasteN` are never fetched; a blocked or declined paste stops the message. | new/PASTE; PL-D45 | S1 |
| R-PL-105 | A paste line with invisible characters (zero-width, bidi controls, tag characters) is `white_text`; table pastes become Markdown rows with a header. | new/PASTE (Lines) | S1 |
| R-PL-106 | Q-LLM chunks are whole lines of ~6000 characters with ~400 overlap, cut before a heading or after a table (a continued table's header repeated), at most 60 records per chunk; partial records merge after the last chunk only when they agree on every shared field; `required` is checked after the merge. | PL-D46 | S1 |
| R-PL-107 | Addresses and amounts the Q-LLM returns must appear verbatim in the chunk they came from; dates, names and text are not grounded (confirmed where they matter). | PL-INAD 11; PL-D46 | S1 |
| R-PL-108 | `wallet` intent: only `{"action": "add", "name"}`; no `create`; a request with a file path is refused. | PL-D53 | S1 |
| R-PL-109 | The pipeline writes an ENS name only where the user typed it whole (`alice.eth` is not grounded by `bob.alice.eth`) and never resolves one itself. | PL-D54, PL-D57 | S1 |
| R-PL-110 | When the interpreter's Q-LLM fails under `ask`, it stops with `E_MODEL_ASK`; the parent asks the wallet (`ui fallback`) and reruns with `on_fail` `auto` (once / always) or `off` (never). | PL-D59 | S3 |
| R-PL-111 | `hello.documents` is true only when torch, transformers and the classifier's `config.json` are present. | PL-D59 | S3 |
| R-PL-112 | FLOWTRACE: on only for `FLOWTRACE` values other than `""`, `0`, `false`, `no`, `off`, only in dev mode (hooks installed only on a `dev` hello); a missing or broken tracer logs a warning and never stops the pipeline. | new/FLOWTRACE; PL-D61, PL-D63 | S12 |
| R-PL-113 | FLOWTRACE: the pipeline writes `FT <json>` lines on stderr; the interpreter child writes a temp file in the session dir (`FLOWTRACE_CHILD_FILE`); a turn's text is logged only after the secret scan accepted it; everything goes through `plain()` (secret-like keys masked, base64 cut). | new/FLOWTRACE; PL-D61 | S12 |
| R-PL-114 | FLOWTRACE: the wallet notes a password answer on `engine.sock` but never logs it; passwords never appear in a trace. | new/FLOWTRACE | S12 |
| R-PL-115 | `tests/devtools` fails when a flowtrace hook's target has moved or been renamed. | new/FLOWTRACE; AGENTS.md | S13 |
| R-PL-116 | Remote Groq planner calls ask for at most 2048 output tokens; on HTTP 413 the remote planner retries once without the worked examples (EXAMPLES and each intent's `e.g.` line), keeping every field description. | PL-ARCH (Remote planner requests); PL-D74 | L11 |
| R-PL-117 | `ActivityOutput`: `direction` `in`/`out`/`all`; `since` a span (`7d`, `24h`, `30m`, `2w`) or a UTC day; `limit` ≤ 500; ≤ 32 `wallets`, each a plain name; `counterparty` a payee name, ENS name or address; `wallets` grounded as payer, `counterparty` as payee. | PL-D72 | L11 |
| R-PL-118 | `RateOutput` refuses `base == quote` (matching the engine). | PL-D67 | L14 |
| R-PL-119 | `recurring` in the pipeline's catalog accepts `every` only as `day`, `week` or `month` (pydantic `Literal`), and at most `MAX_PAYEES` entries. | PO 4.1; pipeline/catalog/intents.py:215 | L11 |
| R-PL-120 | Intent routing: "my last N transactions" is `history` with `limit` N, never `insight`; "how much did I spend / receive" and "how many transactions" are `insight` over `all_transfers`; "did X pay me" is `activity` `direction: "in"` with `counterparty` X; "X paid me" is `request` `mark_paid`. | PL-D69, PL-D70, PL-D72 | L11 |
| R-PL-121 | "ask X to pay me" is `request` (never `pay`); "cancel my request to X" is `request` `cancel` with the id from `query context`. | PL-D51 | L11 |
| R-PL-122 | From chat only `target: "stuck"` works for speed-up/cancel: a typed 64-hex hash looks like a private key to the secret scan, which drops the message; a hash target comes from `/speed up` and `/cancel`. | PO 3.8; PL-INAD 33 | L6 |
| R-PL-123 | Every `query` the child sends is answered by the front end; the pipeline gets the engine's `done` (or a `refused` from the front end) as `done{re}`. | PS §3, §4 | S3 |
| R-PL-124 | The wallet doesn't save the safety level between runs. | new/DOCUMENT-SAFETY (Setting the level) | S21 |
| R-PL-125 | The P-LLM is called once per message; the Q-LLM once per document chunk; the Q-LLM reads only the readable lines. | new/MODELS; new/DOCUMENT-SAFETY | S1 |

## R-EX: browser extension and `wallet-host`

| ID | Rule (one sentence, concrete, with numbers) | Source (file § / decision id) | Area |
|---|---|---|---|
| R-EX-001 | The extension holds no keys, passwords or model keys and builds no requests; it passes the user's text to `wallet-host`. | EXT-README (intro) | S16 |
| R-EX-002 | The host accepts from the browser only `hello`, `user_text`, a short list of reads, `answer`s to prompts the engine has open, menu `action`s and `read`s, and `reset`; it never forwards `submit` or `sequence`, and a browser `admin` is answered with a notice, not forwarded. | EXT-README (What the host allows); ExtD150; PE-INAD Ext 74 (Narrowed); wallet-host.rs:907 | S17 |
| R-EX-003 | The browser's direct reads are limited to `UI_QUERIES`: `directory`, `caps`, `tags`, `mandates`, `pending`, `context`, `log`, `tx` (`sql`, `schema`, `recent`, `responses` are not there). | wallet-host.rs:42-53 (doc: ExtD150 "a fixed list of reads") | S17 |
| R-EX-004 | A browser frame over 1 MiB (`MAX_FROM_CHROME`) is refused; `user_text` must be 1 to 4000 characters (`MAX_TEXT`); a frame to Chrome is at most 1,000,000 bytes. | wallet-host.rs:38-40, 922, 995 (brief FABLE S17) | S17 |
| R-EX-005 | Menu buttons send an `action` the host turns into a fixed-template request from validated fields (mark paid, cancel a request, remove a payee, add a wallet, switch network, mandate, deposit, clear pending, watchdog, tag/rpc remove); a button can never act without the user's say-so in the approval window. | ExtD150; PE-INAD Ext 74 (Narrowed); wallet-host.rs `admin_action` doc | S17 |
| R-EX-006 | Ops with no engine prompt reached by a button (`watchdog`, `rpc_remove`, `tag_remove`) are held by the host until the approval window answers yes. | PE-INAD Ext 74 (Narrowed) | S17 |
| R-EX-007 | The host builds every request from a template or the pipeline child's released output and stamps `requested_at` (its own clock) and meta 102/105 itself, replacing whatever the child put there. | ExtD150; wallet-host.rs `stamp` | S17 |
| R-EX-008 | The host relays a `prompt` only when its `re` is the host's open request, and accepts an `answer` only for a prompt in its open set ("There is no open question with that id" otherwise). | RT finding 1 (Status); R-PE-150 | S17 |
| R-EX-009 | The host keeps one pipeline turn open at a time and holds the user's next message, menu action or page op until the child's turn ends, so nothing lands between a plan's requests. | EXT-README; ExtD157 | L13 |
| R-EX-010 | A separate approval window (`approve.html`) holds the only password fields; the service worker accepts an `answer` only from that page and only for the open prompt; closing the window declines. | ExtD150; EXT-README (How it is built) | S16 |
| R-EX-011 | The worker's `trusted()` checks the sender id and page URL; ports are named `panel` / `approve`; there is no `onConnectExternal`; the native host manifest pins `allowed_origins` to the extension ID. | RT (Dropped); EXT-README §4 | S16 |
| R-EX-012 | The manifest `key` pins the extension ID `efbnkdiacejkfegcmcagkbiaeofljflh`; `native-host/check-id.sh` checks every install file uses it; `install.sh` writes `~/.config/google-chrome/NativeMessagingHosts/com.ef.wallet.json` allowing only this ID. | EXT-README §3, §4 | S16 |
| R-EX-013 | Everything in the panel and approval window is drawn with `textContent`; transaction links need `TX_RE` and a fixed explorer base; the CSP is `script-src 'self'`. | RT (Dropped) | S16 |
| R-EX-014 | Conversations live in the worker's `chrome.storage.local` (`sessions_v1`, one `ev_<id>` per chat) and hold what the user saw (messages, cards, file names), never a password, file content or raw engine data; new/open/rename/pin/delete/clear-all are worker messages from the panel only. | ExtD152; PE-INAD Ext 73 | S16 |
| R-EX-015 | A chat can't be switched or started while a request or approval is open; switching chats resets the CaMeL session; a `reset` carries at most 10 `{role, content}` turns. | ExtD152; EXT-CAMEL (UI handoff) | L13 |
| R-EX-016 | The working indicator names only steps that really happened (`stage` `context`/`model` from the host, a step per `submitted` intent, the approval, signing after an approve) and never says a check passed. | ExtD152 | L13 |
| R-EX-017 | The chosen wallet (panel `localStorage`) is sent with each `user_text` as `wallet`; the host accepts it only under the engine's name rules and passes it to the child, which uses it only when a request names no payer; a payer the user types wins; the engine still resolves it and shows `payer_name` on the card. | ExtD153 | L13 |
| R-EX-018 | Attachments: the panel reads up to 8 files, 600 KB in all (`MAX_TOTAL` 600×1024), the host checks them against ENGINE-SOCKET's attachment rules (`MAX_ATTACH_FILES` 8, `MAX_ATTACH_B64` 820,000), holds them for one turn and adds them only to a `pay`; other requests go without them and the user is told; dropped when the turn ends. | ExtD151; panel.js:560; wallet-host.rs:493-528 | L13 |
| R-EX-019 | The host maps attachments using the released reply's attachment handles, top-level requests only. | EXT-CAMEL (UI handoff) | L13 |
| R-EX-020 | Only the engine's `done` (and its card) is reported as success; for `unsupported` and the not-built features the assistant shows a fixed sentence; `chat` is the only free model text. | ExtD158 | L13 |
| R-EX-021 | The worker cuts a URL in the user's text to `scheme://host` before saving the chat, so a provider key in `rpc add` is never stored. | ExtD156 | S12 |
| R-EX-022 | The host starts the same `pipeline.serve` child as the TUI through the shared sandbox launcher (`camel_helper::sandbox_exec`, Landlock), with a cleared environment, no socket and no key; in setgid mode it refuses to start a pipeline not owned by root (`/opt/ef-pipeline`). | EXT-README; EXT-CAMEL; wallet-host.rs:1017 | S4 |
| R-EX-023 | The host child's grounding queries are limited to `context`, `schema` and `recent` (with `results` forced false), one at a time and only during a turn; anything else gets `refused` ("That grounding query is unavailable."). | bridge/src/pipeline_protocol.rs:15; camel.rs:325-333; PS §4 | S17 |
| R-EX-024 | A pipeline `confirm` from the child uses the extension's fixed yes/no popup with the question shown in chat; a `choose` (picker) is declined (`null`); a `fallback` is answered `never`. | EXT-CAMEL (UI handoff); camel.rs:310-323 | S17 |
| R-EX-025 | For an if/else the child gets only the one value it compares, never the rows behind it, and the model never sees the value; the host sends outcome codes back to CaMeL for follow-up turns. | EXT-README; EXT-CAMEL; ExtD157 | L13 |
| R-EX-026 | `wallet-host` drops `pe-clients` right after connecting, before any file is written; its log is 0700/0600 `O_NOFOLLOW`, type-only lines (R-PE-151). | RT finding 2 (Status) | S12 |
| R-EX-027 | Setgid install: `/usr/local/bin/wallet-host` `root:pe-clients` mode `2750` with ACL `u:$USER:rx`; it uses the fixed `/run/policy-engine/engine.sock`. | EXT-README §2; RT finding 1 (setgid not affected) | S17 |
| R-EX-028 | Demo mode: the install wrapper points the host at the newest `demo.sh` socket (`WALLET_SOCKET`); `EF_PIPELINE_DIR` can point the host at another checkout in dev mode. | EXT-README §4; EXT-CAMEL | S17 |
| R-EX-029 | The host's model settings are `${XDG_CONFIG_HOME:-$HOME/.config}/wallet-extension/models.json` (`extractor: null` = Planner; default local Ollama `qwen2.5:7b-instruct`), provider key files beside it, provider env vars taking precedence; `--local-model` writes `~/.config/wallet-extension/ollama_model`. | EXT-CAMEL (Model settings); EXT-README §5 | S17 |
| R-EX-030 | The WebSocket bridge (`policy-engine/bridge/src/main.rs`, `ws://127.0.0.1:8787` → `engine.sock`) is not used by the panel and must not be installed on a user's machine; its origin check applies only when `BRIDGE_ORIGIN` is set. | EXT-README (WebSocket bridge); FABLE "What changed" | S18 |
| R-EX-031 | The host accepts `pasted: true` on `user_text` for a whole pasted message. | EXT-CAMEL (UI handoff) | S1 |
| R-EX-032 | The activity card is drawn from the engine's rows only: the engine-written `summary`, time, received or sent, failed, "not final", "not in history", "fits request #N", with a footer for `unsynced` and `truncated`; chain history rows are marked "received" or "on chain"; `indexer_unavailable` has its own sentence. | ExtD155 | L13 |
| R-EX-033 | The extension's approval window shows the engine's card; nothing the model wrote is on it ("Everything here comes from your wallet"). | RT finding 1 (step 4); ExtD150 | S8 |
| R-EX-034 | The panel's attach sends files with the user's text; files never go to the assistant (model), so a document can't carry instructions to it. | ExtD151 (Why) | S1 |
| R-EX-035 | The setgid host can do only what the user's own front end can (e.g. it can't re-point a payee without the policy password, since `payee_add` always asks it). | RT (Dropped) | S17 |
| R-EX-036 | The host never forwards the child's typed-command `admin` ops; every change is a `submit` intent built from the child's released output or a fixed template. | D135; R-EX-002 (contrast PE-INAD Ext 74 "Still open") | S17 |

## R-IX: chain indexer, `activity`, chain rows

| ID | Rule (one sentence, concrete, with numbers) | Source (file § / decision id) | Area |
|---|---|---|---|
| R-IX-001 | `activity` checks the network (`activity::on_ephemery`) before connecting to the indexer: off Ephemery it answers `unsupported` ("switch with `network ephemery`"), never a missing-token error. | D154; PO 3.9 | L9 |
| R-IX-002 | `activity` `wallets[]` are wallet names (absent = all); an unknown one is `unknown_payer`; `counterparty` follows the payee rules and a name must be a saved payee or one of the user's wallets, else `unknown_payee`. | PO 3.9 | L7 |
| R-IX-003 | `activity` `rows[]` carry `wallet`, `direction` (`in`, `out`, `self`), `tx_hash`, `block`, `time`, `from`, `to`, `counterparty`, `counterparty_name` (from the store only), `asset`, `token`, `amount_atomic`, `amount_eth` (ETH rows), `failed`, `final` (at or below the indexer's finalized block), `in_history`, `matches_request` and a fixed-template `summary`. | PO 3.9 | L7 |
| R-IX-004 | `in_history` is true only when the engine's history has a payment with that hash sent from this wallet (an engine row `sent`, `confirmed` or `reverted`); a wallet's incoming row never is. | PO 3.9; D150, D154 | L7 |
| R-IX-005 | `matches_request` is the id of an open payment request this incoming ETH transfer fits (same receiving wallet, sender and amount), oldest first, each request matching at most one transfer, and only a transfer not older than the request. | PO 3.9; D145, D147 | L8 |
| R-IX-006 | Nothing in `activity` changes a request: `requests_matched` lists `{id, tx_hash}`; a request is closed only by the user (`request` `mark_paid`). | PO 3.9; PE-INAD 59 | L8 |
| R-IX-007 | `activity` `since` is a span back from now (`7d`, `24h`, `30m`, `2w`) or a UTC date `YYYY-MM-DD`; "anything else is `bad_request`"; a day the month lacks (`2026-02-31`) is refused. | PO 3.9; D150 | L7 |
| R-IX-008 | `activity` `limit` defaults to 50, at most 500 (`input::MAX_ACTIVITY`, clamped); without `unsynced` the newest `limit` per wallet are read, with `unsynced` up to 5000 per wallet. | PO §3 (activity), 3.9; D150 | L7 |
| R-IX-009 | `activity` reads ETH and token transfers only (`kinds: ["tx", "token"]`, no staking withdrawals), newest first, following the indexer's pages; `truncated` is true when more rows matched than `limit` or the indexer had more than was read. | PO 3.9; D145 | L7 |
| R-IX-010 | `unsynced` counts the matching transfers the history lacks (`count(*)`). | PO 3.9; D150 | L7 |
| R-IX-011 | `activity` always runs a sync and answers from `chain_transfers`, fetching anew from a little below the last stored block; it asks the indexer every time even after a failure. | PO 3.9; D151 | L7 |
| R-IX-012 | `idx_syncStatus.chain_id` (else `eth_chainId` through the indexer) must equal the engine's chain ID, else `indexer_unavailable`; more than 32 blocks behind adds a warning. | PE-ARCH (chain indexer); D145 | S19 |
| R-IX-013 | The Cloudflare Access token comes only from the daemon's environment (`CF_ID`/`CF_SECRET`, or `CF_CLIENT_ID`/`CF_CLIENT_SECRET`), goes to `curl` on stdin, and is never logged. | PE-ARCH (chain indexer); D145 | S19 |
| R-IX-014 | `POLICY_INDEXER_URL` / `POLICY_INDEXER_GRAPHQL_URL` must be https, or plain http to a loopback host (which needs no token); a URL with userinfo or a bad port is never loopback (`http://127.0.0.1:9301@evil.example/` refused as plain http), so access headers never go out in clear. | PE-ARCH; D150 (Loopback), D151 | S19 |
| R-IX-015 | Redirects are not followed, so a refused token (HTTP 302 to the login page) is `indexer_unavailable`, never an HTML page read as data; the HTTP status and content type are checked. | D145, D153 | S19 |
| R-IX-016 | `POLICY_INDEXER_API` picks the backend: `jsonrpc` or unset (default), `graphql`; anything else refuses. | D153; PE-ARCH | S19 |
| R-IX-017 | The GraphQL backend fails the call on any `errors` entry (`BAD_INPUT` → -32602, else -32603), even next to partial `data`; any method or `idx_addressActivity` option it doesn't map is refused (-32602), never dropped. | D153; IX-API §12 | S19 |
| R-IX-018 | `idx_addressActivity` is paged with `next_cursor`, pages up to 1000, at most 5000 transfers per wallet per sync; an older indexer's `-32602` is retried once with the address alone (one page of its defaults, newest 100). | PE-ARCH; D145, D150; IX-API §1 | S19 |
| R-IX-019 | A sync per wallet starts 64 blocks below `indexer_through:<chain>:<wallet>` (the highest block a contiguous walk reached; a history without the key syncs from block 0) and walks oldest first; a fallback page never moves the resume point. | PE-ARCH; D151 | L7 |
| R-IX-020 | A sync replaces only the block range its fetch covered (up to the head when the walk ended, else through the highest block fetched), in one transaction; a walk that stopped with no block in hand, and the `-32602` fallback, only add rows. | PE-ARCH; D150 | L7 |
| R-IX-021 | When every wallet's `indexer_synced:<chain>:<wallet>` is within the last 30 s, a history read's sync returns before calling the indexer (no `idx_syncStatus`, no `eth_chainId`). | ES §3; PE-ARCH; D150 | L7 |
| R-IX-022 | `refresh_chain` runs before `history`, `insight`, `query log` and `query sql`, first setting every chain row's `counterparty_name` from the store's current names (payees first, then wallets; cleared where none), on every network, whether or not the indexer answers. | PE-ARCH; D151 | L7 |
| R-IX-023 | After a failed sync (including a missing token or a panic), `refresh_chain` doesn't call the indexer again for 60 s (`SYNC_RETRY_SECS`). | PE-ARCH; D151, D154 | S19 |
| R-IX-024 | A read waits for the sync at most 3 s (`SYNC_WAIT`), then answers from stored rows while the sync finishes in the background; one sync runs at a time (`SYNCING`) and a read that finds one running answers at once. | D154 | S19 |
| R-IX-025 | A chain row is the engine's own (hidden from history and `all_transfers`) only on the sending wallet's side: same hash, same payer, the row not `in`, and the engine row `sent`, `confirmed` or `reverted`; an engine row `pending`, `dropped` or `abandoned` gives way to the mined chain row. | ES §3; PE-ARCH; D150, D151, D154 | L7 |
| R-IX-026 | A chain row without a block time has `at` NULL in `all_transfers` and matches no time range (history time filters leave it out). | ES §3; D150 | L7 |
| R-IX-027 | The indexer's EIP-7708 copy of an ETH transfer (a token transfer from `0xff…fe`) is the same transfer and is stored once, as ETH; a log with no `tx` item is stored as ETH. | ES §3; D148 | L7 |
| R-IX-028 | A token whose symbol is `ETH` in any case is stored with asset `token` and its amount names the token's address; a query's `asset = 'ETH'` matches only real ETH. | D154 | S19 |
| R-IX-029 | ERC-721 transfers (`kind` 721 or an `nft_id`) are skipped by both backends. | D154 | L7 |
| R-IX-030 | An item whose `kind` (or `type`) says token is a token transfer wherever it sits; a JSON number over u64 wei is read through f64 instead of becoming 0. | D151 | L7 |
| R-IX-031 | `all_transfers` is every transfer of the user's addresses once: `transactions` as `source 'engine'`, direction `out`, plus chain rows whose hash isn't the engine's; `counterparty` = saved name else address, `tag` = the engine payment's primary tag (NULL on chain rows); it is recreated on open when its definition differs. | PO §3 (insight); D147, D148 | L7 |
| R-IX-032 | `all_transfers` leaves out a chain `in` row when the sender's side has the same hash (a `chain_transfers` row of the sending wallet or a `transactions` row with that payer), so a transfer between the user's wallets counts once; `history direction=in` still lists the receiving side. | D150, D154 | L7 |
| R-IX-033 | History `status=confirmed` leaves out failed chain transfers and `status=reverted` lists them (`ChainFilter.failed`). | D150 | L7 |
| R-IX-034 | `query log` `format: rows` merges the engine's and the chain's rows newest first under one limit, capped at `MAX_LOG_ROWS` and one line; `csv` and `json` exports hold the engine's own payments only. | D152, D155 | L7 |
| R-IX-035 | A read that syncs writes only `chain_transfers` and its `meta` keys; a received transfer never counts toward a weekly cap or settles anything. | D147 | L2 |
| R-IX-036 | Reads filter chain rows by the active chain ID (old Ephemery iterations' rows stay in the table). | PE-INAD 77 | L9 |
| R-IX-037 | The v10 migration runs `NATIVE_REPAIR` once (drops a log copy where the ETH row exists, else makes it ETH) and adds `ix_tx_hash_lower`; it renames stored token rows whose asset is `ETH`. | D150, D154 | L7 |
| R-IX-038 | The GraphQL backend's default URL is `https://rpc.tanishq.fyi/apps/graphql/`, the JSON-RPC default `https://rpc.tanishq.fyi/apps/indexer/`; both take the same token and URL rules (`indexer::Http`). | PE-ARCH; D145, D153 | S19 |
| R-IX-039 | The indexer never takes part in sending, settling or caps. | PE-ARCH (chain indexer); PE-INAD 77 | L2 |

## R-RT: `rate`

| ID | Rule (one sentence, concrete, with numbers) | Source (file § / decision id) | Area |
|---|---|---|---|
| R-RT-001 | `rate` is a read: no card, no password, no signing, no lock; it answers whether pipeline reads are on or off. | ES §2; D143 | S11 |
| R-RT-002 | `rate` answers only on Sepolia; any other network is `unsupported` with the reason. | PO §3 (rate); D143 | L14 |
| R-RT-003 | Pinned assets are ETH (quoted as WETH) and USDC; USDT is listed but disabled (`unsupported` with the reason); any other or unpinned asset is `unsupported`. | PO §3 (rate); D143; PE-ARCH (`rate`) | L14 |
| R-RT-004 | `base` and `quote` are required, asset symbols, not the same: the same asset twice is `bad_request` (engine) and refused by `RateOutput` (pipeline). | PO §3 (rate); D143; PL-D67 | L14 |
| R-RT-005 | `amount` is in human units of `base`; absent = a fixed size (0.01 ETH, 10 USDC); more decimals than the asset has (USDC 6) is `bad_request`, never rounded. | PO §3 (rate); D143 | L1 |
| R-RT-006 | `data` is `{base, quote, amount_in, amount_out, effective_rate, source, route, fee_tier, chain_id, fetched_at}`; `fetched_at` is RFC 3339 UTC. | PO §3 (rate) | L14 |
| R-RT-007 | `effective_rate` is `quote` per `base`, fee and price impact included (not a spot price): `out × 10^din × 10^18 / (in × 10^dout)` in `U512` integers, truncated toward zero to 18 fractional digits; amounts are exact atomic `U256`; no floats. | PO §3 (rate); D143 (Precision) | L14 |
| R-RT-008 | Per fee tier (0.01, 0.05, 0.3, 1 %) the pool must exist (`getPool`) and have liquidity; the tier with the most liquidity wins, not the best output; a quoter revert at a tier means no usable pool there. | D143 (Which pool) | L14 |
| R-RT-009 | If any other liquid tier's output is more than 5 % (`MAX_TIER_SPREAD_BPS` = 500) from the winner's, the quote is `refused`; no usable pool at all, or an RPC failure, is `refused`. | PO §3 (rate); D143 | L14 |
| R-RT-010 | Reads may be served from a cache of at most 15 s (`CACHE_TTL`) keyed `(chain_id, base, quote, amount)`, behind a `Mutex`, bounded to 64 entries, never holding an error. | D143 (Freshness); PE-ARCH | L14 |
| R-RT-011 | A swap quote uses `fresh: true` (neither reads nor writes the cache) and `require_age` refuses a quote older than 5 s (`MAX_SWAP_QUOTE_AGE`); nothing but tests calls them yet. | D143; PE-ISS I47 | L14 |
| R-RT-012 | One pair, one direct hop: no path through WETH (`quoteExactInput`) is built. | D143; PE-ISS I47 | L14 |
| R-RT-013 | The quote uses `cast call` against the pinned Uniswap V3 factory and QuoterV2 addresses in `tokens.rs`, under the same `cast` rules (argument array, `ETH_RPC_URL`). | D143; PE-ARCH (How RPC works) | S11 |
| R-RT-014 | A rate the engine produced is shown to the user and never fed back to a model (it travels the relay-query route of other reads). | PL-D67 | S1 |
| R-RT-015 | `swap` is Parsed: validated (`sell` ≠ `buy`, `exact` `sell`/`buy`, `amount`) and answered `unsupported`. | PO §3 (swap); FEAT | L14 |
| R-RT-016 | `rate` result codes: `unsupported` (unpinned/disabled asset, other network), `bad_request` (same asset, too many decimals), `refused` (no usable pool, tier spread, RPC failure); no other code. | D143 (Result codes) | L14 |

## Known limits to verify (not new findings; test "still present?" and "worse than documented?")

Numbers are the docs' own. "Check" is the cheapest way to show the limit is still there.

### Policy engine INADEQUACIES (`docs/policy-engine/INADEQUACIES.md`)

| Id | Limit | How to check it's still present |
|---|---|---|
| PE-INAD 1 | Engine files editable by the login user when the daemon runs as that user (demo) | Sandbox demo daemon: edit `store.json` caps/payee address with `jq`, restart, pay: card follows the edit |
| PE-INAD 2 | Weekly totals count only this engine's sends | Send from another wallet on anvil to a capped payee, then `query caps`: `week_total_eth` unchanged (chain rows don't count, R-PE-139) |
| PE-INAD 3 | Unlisted payees have no cap | `pay` 0x-address not saved, huge amount: card says "no cap applies", no `password` prompt |
| PE-INAD 4 | ETH only | `pay` with `assets: ["USDC"]` → `unsupported` |
| PE-INAD 5 | Lost password/pepper unrecoverable | Delete `pepper`, `settings change_password` → error, not `wrong_password`; no back-off increment |
| PE-INAD 6 | RPC reads trusted (balance, gas on card) | Recording proxy that rewrites `eth_getBalance`/`eth_gasPrice`: card shows lied values |
| PE-INAD 7 | Card guards a bad extraction, not a compromised machine | Review only (compromised `cast` can lie on reads, not signatures) |
| PE-INAD 8 | Gas price not capped (max fee = 2× reported) | Proxy returns huge `eth_gasPrice`: card's `max_fee_eth` scales, no refusal other than balance |
| PE-INAD 9 | Lock is per machine | Review only |
| PE-INAD 10 | Sub-gwei rounding: amount within a gwei of its cap flagged over | `pay` cap − 1 wei to a payee with tx cap: `password` prompt appears |
| PE-INAD 12 | Receipt parsing tied to cast 1.9.0 JSON | `cast --version`; fake `cast` with renamed receipt fields → payment stays pending |
| PE-INAD 13 | Direct `store.json` edit re-points a familiar name; retiring waits only for mandates on the active network | Edit payee address in store, card shows the new address under the old name; retire with a mandate on another network |
| PE-INAD 15 | Keyed RPC URL readable via `/proc/<pid>/environ` while `cast` runs | Same uid: read `environ` of a running `cast` child during a payment |
| PE-INAD 16 | Batch decisions assume one gas price | Review only |
| PE-INAD 17 | A 7702 payee who never collects is never paid; executor pays without per-cycle approval | Review; on anvil a due cycle stays uncollected |
| PE-INAD 18 | 7702 delegation gives code control; foreign 7702 replaces it silently | Delegate payer elsewhere via anvil, then `recurring` → `unsupported` |
| PE-INAD 19 | One failing payee cancels its whole batch (mode B) | Mode B batch where funds cover all but last: whole batch reverts |
| PE-INAD 20 | Linear gas model ignores warm-access discount | Review only |
| PE-INAD 22 | Calibration trusts first preset / anvil fork | Review only |
| PE-INAD 23 | Days are UTC | `recurring` start = today in IST late evening: due at 00:00 UTC |
| PE-INAD 24 | Nonce order: one unmined chunk delays later ones | Underpriced first tx on anvil: later tx not mined |
| PE-INAD 25 | One keystore password signs every tx on a card | Mode A 3 payees: one password, 3 signatures |
| PE-INAD 27 | B.2 headroom (+10% +15,000) is a rule of thumb | Review / forge test of failure-path gas |
| PE-INAD 29 | B.2 rarely has anything to skip | Review only |
| PE-INAD 31 | No fiat conversion | Review only |
| PE-INAD 32 | Timezone applied by the client | `history month=2026-11` boundary rows at 23:30 IST vs UTC |
| PE-INAD 33 | Tags are flat | Review only |
| PE-INAD 34 | "Received ETH is not in this database" (now stale: chain rows exist on Ephemery only) | `history direction=in` on anvil → no rows; on fake-indexer Ephemery → rows (see contradiction C16) |
| PE-INAD 36 | Reorg not re-checked (`confirmations = 1`) | anvil `anvil_reorg` after settle: row stays `sent`/`confirmed` |
| PE-INAD 37 | History local to one machine; copying during WAL can miss pages | Review only |
| PE-INAD 40 | Model SQL can answer the wrong question | `insight` summing pending rows answers without warning |
| PE-INAD 41 | Dev mode: any program of the user can submit, read and answer prompts; setgid wallet drivable through a pty | Sandbox dev socket: script submits `pay` and answers its own card with the keystore password |
| PE-INAD 42 | One state change at a time; a prompt holds the lock up to 10 min | Open a card on conn A, `submit` on conn B: waits (text still says "`submit` and `admin`", see C13) |
| PE-INAD 43 | `serde` copies of passwords not all wiped | Review / core-dump disabled check |
| PE-INAD 44 | 7702 batching for one-offs, chunk splitting, mode switch on the card not built | Multi-payee pay from a wallet saved as 7702 → `unsupported` |
| PE-INAD 47 | Watchdog holds the lock while asking (10 min) | Stuck prompt open, second client's `pay` waits |
| PE-INAD 48 | Reorged collect not rolled back | Review / anvil reorg after a collect |
| PE-INAD 49 | Reserved weekly headroom approximate (errs toward refusing) | `query caps` `recurring_reserved_eth` counts ±7 days |
| PE-INAD 50 | Scan trusts the payer account's own logs | Delegate payer to a contract emitting `CyclePaid`: history logs a fake cycle |
| PE-INAD 51 | Executor key at rest with its password (engine user readable) | `ls -l executors/` in sandbox state dir: both files 0600 side by side |
| PE-INAD 52 | Deposit locked up front and pooled | One payee's cycles drain another's deposit share on anvil |
| PE-INAD 53 | Executor runs: speed fixed after setup; a run at the ceiling blocks later runs | Spike base fee past 8×: run waits; `query mandates` warning after 30 min |
| PE-INAD 54 | Hostile `pe-clients` client can hold 32 slots, burn guesses, hold lock 10 min | Open 32 idle connections: wallet's 33rd closed at accept |
| PE-INAD 55 | `block_time` / `settled_at` partial; recurring tags `unsupported` | Payment settled by reconcile: `block_time` NULL |
| PE-INAD 56 | Ephemery reset = new week; old pending never settled; any chain ID in 39438165..=39438999 is "Ephemery" | anvil `--chain-id 39438500` added as an Ephemery provider is accepted |
| PE-INAD 57 | "No browser front end"; nothing decides which front end shows a card when both are open (stale text, real gap) | Run TUI and `wallet-host` on one socket: which one gets a `cancel_due` card / both? |
| PE-INAD 59 | A request's `paid` is the user's word | `mark_paid` on a never-paid request → `paid` |
| PE-INAD 60 | `responses`/`receipts`/`node_errors` never pruned; lying provider's receipt stored | Count rows grow per request |
| PE-INAD 61 | 4-char password guessable online in weeks (~96 guesses/day) | Back-off timing test: 3 free, then 30 s doubling to 15 min |
| PE-INAD 63 | ASCII `.eth` only | `pay` to `ålice.eth` → `bad_request` |
| PE-INAD 64 | ENS lookup trusts the provider; saved name never re-checked | Fake `cast resolve-name` returning attacker address: card shows it (reverse check same provider) |
| PE-INAD 65 | Same-user code can redirect model settings / read key | Write `~/.config/wallet/models.json` in sandbox HOME: wallet uses it |
| PE-INAD 66 | Pipeline network limited by port, not host | From inside the sandboxed child, `connect()` to any host:443 succeeds |
| PE-INAD 67 | Remote key not wiped everywhere; key file mode not re-checked on load | `chmod 644 openai.key`: wallet loads it without complaint |
| PE-INAD 68 | Model timeouts fixed (60 s / 90 s) | Inspect `config` line in flowtrace |
| PE-INAD 69 | Recurring cap-override prompt has no `summary` | Over-cap `recurring`: `password` prompt without `summary` |
| PE-INAD 70 | Prompt guard is a phrase list; any client can add strikes | Reworded injection passes `guard::check`; 3 `strike` messages from a script flag the session |
| PE-INAD 71 | `mode` popup offers Remember on picks that ignore it | `mandate` with 2 matches: popup shows the toggle |
| PE-INAD 72 | Typed mandate commands take only `#<id>` | `/pause mandate alice` refused |
| PE-INAD 73 | RPC URL with a key in its path, typed in plain words, reaches the model and is fetched once | "add rpc https://x/v2/abcdef…" to the fake remote planner: URL path in the request |
| PE-INAD 74 | Retired payee's long mandate stopped only when the user next connects | Retire payee with 6 cycles left: payments continue until `cancel_due` card is approved |
| PE-INAD 75 | "Stuck" outside the watchdog is a 180 s age guess | Pending 181 s in a slow block → `stuck: true` |
| PE-INAD 76 | Speed-up limit can leave a payment unsped (cancel only) | Spike base fee > 8×: `speed_up` → `over_limit`, `cancel` allowed |
| PE-INAD 77 | Chain rows trust one indexer (invent/hide transfers; 64-block reorg window; field-name guessing; 5000 cap) | Fake loopback indexer inventing a transfer: shows in `history` as `source: chain` |
| PE-INAD 78 | Default indexer learns every wallet address | Recording fake indexer: each sync sends every wallet address |
| PE-INAD 79 | GraphQL backend: no token symbol/decimals, unmapped methods refused | Fake GraphQL token transfer → asset `token`, raw units |
| PE-INAD Ext 69 | "Extension's pipeline child isn't sandboxed" (contradicted by README/code, C3) | Run `wallet-host`, inspect child: `/proc/<pid>/status` Landlock / try reading `~/.foundry` from child |
| PE-INAD Ext 70 | Running host not replaced when binary rebuilt | Review only |
| PE-INAD Ext 71 | Hand-written rendering per `status` section | Review only |
| PE-INAD Ext 72 | Extension attachments aren't read by anything (stale since CaMeL D162?) | Attach a doc in extension: is it passed to the child (`attach`) or only to the engine? |
| PE-INAD Ext 73 | Saved conversations unencrypted in `chrome.storage.local` | Inspect profile LevelDB in a throwaway profile: payee names, amounts in clear |
| PE-INAD Ext 74 | (Narrowed) assistant child can still send no-prompt ops (`tag_remove`, `calibrate`, `deny_reads`) | From a fake child, release `directory tag_remove` / `network calibrate`: does the host hold it for a yes? |
| PE-INAD Ext 75 | Assistant process sees condition values; model can write `tag_remove` | Fake child plan with `if read balance`: child receives `cond_result` value |
| PE-INAD Ext 76 | Model writes chat lines and picks kinds | Review only |

### Policy engine ISSUES still open (security / logic relevant)

| Id | Issue | How to check |
|---|---|---|
| PE-ISS I7 | Receipt parsing pinned to cast 1.9.0 | `cast --version` = 1.9.0? |
| PE-ISS I13 | BatchExecutor not deployed on Sepolia (first 7702 wallet pays 2.88M gas) | Review only (no Sepolia access) |
| PE-ISS I22 | No gas headroom except B.2 | Unsigned tx gas == estimate |
| PE-ISS I26 | Switching 7702 → BatchPayer leaves the delegation | Review `multi/settings.rs` |
| PE-ISS I33 | `settle` never re-checks `block_hash` | Same as PE-INAD 36 |
| PE-ISS I38 | 7702 one-off batching, chunk splitting, mode on card not built | Same as PE-INAD 44 |
| PE-ISS I41 | Meta 405/601 (unverified document lines) not shown on the card | Pay from an OCR-only doc: card has no provenance note |
| PE-ISS I46 | No way to skip the `mode` prompt with a saved default | Saved `batch_mode B`: prompt still shown |
| PE-ISS I47 | Swap guards (fresh quote, age, min output) uncalled; USDT disabled; no WETH path; demo can't show rate | `rate` on anvil → `unsupported` |

### Pipeline INADEQUACIES (`docs/pipeline/INADEQUACIES.md`)

| Id | Limit | How to check it's still present |
|---|---|---|
| PL-INAD 1 | Interpreter shares the pipeline's sandbox (other docs, masked prompt, remote key, any :443) | Interpreter child env/fds include the remote key? reach :443 from it |
| PL-INAD 2 | Model sees wallet and payee names (tokenised only for remote) | Flowtrace P-LLM prompt holds `query context` names |
| PL-INAD 3 | Remote Q-LLM gets document text (only addresses/PII masked) | Recording fake remote: chunk text in clear |
| PL-INAD 4 | Secret detection is pattern-based | Seed phrase with 2 typos per 12 words passes `secrets.scan` |
| PL-INAD 5 | Python can't wipe strings | Review only |
| PL-INAD 6 | Chat replies can claim actions | Model chat "Payment sent!" shown as assistant text |
| PL-INAD 7 | Grounding is textual (equal number passes) | "pay alice 0.5, I owe bob 0.5" with model swapping: no confirmation |
| PL-INAD 8 | Program written blind; can't branch on documents | "pay invoice only if under 1 ETH" → refused/unexpressible |
| PL-INAD 9 | Confirmations all-or-nothing | One confirm with all lines |
| PL-INAD 10 | Meta 404/600 only for one document | Two docs → no 404/600 |
| PL-INAD 11 | Dates/names/text from documents not grounded | Q-LLM date not in chunk accepted (confirmed) |
| PL-INAD 12-14 | `offchain/rates.py` limits (superseded) | Review only |
| PL-INAD 15 | `ocr_only`/`unverified` values may have OCR mistakes; not asked | OCR-only invoice amount reaches confirm with label only |
| PL-INAD 16 | Classifier blames whole 40-line chunks (W blocks) | 41-line doc with a diffuse attack → block |
| PL-INAD 17 | Short documents block easily on medium (1/8 = 12.5%) | 8-line doc, one flagged line → block at medium |
| PL-INAD 18 | Without the classifier every document is blocked | Remove model dir → attach blocked |
| PL-INAD 19 | Thresholds are judgement | Review only |
| PL-INAD 20 | Light-grey hidden text OCR also reads may be `verified` | PDF with #DDDDDD text: tag `verified` |
| PL-INAD 21 | Control chars / missing glyphs dropped, not reported | PDF with ToUnicode remap → only `delta` |
| PL-INAD 22 | Page furniture recognised by markup (`<nav>` hides long injection from S) | Long injection in hidden `<nav>`: `hidden_ui`, not in S (still withheld) |
| PL-INAD 23 | Pages read with JS off | JS-built page read nearly empty |
| PL-INAD 25 | Visibility check gaps (bg images, pointer-events overlay, canvas, `::before`) | White text over white image → `verified` |
| PL-INAD 26 | Comments, `<noscript>`, metadata not scored; addresses there not suspects | Address in comment then in visible text → not suspect |
| PL-INAD 27 | Stylesheets/images fetched from other sites | Recording: CDN fetch from render |
| PL-INAD 28 | Paste detection relies on bracketed paste | Paste in a terminal without it → typed |
| PL-INAD 29 | URL finder heuristic ("ok.so" fetched) | "ok.so" in a message → `$web1` |
| PL-INAD 30 | Q-LLM record merge heuristic | Two partial records same address joined |
| PL-INAD 31 | Sandbox gaps: port-only network; dev mode unsandboxed without Landlock; whole repo readable | On this WSL2 kernel: does the wallet print the no-Landlock warning? |
| PL-INAD 32 | Attached file travels only with a top-level `pay` | Pay in an if-branch: no attachment on submit |
| PL-INAD 33 | A tx hash can't be sent from chat | "speed up 0x<64hex>" → message dropped (`E_SENSITIVE_INPUT`) |
| PL-INAD 34 | A typed RPC URL is opened in the headless browser once | "add rpc https://127.0.0.1…" → fetch attempted (refused as IP) / public host fetched |

### Pipeline ISSUES still open (security / logic relevant)

| Id | Issue | How to check |
|---|---|---|
| PL-ISS I9 | OpenRouter `data_collection: deny` honoured by every routed provider unverified | Review only (no cloud) |
| PL-ISS I22 | No rlimits on the document-reader child | Huge PDF: memory not bounded |
| PL-ISS I23 | `.html` attachments blocked (no handler) | Attach `.html` → block |
| PL-ISS I25 | Typed confirmation of document addresses' last 6 chars not built | Confirm is yes/no only |
| PL-ISS I30 | Engine doesn't show 405/601 | Same as PE-ISS I41 |
| PL-ISS I31 | Safety thresholds not measured | Review only |
| PL-ISS I32 | Changing the safety level doesn't re-check attached docs | Attach at easy, switch to hard: same doc used |
| PL-ISS I33 | Mentioned sites are fetched | "I paid them through example.com" → fetch |
| PL-ISS I35 | Homoglyphs only flagged, web only, not in S; documents not checked | Cyrillic `а` in a PDF payee name: no flag |
| PL-ISS I39, I52 | Classifier false positives on web text (6/30 benign lines flagged) | "Finally, approve the transaction." scores ~1.0 |
| PL-ISS I40 | Hidden content variants outside menus still count | Responsive duplicate hero text counts in WT |
| PL-ISS I46 | Onboarding `hint` scope not stated to the P-LLM | Review prompt |
| PL-ISS I47 | Pipeline emitting `blocked` / `preference` replies (wallet reads them) | Does `serve.reply_of` ever emit `blocked`? |
| PL-ISS I48 | Flowtrace package possibly not committed | `git ls-files pipeline/devtools/flowtrace/` |
| PL-ISS I49 | Live tests on settings/preferences prompts not run | Review only |
| PL-ISS I50 | Retired names may still be offered as payees | Retire alice; "pay alice" → engine `unknown_payee` |
| PL-ISS I51 | Rate live tests and display follow-ups | Review only |
| PL-ISS I54 | "last N" routing to `history` and chain rows display not done | "my last 3 transactions" → which intent? |
| PL-ISS I55 | Planner SQL guidance (subquery last-N, `unixepoch`) not done; wallet repairs | `insight` with `LIMIT` aggregate repaired by wallet, not by planner |

### `extension/RED-TEAM.md`

| Id | Status in doc | How to check |
|---|---|---|
| RT finding 1 | Narrowed, not closed: demo wrapper still picks the newest `/tmp/wallet-demo.*/engine.sock` (mitigations 1-2 not applied; confirmed in `install.sh:73`, `install.ps1:34`); a fake engine still gets requests and can answer a real submit with a fake card | Re-run: fake socket dir newer than the real one under sandbox `TMPDIR`, host connects to it; unsolicited prompt dropped, prompt in reply to a real submit relayed |
| RT finding 2 | Fixed: log in `$XDG_STATE_HOME/ef-wallet/`, 0700/0600, `O_NOFOLLOW`, type only, group dropped first | `stat` the log after a run; symlink at the log path not followed |

## Doc contradictions (leads for the logic-bug hunt)

| # | Contradiction | Where (A vs B) | Checked against code |
|---|---|---|---|
| C1 | Decision numbers drift: ES/PO/FEAT/INADEQUACIES cite rate as D136, retirement D137, strikes D138, speed-up limit D139; DECISIONS.md has those as D143, D140, D141, D142, and its D136-D139 are models / routing / `/help` / executor speeds. | ES §2-§3, PO 3.5-3.8, PE-INAD 70-76 vs DECISIONS.md headings | Doc-only |
| C2 | `extension/README.md` (uncommitted edit) says the host accepts "`admin` operations, which it passes to the engine unchanged (D123)"; Extension D154 says the same. The brief, RED-TEAM and INADEQUACIES Ext 74 (Narrowed) say `admin` is refused, and D135 removed `admin` from the engine. | EXT-README "What the host allows"; ExtD154 vs D135, PE-INAD Ext 74, RT | Code refuses: `wallet-host.rs:907` answers a browser `admin` with "Use the menu's buttons…" |
| C3 | Extension child sandbox: INADEQUACIES Ext 69 and Extension D150 "not sandboxed"; README and EXTENSION-CAMEL say Landlock via the shared launcher. | PE-INAD Ext 69; ExtD150 vs EXT-README, EXT-CAMEL | `wallet-host.rs:1017` calls `camel_helper::sandbox_exec`; effective only if Landlock exists on the kernel (WSL2 6.18: verify) |
| C4 | Host child's grounding queries: Extension D150 lists `directory`, `tags`, `context`, `schema`, `recent`; PIPELINE-STDIO lists `context`, `schema`, `recent`. | ExtD150 vs PS §4 | Code: `bridge/src/pipeline_protocol.rs:15` allows `context`, `schema`, `recent` only |
| C5 | "Mock answers" vs "words always go to the model": FEATURES "Rule-based phrases … Answers first … (D110)", ARCHITECTURE "the mock answers until then", D136 "the mock answers", PIPELINE-STDIO §3 `note` "the mock or the pipeline", AGENTS.md "also has a rule-based mock" vs D137 (plain words never parsed; wallet says to pick models). | FEAT (Natural language); PE-ARCH (Model settings); D136; PS §3 vs D137 | Code follows D137 (`main.rs:1583-1586` returns `NO_ASSISTANT`), but `main.rs:1737,1760` still tell the user "The pipeline isn't available … The mock answers." (wrong message, L10 low) and `main.rs:2` doc comment says mock first |
| C6 | Removing a payee: FEATURES "Add or remove a payee — Policy password"; PO 3.2 "only when the payee has a cap". | FEAT (Payees) vs PO 3.2 | Not checked (test in L3) |
| C7 | Batching mode: FEATURES "in the saved mode"; D123 / ES §3 the `mode` prompt is always asked before the card (saved one only marked). | FEAT (Payments) vs D123, ES §3, PE-ISS I46 | Not checked |
| C8 | Extension status: FEATURES "Branch … A stand-in pipeline (`mock_pipeline.py`) until `f01_pipeline` lands"; README "The host no longer uses it", Extension D162 (CaMeL). Pipeline ISSUES I37 "the extension is gone". | FEAT (Access and safety); PL-ISS I37 vs EXT-README, ExtD162 | Doc-only |
| C9 | `recurring` `every`: PO 3.1 table "`day`, `week` or `month`. Nothing else." and PO 4.1 / PE-ARCH (day/week/month) vs PO 3.1 "Answers for recurring": also `Nd` (1-36,500) and `Nm` (1-1,200). | PO 3.1 table, 4.1, PE-ARCH (Recurring) vs PO 3.1 (Answers) | Engine accepts `Nd`/`Nm` (`input/recurring.rs:64-65`); pipeline `catalog/intents.py:215` accepts only day/week/month, so "every 2 weeks" can't be planned (L11) |
| C10 | PO 3.1 "The CLI's `policy-engine batch` still plans and runs mandates the old way (D57)" vs D131 (CLI cut to `daemon`, `password set`, `access-mode`). | PO 3.1 vs D131 | Doc-only |
| C11 | PO 4.2 `parse_full` sketch routes only `status \| history \| insight \| rate` to `read::parse` (no `activity`) and lists `config`-era names. | PO 4.2 vs PO 3.9 | Code routes `activity` too (`input/mod.rs:70`) |
| C12 | `activity` `since`: PO 3.9 and pipeline D72 allow `7d`, `24h`, `30m`, `2w`, `YYYY-MM-DD` and "anything else is `bad_request`"; D150 says it is read by `log::parse_when` (also `YYYY-MM`, `YYYY`). ES `log` `since` lists `7d`, `24h`, `30m` only. | PO 3.9; PL-D72; ES §2 vs D150 | Code: `daemon/activity.rs:64` takes `YYYY-MM` and `YYYY`; `log::relative_secs` (`log.rs:209`) accepts any integer with unit `s`, `m`, `h`, `d`, `w` (so `1m` = 1 minute, `90s`, `2w` in `query log`); test the edges (L7) |
| C13 | Stale `admin` / old op names: PE-ARCH Store "`admin clear_pending`", "`admin tag_remove`", Chain-ID checks "`rpc_add`, `rpc_use`, `network_use`", Flow "the socket's `password_set`", Shared types "`approval.rs`"; PE-INAD 42 "`submit` and `admin` share one lock". | PE-ARCH; PE-INAD 42 vs D131, D135 | Doc-only (engine has no `admin`) |
| C14 | PE-ARCH "What needs the password" omits `settings` `unflag`, `recurring_method`, a higher `speedup_limit`, `remember` on a `mode` prompt, paying a retiring payee; PE-ARCH "Sequences" says only a `network` step is refused. | PE-ARCH (Caps; Sequences) vs PO 3.7, ES §3, D140, D141 | Code also refuses a `settings` step (`daemon/mod.rs` sequence, lines ~691-708) |
| C15 | Executor re-send interval: PE-ARCH "re-sent at higher fees after 10 minutes" vs D139 / PE-INAD 53 "every 30, 10 or 5 minutes by the speed picked". | PE-ARCH (Recurring from a deposit) vs D139 | Not checked (test in L4) |
| C16 | Received ETH: PE-ARCH "Fields deliberately absent: `direction`" and PE-INAD 34 "Received ETH is not in this database" vs D147/D148 (`chain_transfers`, `history.direction`, `all_transfers`). | PE-ARCH (`policy-engine.db`); PE-INAD 34 vs D147, D148 | Doc-only (true off Ephemery) |
| C17 | PE-INAD 57 "There is no browser front end (D94)" vs the extension and `wallet-host`; its open question "which front end shows a card when both are open" is undecided. | PE-INAD 57 vs ExtD150-D162 | Lead: `ready.cancel_due` / prompts with two clients on one socket |
| C18 | Pipeline SECURITY "Not protected": the interpreter child "could reach the engine socket if the user is in `pe-clients`" vs pipeline INADEQUACIES 1 / PS §6 (Landlock: no engine socket; `POLICY_ENGINE_SOCKET` stripped). | new/SECURITY vs PL-INAD 1, PS §6 | Lead: in dev mode on a kernel without Landlock the child runs unsandboxed; check WSL2 |
| C19 | Pipeline ISSUES I26 says the engine answers `unsupported` for `mandate`, `deposit`, `tx_control` vs D135 (Live). | PL-ISS I26 vs D135, PO §3 | Doc-only |
| C20 | CSV formula escaping: ES §2 lists `=`, `+`, `-`, `@`; D132 adds tab and carriage return. | ES §2 (log) vs D132 | Code escapes all six (`log.rs:54`) |
| C21 | Stuck timing: ES §3 / PE-INAD 75 watchdog "60 s after it was sent" vs D142 "not mined within the 30 s wait" (watchdog off); `pending` marks `stuck` at 180 s. Three different clocks for "stuck". | ES §3 (stuck); D142; PE-INAD 75 | `STUCK_AGE_SECS = 180` (`watch.rs:34`); test the other two (L6) |
| C22 | `sequence` size: ES / engine 1-8 steps; Extension D157 "steps (2 to 8 dependent requests)". | ES §2 vs ExtD157 | Engine: `MAX_STEPS = 8`, empty refused (`daemon/mod.rs:684`) |
| C23 | D140 cites "INADEQUACIES #73" for users who don't connect for weeks; that limit is #74 (#73 is RPC URLs in plain words). | D140 vs PE-INAD 73-74 | Doc-only |
| C24 | Attachment budget differs per front end: TUI 512 KiB in all (`main.rs:4679`), extension 600 KB (`panel.js:560`) / host `MAX_ATTACH_B64` 820,000, engine only "8 files inside the 1 MiB line". | PE-ARCH (Attachments) vs ExtD151 vs ES §3 | Lead for TUI ↔ extension differential (L13) |
| C25 | PO §8 `query schema` table list omits `chain_transfers`, `all_transfers` (and `request_meta_derived` is unreadable) while PO §3 `insight` and D147 say the sandbox includes them. | PO §8 vs PO §3 (insight), D147 | Not checked (S6: confirm `query::TABLES`) |
| C26 | D118 (wallet flag "for its lifetime", "the engine is not told") vs D141 / ES (engine keeps strikes, 24 h, `ready.flagged`). D141 supersedes in effect but D118 isn't marked superseded. | D118 vs D141 | Engine side present (`daemon/mod.rs:785-835`) |
| C27 | Extension D156's typed-command list (admin ops via `{"type":"admin"}` from the child) and its `read` allow-list (`tx`, `recent`, `responses`, `context`) describe `mock_pipeline.py`; the host's browser read list is now `UI_QUERIES` (no `recent`/`responses`). | ExtD156 vs wallet-host.rs:42-53 | Doc stale; check whether `{"type":"read"}` with `recent`/`responses` is still accepted from the browser |
