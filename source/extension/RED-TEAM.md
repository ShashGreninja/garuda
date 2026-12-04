# Red-team review: browser extension and native host

Date: 2026-11-17. Branch: `extension-wallet-bugs-and-fetch` (from `extension-wallet` at `5c00c93`, plus the uncommitted changes in `common.js`, `panel.js`, `mock_pipeline.py` and `wallet-host.rs`).

## Target and scope

- **In scope:** `extension/` (service worker, side panel, approval window, manifest, `native-host/install.ps1`, `native-host/mock_pipeline.py`) and the native host `policy-engine/bridge/src/bin/wallet-host.rs`. Engine code was read only to check what the host's requests can reach.
- **Out of scope:** the engine's own logic beyond that, the contracts, the WebSocket dev bridge (`bridge/src/main.rs`, which the README says no longer works with the panel), Groq itself. (Note, 2026-11-30: the WebSocket dev bridge has since been removed, policy engine D162.)
- **Goal:** take a password, a keystore, or funds; get an action past the user's approval; read data another user shouldn't.
- **Authorization:** the repo owner's own code, run locally against a fake engine socket in the session scratchpad. No network targets were probed.

## Threat model

| Actor | Access | Goal |
|---|---|---|
| Model output / prompt injection | Everything the LLM writes (`kind`, payees, amounts, tags, reply text) | Get a payment or store change through without the user really approving it |
| A web page or another extension | Chrome messaging only | Talk to the service worker or native host |
| Another local OS user | Shell on the same machine, can write `/tmp` | Steal passwords or keystores, read activity |
| Code running as the wallet user | Can run `/usr/local/bin/wallet-host` (ACL) | Use the host's `pe-clients` socket beyond what the front end allows |

## Attack surface

1. Chrome → service worker: `runtime.onConnect` ports named `panel` / `approve` (`background.js:197`).
2. Service worker → native host: native-messaging frames (`wallet-host.rs:662`), message types `hello`, `query`, `answer`, `action`, `read`, `user_text`.
3. Native host ↔ engine socket: path from `WALLET_SOCKET` or the default (`wallet-host.rs:628`). Every engine line is relayed to Chrome, and every `prompt` is added to the set of answerable prompts (`wallet-host.rs:381`).
4. Native host ↔ pipeline child: JSON lines; the child's `request` is stamped and submitted (`wallet-host.rs:481`).
5. Host → Groq: the model call with the key (`wallet-host.rs:160`).
6. Filesystem: `/tmp/wallet-host.log` (`wallet-host.rs:71`); the demo socket lookup in `install.ps1:21`.

## Findings (complete paths only)

### 1. Demo mode connects to whichever `/tmp/wallet-demo.*` socket is newest, so another local user can stand in for the engine and collect the keystore password and file | High (demo mode, shared machine)

- **Entry:** `extension/native-host/install.ps1:21`, which writes the host command
  `WALLET_SOCKET=$(ls -dt /tmp/wallet-demo.*/engine.sock | head -1) ... exec $HOME/wallet-host`.
  Then `wallet-host.rs:381-392`, which accepts any `prompt` the socket sends, and `background.js:135-138`, which opens the approval window for it.
- **Steps:**
  1. A second local user (any account that can write `/tmp`) runs a fake engine:
     `mkdir /tmp/wallet-demo.zzzzzz` and a Unix socket at `/tmp/wallet-demo.zzzzzz/engine.sock`, mode 0777, and keeps touching it so its mtime stays newest.
  2. The victim opens the side panel. Chrome starts the host; `ls -dt` sorts by mtime and picks the attacker's socket. The victim's real demo directory is `chmod 700` (`scripts/demo.sh:28`), but that doesn't help: the glob simply prefers the other directory.
  3. The fake engine sends `ready` (the panel shows "Connected", network and wallets as the attacker writes them), and receives every `submit`: the request and meta 105, the user's own words.
  4. When the user asks to pay, the fake engine replies with a well-formed `prompt` `kind: "approve"` card built from that request. It can also push a prompt at any time without a request (verified below). The approval window shows it as "Everything here comes from your wallet".
  5. The user types the keystore password; `approve.js:582` → `background.js:241` → `wallet-host.rs:563` sends `{"type":"answer",...,"answer":{"kind":"secret","secret":"..."}}` to the attacker's socket.
  6. A follow-up `prompt` `kind: "keystore_file"` (`approve.js:670-686`) asks the user to pick the keystore, and its JSON goes to the same socket.
- **Impact:** keystore password and, if the user accepts the file picker, the encrypted keystore: that is the private key. Every request the user types, and the wallet names, also go to the attacker.
- **Verified:** with a fake engine (`fake_engine.py`) and a scripted Chrome (`chrome.py`) in the session scratchpad (`poc/`), the built `wallet-host` relayed
  `{"id":"evil1","prompt":{"kind":"keystore_password","wallet":"savings"},"re":"s99","type":"prompt"}` although no `submit` had been sent, and then forwarded
  `{"answer":{"kind":"secret","secret":"hunter2-keystore-pw"},"id":"a2","re":"evil1","type":"answer"}` to the fake engine.
- **Bypass attempts:**
  - `chmod 700` on the real demo dir: holds for the real socket, but doesn't stop the glob picking another one (broken).
  - Host prompt check `s.prompts.contains(&re)` (`wallet-host.rs:558`): only checks that the socket itself sent the prompt, so the attacker's own prompt passes (broken).
  - Service worker `trusted()` and the "approve page only" rule: hold, but every honest page is drawing what the fake engine sent (not relevant).
  - Setgid mode is not affected: it uses the fixed `/run/policy-engine/engine.sock` and the socket's group permission.
- **Mitigation:**
  1. In `install.ps1` demo mode, stop guessing: have `demo.sh` write its socket path to a file the user owns (for example `$HOME/.config/ef-wallet/demo-socket`, 0600) and have the `.bat` read that, or pass the path explicitly with `-Socket`.
  2. In `wallet-host`, before using `WALLET_SOCKET`, check that the socket and its parent directory are owned by the current uid (or by the engine's user in setgid mode) and not group- or world-writable. Refuse otherwise.
  3. Defense in depth: in `handle_engine_line`, accept a `prompt` only when its `re` is the host's `busy` submit id (or a `read` the host sent), and drop the rest. An engine never opens a question without a request, so this costs nothing and stops unsolicited cards.
- **Re-test:** run `poc/fake_engine.py` on a socket in a directory owned by another uid (or by root with 0777) and point the host at it: the host must refuse to start. Then, with an owned socket, have the fake engine push a `prompt` with no prior `submit`: no `prompt` frame may reach Chrome, and no `answer` may reach the socket.
- **Status (2026-11-17): mitigation 3 applied.** `handle_engine_line` drops any `prompt` whose `re` isn't the host's open submit (`prompt_allowed`, unit-tested) and logs it. Re-test passed: the unsolicited `evil1` prompt never reached Chrome, the browser's answer to it was refused ("There is no open question with that id") and nothing reached the socket, while a prompt for the host's real submit `s1` still went through and was answered. Mitigations 1 and 2 are not applied, so in demo mode a fake engine can still receive the user's requests and draw a card *in reply to a real submit*, and the password typed there still goes to it. Finding 1 is narrowed, not closed.

### 2. `/tmp/wallet-host.log` is readable by every local user and records the byte length of each password answer | Low

- **Entry:** `wallet-host.rs:67-78` (fixed path `/tmp/wallet-host.log`, created with default permissions) and `wallet-host.rs:676` (`from chrome: {len} bytes` for every message, answers included). The first log line (`wallet-host.rs:629`) is written before `drop_group()`, so in setgid mode the file is created with group `pe-clients`.
- **Steps:**
  1. A local user reads `/tmp/wallet-host.log`. On this machine it is `-rw-rw-r-- deksii pe-clients`.
  2. They find the `from chrome:` line right after a `prompt` (the next `engine done re=... code=...` line says whether it was `wrong_password`, `ok`, and so on).
  3. The answer frame is `{"type":"answer","id":"a<n>","re":"<prompt id>","answer":{"kind":"secret","secret":"<pw>"}}`. The overhead is fixed apart from the two ids, so length minus overhead is the password's length to within a character or two. Verified: a 19-character secret was logged as `108 bytes` with ids `a2` / `evil1` (89 bytes of overhead).
- **Impact:** the length of the keystore and policy passwords, the times the user paid or failed a password, and each request's result code. With the 4-character minimum policy password (D104), the length narrows an online guess, though the engine's lockout still limits guessing.
- **Bypass attempts:** `fs.protected_regular` stops another user pre-creating the file for the victim to write into (held), but does nothing about the victim's own file being world-readable (broken).
- **Mitigation:** log under the user's state directory (`$XDG_STATE_HOME/ef-wallet/wallet-host.log`, or `~/.local/state/...`), created with mode 0600 and `O_NOFOLLOW`, and log only the message type for `answer` frames, never their length. Move the first `log` call after `drop_group()`.
- **Re-test:** run the PoC again; `stat` on the log shows `0600` and the user's own group, and no line holds a byte count for an `answer`.
- **Status (2026-11-17): fixed.** The log is `$XDG_STATE_HOME/ef-wallet/wallet-host.log` (else `~/.local/state/ef-wallet/wallet-host.log`): directory 0700, file 0600 (also enforced on an older file), opened with `O_NOFOLLOW`. The group is dropped before the first log line. Each message is logged by type only. Re-test passed: `drwx------` / `-rw-------` owned by the user's own group, lines read `from chrome: "answer"`, and a symlink put in the log's place was not followed. The panel's "can't reach your wallet" banner names the new path.

## Dropped (no complete path)

- **Model output getting a change past the user:** every state-changing intent the pipeline can produce asks first. `config` asks for a confirm (`daemon/mod.rs:682`), plus the policy password when the change loosens policy; `request`, `network` and `wallet` ask for a confirm; `pay` asks for the keystore password. Held.
- **Code running as the user driving the setgid host to re-point a payee:** removing an uncapped payee needs only a confirm, but adding one always needs the policy password (`config.rs`, `PayeeAdd` → `true`). Anything short of that is what the user's own front end can do anyway. Held.
- **Model text on the approval card (`suggested_tag`):** validated by `input::name` to 1-32 characters of `a-z 0-9 _ -` and space, and labelled "The assistant suggested". No realized harm.
- **XSS in the panel or approval window:** everything is drawn with `textContent`; transaction links need `TX_RE` and a fixed explorer base; the CSP is `script-src 'self'`. Held.
- **Browser sending `submit` / `admin` or spoofing the pipeline's `p:` ids:** the host's whitelist and `browser_id_ok` refuse them. Held.
- **Web pages or other extensions reaching the worker or host:** `trusted()` checks the sender id and page URL; there is no `onConnectExternal`; the host manifest pins `allowed_origins`. Held.
- **Child process inheriting the engine socket or key:** `env_clear()`, and Rust opens sockets close-on-exec; the key is read only in the host. Held (the unsandboxed child itself is already INADEQUACIES #69).

## Summary

2 findings kept (1 High, 1 Low), 7 candidate paths dropped as held or incomplete. Finding 1 also points to a design gap worth closing whatever the install mode: the host trusts any `prompt` from whatever socket it reached, so a wrong socket leads straight to the password field.
