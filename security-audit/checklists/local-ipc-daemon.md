# Local IPC, daemon, OS users and sandbox

Where to look (commit `1933a46f`): `policy-engine/engine/src/daemon/` (now also `settings.rs`,
`activity.rs`, `indexer.rs`, `graphql.rs`), `policy-engine/proto/src/{lib,sql}.rs`,
`policy-engine/engine/src/{caps,policy,password,resolve,store,storage,cast,ens,query,admin,log,rates,tokens}.rs`
(`approval.rs` and `prompt.rs` were removed in D131), `policy-engine/policy/` (Cedar),
`policy-engine/wallet/src/` (now also `guard.rs`, `prefs.rs`, `export.rs`, `trace.rs`),
`policy-engine/bridge/` (`wallet-host` and the WebSocket bridge), `extension/`,
`policy-engine/scripts/`, `extension/native-host/`, `pipeline/serve.py`. Docs:
`docs/ENGINE-SOCKET.md` (version 2), `docs/PIPELINE-STDIO.md`, `docs/PIPELINE-OUTPUT.md`,
`docs/policy-engine/EXTENSION-CAMEL.md`, `extension/README.md`, `extension/RED-TEAM.md`.

Test without root: `policy-engine/scripts/demo.sh` and the cargo integration tests. Items
that need the real `setgid` install can't be run here; review them in the script and code,
and mark what could not be run.

| ID | Item | Verdict | Evidence |
|---|---|---|---|
| **SOCK** | **`engine.sock`** | | |
| SOCK.1 | Socket mode, owner and group; who can connect in `dev` vs `setgid` mode | | |
| SOCK.2 | `dev` mode: any program the user runs can connect. What can it do without the user (reads, prompts, admin ops)? | | |
| SOCK.3 | Approver identity from `SO_PEERCRED` only: can another process answer a prompt opened for the wallet? | | |
| SOCK.4 | Two clients at once: can one answer, cancel or race the other's prompt or lock? | | |
| SOCK.5 | Framing and parsing: 1 MiB lines, unknown fields, duplicate keys, deep nesting, invalid UTF-8, id rules | | |
| SOCK.6 | `stale` window (600 s old, 60 s ahead): replaying a captured request inside the window | | |
| SOCK.7 | 32-connection limit and 10 s write timeout: can a client starve the wallet? | | |
| SOCK.8 | Version 2: an old `admin` message or `hello.version: 1` is refused cleanly; nothing of the removed admin path is still reachable | | |
| SOCK.9 | `strike`: any dev-mode client can send it; what a flagged session blocks; flag survives restart (`ready.flagged`); `unflag` needs the policy password; can strikes be used to deny service or to phish the policy password? | | |
| SOCK.10 | `mode` prompt: `remember` saves a default only behind the policy password; a picker reuse (mandates, stuck txs) ignores `remember`; can a client answer with a code not in `options[]`? | | |
| SOCK.11 | `ready.cancel_due[]` and the retiring-payee `password` prompt: can a client make the front end open cancel cards or password prompts that the engine did not ask for? | | |
| **PIPE** | **Wallet ↔ pipeline child** | | |
| PIPE.1 | Can the child send a message the wallet treats as more trusted than it is (a `ui show` that looks like a card, a `reply` that skips a card)? | | |
| PIPE.2 | `query` relay: only `context`, `schema`, `recent`(results false) reach the engine; everything else is `refused` | | |
| PIPE.3 | `reply` fields the wallet fills vs fields the pipeline set; can the pipeline pre-set a field the wallet should own (`requested_at`, meta 102/105, 200-202)? | | |
| PIPE.4 | `attach` map: can the child name a file outside the session dir or swap which file goes with which request? | | |
| PIPE.5 | `config`: remote key in the child's memory; does it reach logs, `pipeline.log`, tracebacks or a remote model? | | |
| PIPE.6 | Child environment: cleared, only listed variables (plus `FLOWTRACE=1` in dev mode); `-I` isolation; `PR_SET_DUMPABLE` set first | | |
| PIPE.7 | New reply shapes: `blocked` (strike, 200 chars) and `preference` (staged only, ≤ 64 chars, no `://`, never in `steps`/`plan`, never sent to the engine) | | |
| PIPE.8 | Child crash and restart: the message is not re-run (D137); no state from the dead child leaks into the next turn | | |
| **LL** | **Landlock sandbox** | | |
| LL.1 | Is Landlock really applied on this kernel (WSL2)? If not, record it: dev mode runs the child unsandboxed | | |
| LL.2 | Write access only to the session dir, `/dev/shm`, `/dev/null` | | |
| LL.3 | TCP by port, not host (INADEQUACIES 66): exfiltration to any host on 443 from the child | | |
| LL.4 | Reads: can the child read keystores, `models.json`, `store.json` or other users' files? | | |
| LL.5 | Chromium (Playwright) inside the sandbox: a hostile page reaching the network or the filesystem | | |
| LL.6 | The child that `wallet-host` starts: is it under the same Landlock launcher (`camel_helper::sandbox_exec`), or unsandboxed as INADEQUACIES Extension 69 says? | | |
| LL.7 | Web reader: validated addresses pinned against DNS rebinding, compressed bodies refused (pipeline D73) | | |
| **ENG** | **Engine logic** | | |
| ENG.1 | Name resolution: homoglyphs, case, whitespace, duplicates, payer vs payee, ENS name vs saved name | | |
| ENG.2 | Per-payment caps and weekly caps: window edges, timezones, per chain ID, splitting into many payments, batch, recurring, speed-up and cancel | | |
| ENG.3 | Policy password: 4+ characters with a pepper; brute force over the socket, rate limits, timing, where the pepper lives | | |
| ENG.4 | Which ops need the policy password and which don't; anything that loosens safety without it | | |
| ENG.5 | Cedar: default-allow paths, missing entities, schema gaps, any evaluation error that does not end in deny | | |
| ENG.6 | `insight` / `query sql`: read-only sandbox escapes, `ATTACH`, pragmas, functions, very slow queries | | |
| ENG.7 | `store.json` and SQLite: permissions, races between check and use, tampering by the user's own processes | | |
| ENG.8 | Attachments stored by content: path traversal in `filename`, size limits, type confusion | | |
| ENG.9 | `wallet` intent (`payer_add` was an admin op, removed in D135): keystore file handling, 8 KiB limit, name rules | | |
| ENG.10 | The password table after D135: every `settings` / `preferences` / `directory` / `network` / `tx_control` / `mandate` / `deposit` action asks exactly what PIPELINE-OUTPUT 3.7-3.8 says; `settings` refused as a `sequence` step | | |
| ENG.11 | Payee retirement: `retired`, `cancelDue`, `retiring` in `store.json`; a retired name refused, its address flagged; tampering with those fields | | |
| ENG.12 | `query log` exports (`csv`/`json`): formula escaping, 1000-row cap, one-line limit, `truncated` honest | | |
| ENG.13 | `engine_proto::sql` refusals and the `all_transfers` / `chain_transfers` tables inside the read-only sandbox | | |
| ENG.14 | Engine command line reduced to `daemon`, `password set`, `access-mode` (D131): nothing else reachable | | |
| **SIGN** | **Approval and signing** | | |
| SIGN.1 | Card built from resolved data only; any model text, payee-chosen text or ENS text on it | | |
| SIGN.2 | What is signed equals what the card showed (amount, unit, payee address, network, calldata, value, gas) | | |
| SIGN.3 | `sign.rs`: the key is decrypted only there and wiped after; no copy in logs, panics or core dumps | | |
| SIGN.4 | `cast` invocation: argument injection, environment, `--private-key` never used | | |
| SIGN.5 | Network pin: chain ID checked before every send; a provider that lies after the check | | |
| SIGN.6 | Nonce handling, speed-up and cancel: can a cancel or speed-up send something different? | | |
| SIGN.7 | Executor key for deposit-paid mandates: where it lives, how it's protected, what it can sign | | |
| SIGN.8 | Speed picked on the card (`economy`/`normal`/`express`) and `speedup_limit`: what is signed matches the pick; `over_limit` signs nothing; cancels uncapped | | |
| SIGN.9 | Over-cap `password` prompt's `summary` card and the `mode` prompt's estimates match what the following `approve` card and the signed transactions carry | | |
| SIGN.10 | Executor re-sends: interval by speed, 2x/4x/8x ceiling, never above 0.5% of the ETH paid | | |
| **SETUP** | **Install and service** | | |
| SETUP.1 | `setup-engine-user.sh`: file modes, ownership, `/opt/ef-pipeline` root-owned copy, setgid binary | | |
| SETUP.2 | systemd unit hardening (`ProtectSystem`, `NoNewPrivileges`, capabilities, `PrivateTmp`) | | |
| SETUP.3 | `/etc/policy-engine/env`: RPC URLs with API keys, the indexer's `CF_ID`/`CF_SECRET`, permissions | | |
| SETUP.4 | Native-host install: `install.sh` / `install.ps1` / `check-id.sh` (what they write, modes, `allowed_origins`, the demo wrapper's socket lookup); `wallet-host` installed `2750` with an ACL | | |
| **HOST** | **Native host `wallet-host` and the extension** | | |
| HOST.1 | Browser message allow-list: `hello`, `query` (`UI_QUERIES` only), `answer`, `reset`, `action`, `read`, `user_text`; `submit`, `sequence`, `admin` refused | | |
| HOST.2 | `action` buttons: every template that becomes a `submit` without the pipeline or the gate, its argument checks, and what the engine then asks (confirm, password, card) | | |
| HOST.3 | The host's own held confirm (`hold_open`): only a user answer from the approval window releases it | | |
| HOST.4 | `prompt_allowed` and the `prompts` set: a browser can answer only prompts for the host's open request; unsolicited engine prompts dropped (RED-TEAM finding 1, mitigation 3) | | |
| HOST.5 | Socket choice: `WALLET_SOCKET` and the demo "newest `/tmp/wallet-demo.*`" lookup; ownership checks (RED-TEAM finding 1, mitigations 1-2) | | |
| HOST.6 | `stamp()`: the host owns `requested_at` and meta; `config` → `directory` rewrite; nothing from the browser or child overrides them | | |
| HOST.7 | Group dropped before any file is created; the log 0600, `O_NOFOLLOW`, types only (RED-TEAM finding 2) | | |
| HOST.8 | Size limits: `MAX_FROM_CHROME` 1 MiB, `MAX_TEXT` 4000, 8 attachments / `MAX_ATTACH_B64`; malformed frames | | |
| HOST.9 | Service worker: `trusted()` sender and URL checks, no `onConnectExternal`, only the approval window forwards answers; another extension or a web page can't reach it | | |
| HOST.10 | Extension pages: CSP, `textContent` rendering, link patterns; no XSS or spoofed card from engine, model, indexer or file-name text | | |
| HOST.11 | Saved conversations in `chrome.storage.local`: no passwords, keys or file contents; a restored chat re-runs nothing | | |
| HOST.12 | WebSocket dev bridge (`bridge/src/main.rs`): origin check when `BRIDGE_ORIGIN` is unset; what a web page can do through it; nothing installs or starts it | | |
| **GUARD** | **Wallet prompt guard** | | |
| GUARD.1 | `guard::check` refusals and model `blocked` replies each send one strike; the extension path does the same or says it doesn't | | |
| GUARD.2 | An attacker's document or page causing `blocked` replies to flag the honest user's session | | |
