# S16 extension, S17 native host, S18 WebSocket bridge, S21 TUI front-end features — DEFENSIVE REVIEW (code reading only; nothing in this file was executed as an attack)

> **REVIEW-ONLY.** Every item below comes from reading code and docs at 1933a46f. None was
> demonstrated by a test. Treat each as a lead to confirm, not a confirmed finding.

The only things run were read-only helpers, labelled `tool-run`:
- `tool-run`: `cd policy-engine/bridge && flock /tmp/pentest-cargo.lock cargo test -j 4` → `bridge` 0 tests, `wallet-host` 28 passed, integration 1 passed, 0 failed.
- `tool-run`: `grep` over the repo (excluding `security-audit/`) for `8787`, `BRIDGE_ORIGIN`, `bin/bridge` → no installer, script, unit or doc step starts or installs the WebSocket bridge.
- `tool-run`: `grep -n is_control` in `~/.cargo/registry/src/*/ratatui-core-0.1.2` → `buffer/buffer.rs:351` and `text/span.rs:314` drop every grapheme holding a control character before it reaches the terminal.

## Red-team procedure (review mode)
Target/scope: In: `extension/*.js`, `extension/manifest.json`, `extension/*.html`, `extension/native-host/{install.sh,install.ps1,check-id.sh}` (S16, SETUP.4); `policy-engine/bridge/src/bin/wallet-host.rs`, `bridge/src/camel.rs`, `bridge/src/pipeline_protocol.rs` (S17); `policy-engine/bridge/src/main.rs` (S18); `policy-engine/wallet/src/{main.rs,pipeline.rs,reply.rs,prefs.rs,models.rs,export.rs,trace.rs,helper.rs}` for the slash parser, raw `/{json}`, preference staging, model key files, exports, clipboard, terminal escapes and FLOWTRACE (S21). Engine code was read only to learn what each host request makes the engine ask (`daemon/{net,settings,request,recurring,wallet,mod}.rs`). Out: the pipeline's own gate/planner (S1-S3), Landlock effectiveness (S4), engine logic (S5-S7), signing (S8). Goal: check that the front ends' documented controls exist as described. Authorization: authorized audit of our own repo, local sandbox only; defensive review mode, no attack executed.
Threat model: Actors from THREAT-MODEL.md narrowed to these surfaces: T5 a web page the user visits (no messaging path to the extension; can open a WebSocket to loopback with its real Origin); T6 another installed Chrome extension (can set any `chrome-extension://` Origin it owns; `chrome.runtime.connect` to our ID); T7 another local OS user (writes `/tmp`, connects to TCP loopback); a program running as the user (can exec the setgid `wallet-host`, can paste into the terminal); prompt-injected model output (text the pipeline child returns, requests it releases); a compromised pipeline child process. Goals: a password or key, a state change without the user's informed say-so, the user's data to another party, the wallet front end stuck or misleading.
Attack surface: Entry points: worker `chrome.runtime.onConnect` (`extension/background.js:318-328`, sender check `:310-316`); approval answers (`background.js:387-396`); native-messaging frames into `wallet-host` (`wallet-host.rs:988-1007`, dispatcher `:799-947`); engine lines into the host (`wallet-host.rs:750-797`); pipeline child messages into the host (`camel.rs:292-377`); socket choice (`wallet-host.rs:951`, `install.sh:71-75`, `install.ps1:34`); WebSocket handshake and frames (`bridge/src/main.rs:38-98`); TUI input (`wallet/src/main.rs:1402-1576`, `pipeline.rs:518-544`), paste (`main.rs:1029-1071`), clipboard (`main.rs:4424-4456`), exports (`export.rs:33-96`), model files (`models.rs:128-322`). Trust boundaries (checklists/stride.md): B17 web pages/extensions → worker; B18 worker ↔ host; B19 host → engine.sock; B20 host ↔ pipeline child; B21 page/process → WebSocket bridge → engine.sock; B24 front ends → local files.

Scope covered: read in full `wallet-host.rs`, `camel.rs`, `pipeline_protocol.rs`, `bridge/main.rs`, `background.js`, `approve.js`, `install.sh`, `install.ps1`, `check-id.sh`, `manifest.json`, `export.rs`, the relevant parts of `panel.js`, `menu.js`, `common.js`, `icons.js`, `helper.rs`, `models.rs`, `prefs.rs`, `reply.rs`, `pipeline.rs`, `main.rs`, `trace.rs`; docs `extension/README.md` (working-tree copy), `extension/RED-TEAM.md`, `EXTENSION-CAMEL.md`, Extension D150-D162, PE-INAD 41, 70, 73, Extension 69-76.

## Review items

### DR-EXT-1: The panel's prompt history keeps every typed message in `localStorage` unredacted, so an RPC URL's API key is stored after all
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: high
- Severity if confirmed: low
- Control or rule: R-EX-021 / Extension D156: "the worker cuts a URL in the user's text to `scheme://host` before saving the chat, so a provider key in `rpc add` is never stored or sent to a model." Extension D152: a record never holds a password, file content or raw engine data.
- Code evidence: the worker redacts only its own copy: `extension/background.js:351` `pushEvent({ t: "user", text: hideUrls(text), ...})`. The panel separately saves the raw text before sending: `extension/panel.js:544` `remember(text);` and `panel.js:501-506` `promptHist.push(text); ... localStorage.setItem("promptHistory", JSON.stringify(promptHist));` (last 50 messages, never cleared by "clear all", which removes only `sessions_v1` and `ev_*`, `background.js:141-142`).
- Why it fails: the URL cut is applied to the conversation record only; the up-arrow history in the panel's origin storage holds the same text verbatim, including `https://…/v2/<key>`, and survives "Clear all conversations".
- Consequence if confirmed: an RPC provider key typed in the panel sits in plain text in the browser profile (LevelDB under the extension's origin) indefinitely; anyone with profile access reads it. Not a wallet key; a paid-provider credential.
- Already documented?: no (Extension 73 covers saved conversations and says URLs are cut; it doesn't mention `promptHistory`).
- Test that would confirm it: in a throwaway headless Chromium profile under a sandbox `HOME`, load the unpacked extension, type `add rpc sepolia mine https://example.invalid/v2/SECRETKEY123` in the panel, then read `localStorage.promptHistory` of `chrome-extension://efbnkdiacejkfegcmcagkbiaeofljflh` (or the profile's `Local Storage/leveldb`) and assert `SECRETKEY123` is absent; also press "Clear all" and re-check. Static alternative: a jsdom unit test of `remember()`.
- Minimal fix: apply the same `hideUrls` (move it to `common.js`) inside `remember()`, or don't store messages containing `://`; clear `promptHistory` in "Clear all".

### DR-EXT-2: Saved conversations store whole engine frames (`done.data`, prompts), not only what was drawn
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: medium
- Severity if confirmed: low
- Control or rule: Extension D152 / R-EX-014: "A record is what the user saw (messages, cards, file names), never a password, file content or raw engine data."
- Code evidence: `extension/background.js:252` `pushEvent({ t: "host", m });` for every `prompt`, `:258` for every `done`, `:270` for `assistant`/`notice`/`submitted`; `pushEvent` saves the event as is (`:157-170`, `flush` `:67-71` writes `ev_<id>` to `chrome.storage.local`). `m` is the host's relay of the engine line (`wallet-host.rs:788` `to_chrome(&m)`), so `done.data` (status wallets with addresses and balances, history rows, `activity` indexer rows, `insight` columns and rows) is stored verbatim, up to 300 events per chat (`EVENTS_MAX`) with no limit on chats.
- Why it fails: the record is the raw engine answer, including fields the panel never draws, not a rendering of the card.
- Consequence if confirmed: more of the user's financial data (all wallet balances and addresses, full SQL results, chain-indexer rows) persists unencrypted in the profile than Extension 73 describes; no password is stored (answers never pass through `pushEvent`).
- Already documented?: partly: PE-INAD Extension 73 (unencrypted conversations, "the cards they saw"); the raw-frame part contradicts D152.
- Test that would confirm it: drive the panel in a sandbox headless profile (or unit-test `onHost` with a fake port) with a `done` carrying `data:{"wallets":[...],"extra":"CANARY"}`; read `chrome.storage.local` `ev_<id>` and look for `CANARY`.
- Minimal fix: store a reduced event (`type`, `code`, `message`, and only the fields `cards.js` draws), or document that raw answers are kept.

### DR-EXT-3: On a disconnect with any prompt open, the panel says "Nothing was sent", also when a payment already went out
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: medium
- Severity if confirmed: low
- Control or rule: Extension D158 / R-EX-020: "Only the engine's `done` (and its card) is reported as success"; the panel must not state an outcome it doesn't know (D152: "never says a check passed").
- Code evidence: `extension/background.js:226-230` `const hadPrompt = !!state.prompt; ... if (hadPrompt) pushEvent({ ..., text: "The connection to the wallet closed, so the open approval ended. Nothing was sent." })`. `state.prompt` is any open prompt (`:251`), including a `stuck` prompt (asked about a transaction already broadcast, `approve.js:290-297`) and the second card of a `sequence` or plan whose first payment was already signed and sent (`camel.rs:426-451`, `:651-674`).
- Why it fails: the sentence asserts an outcome for the whole request from the state of the last prompt only.
- Consequence if confirmed: the user is told nothing was sent after a payment was sent (or while a stuck one is still pending) and may pay again.
- Already documented?: no (noted only as a cross-lead from L10-L13 in PROGRESS.md).
- Test that would confirm it: with `ExtHost` and a fake engine, run a two-step sequence; approve step 1 (engine `done` for the step, `prompt` for step 2), then kill the host; feed the worker the same frames in a unit harness and check the notice text. Or a fake engine sending a `stuck` prompt, then closing.
- Minimal fix: say "The connection closed while a question was open. Check history before trying again." unless no `submitted` step has completed in this turn.

### DR-HOST-1: Menu admin ops reach the engine with no meta 102/105 (only `requested_at`)
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: high
- Severity if confirmed: low
- Control or rule: Extension D150 / R-EX-007: "The host builds every request from a template or from the pipeline child's output, and stamps `requested_at` and meta 102/105 itself."
- Code evidence: `wallet-host.rs:664-725` `admin_request` builds `mandate`/`deposit`/`tx_control`/`preferences`/`directory`/`network` requests and ends with `request["requested_at"] = json!(now()); Ok(request)` — no `meta`. `admin_open` (`:728-748`) sends it as is. Only `action_request` results go through `stamp` (`:899`). (Pipeline-released requests are the separate tested bug B-L13-1.)
- Why it fails: the mandate, deposit, batch mode, watchdog, tag/rpc ops from the menu carry no provenance channel ("extension") or prompt text.
- Consequence if confirmed: the engine's stored request/response records for these ops have no meta 102, so the audit trail can't tell a menu button from another client; no direct money impact.
- Already documented?: no (B-L13-1 covers the pipeline path only).
- Test that would confirm it: `ExtHost` against the sandbox daemon: send `{"type":"action","id":"x1","action":"mandate_pause","args":{"payer":"savings","id":1}}`, decline the card, then `query sql` (from the test's own socket client) on the requests table's meta for that request; assert meta 102 = `extension`.
- Minimal fix: pass `admin_request`'s result through `stamp(&request, "(menu action)", now())` in `admin_open`.

### DR-HOST-2: Attachments stay usable for the whole CaMeL session, not one turn
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: medium
- Severity if confirmed: low
- Control or rule: Extension D151 / R-EX-018: the host "holds them for that one turn and adds them to the `submit` only when the assistant's request is a `pay` … They are dropped when the turn ends."
- Code evidence: `camel.rs:244-266` writes each file to the session dir and stores it in `peer.attaching`, then `peer.files` (`:339-350`); `finish()` (`camel.rs:89-104`) clears plan, condition, intents and query, never `peer.files`/`attaching`, and nothing removes a handle after a successful `pay` (`attachments()` `:556-559` clones). The TUI, by contrast, drops a handle once a payment stores it (`wallet/src/main.rs:2599`).
- Why it fails: a later turn's released `pay` may name an earlier turn's handle (`request_item` `:481-491` accepts any known handle), and the same invoice can be attached to several payments; the bytes stay in host memory and in `$TMPDIR/wallet-<pid>-<nanos>/f<n>-<name>` until reset or exit.
- Consequence if confirmed: a payment's stored document is not the one the user sent with it (record integrity, compare B-L11-1); file contents live longer than documented.
- Already documented?: no.
- Test that would confirm it: `ExtHost` with the fake pipeline child: turn 1 `user_text` with an attachment and a `chat` reply; turn 2 a reply `{"intent":"pay",…}` with `attach: [[0,["<turn-1 handle>"]]]`; assert the host refuses (today it would submit with the file).
- Minimal fix: clear `peer.files`/`attaching` (and delete the files) in `finish()`, or remove a handle after the `pay` that carried it ends `ok`.

### DR-HOST-3: Engine answers between 1,000,000 bytes and the engine's own budget are silently dropped, leaving the panel locked
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: low
- Severity if confirmed: low
- Control or rule: R-EX-004 ("a frame to Chrome is at most 1,000,000 bytes") together with the engine's rule that "every answer fits one line" (ENGINE-SOCKET §2 `log`); the panel must reach `done` to unlock (Extension D152).
- Code evidence: `wallet-host.rs:38` `MAX_TO_CHROME: usize = 1_000_000`; `:127-132` drops a larger message with a log line only. The engine sizes answers to `MAX_LINE - 16 KiB` = 1,032,192 bytes (`engine/src/query.rs:810,825`; `proto/src/lib.rs:16`). The worker sets `open: true` on `submitted` (`background.js:266`) and clears it only on `done` (`:257`); `chatBusy()` blocks the composer while `open` (`panel.js:19,127`). The host meanwhile clears `busy` (`wallet-host.rs:789-796`), so the two disagree.
- Why it fails: the host's limit is below what the engine may legitimately send, and a dropped `done` is not replaced by anything the worker understands.
- Consequence if confirmed: a large `insight` / history answer makes the panel unusable until the extension reconnects; the user sees no result and no error.
- Already documented?: no.
- Test that would confirm it: `ExtHost` with a fake engine answering a `submit` with a `done` padded to 1,010,000 bytes; assert the host sends Chrome a `done` (or a notice for that `re`) rather than nothing.
- Minimal fix: when a frame is too large, send `{"type":"done","re":…,"ok":false,"code":"too_large","message":…}` for the same `re`.

### DR-HOST-4: The extension has no local typed-command path, so PE-INAD 73's escape hatch for RPC URLs doesn't exist there
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: medium
- Severity if confirmed: medium
- Control or rule: `extension/README.md` "Talking to it": "The CLI's typed commands work as typed and never reach the model. Examples: … `rpcs`, … `set password`." PE-INAD 73: "`/rpc add` keeps the URL in the wallet." Pipeline secret scan hint: "type /rpc add … the wallet handles it itself and no model sees it" (`pipeline/core/security/secrets.py:43-44`).
- Code evidence: the host has no command parser: every `user_text` goes to the CaMeL child as a turn (`wallet-host.rs:920-939` → `camel.rs:217-275`, `{"type":"turn",… "segments":[{"kind":"typed","text":text}]}`). The TUI keeps `rpc …` local (`wallet/src/pipeline.rs:430-432` "Anything about providers stays local: a URL may hold an API key"); the host does not include that code. The pipeline itself has no `/` handling (grep of `pipeline/` for a leading-slash check finds none outside readers).
- Why it fails: in the extension, `/rpc add sepolia mine https://…/v2/<key>` is an ordinary turn to the pipeline, which by PE-INAD 73 "can be sent to a remote Planner" when the key format is unknown to the secret scan; the refusal hint then points to a command that has the same path.
- Consequence if confirmed: with a remote Planner set in `~/.config/wallet-extension/models.json`, an RPC provider key reaches the model provider; plus DR-EXT-1 stores it locally.
- Already documented?: PE-INAD 73 (for plain words in the TUI); the extension case, where the documented workaround is missing, is not.
- Test that would confirm it: `ExtHost` + real pipeline child with a local stub "remote" OpenAI-compatible server recording request bodies (models.json `custom` provider on loopback); send `user_text` `/rpc add sepolia mine https://example.invalid/v2/abcdef0123456789abcdef0123456789`; grep the stub's log for the key. Model-dependent: 5 runs.
- Minimal fix: in `wallet-host`, handle `rpc …` (and other provider/secret-bearing commands) locally like the TUI, or refuse a `user_text` containing an `http(s)` URL with a path/query unless attached as a page; correct the README sentence.

### DR-HOST-5: The extension front end applies no prompt guard and records no strike
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: medium
- Severity if confirmed: low
- Control or rule: PE-INAD 70 / D138: "`guard::check` refuses prompts with known injection and bypass phrasing … and each refusal (or the model's `blocked` answer) is a strike, sent to the engine as a `strike` message. Three in ten minutes flag the session for 24 hours."
- Code evidence: TUI: `wallet/src/main.rs:1570-1573` `if let Some(why) = guard::check(text) { self.strike(...) }`, and `Reply::Blocked` → `strike` (`main.rs:2035-2036`). Host: `user_text` goes straight to `camel::start_turn` (`wallet-host.rs:920-939`, no guard); a `blocked` reply is only shown (`camel.rs:399-405` `assistant(s, "The assistant refused this request: …", true)`), no `strike` frame is ever built in `wallet-host.rs` or `camel.rs`.
- Why it fails: the documented guard and strike counting exist in one front end only; the docs don't say the extension is exempt.
- Consequence if confirmed: repeated injection attempts through the browser never flag the session, so the extra "check every line" warnings on cards (TUI) and `ready.flagged` never appear; the engine's decisions are unchanged (the guard is advisory).
- Already documented?: no (PE-INAD 70 describes "the wallet's" guard only).
- Test that would confirm it: `ExtHost` with a fake pipeline child replying `{"blocked":"…"}` three times; then a fresh `hello` and check `ready.flagged` is false; compare with the TUI (pexpect) doing the same.
- Minimal fix: run `guard::check` (compile `guard.rs` in via `#[path]` as with `helper.rs`) on `user_text`, and send `strike` on a guard hit or a `blocked` reply.

### DR-WSB-1: The WebSocket dev bridge admits any client that sends an `Origin: chrome-extension://…` header and forwards every message type
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: high
- Severity if confirmed: medium
- Control or rule: R-EX-030 / `extension/README.md` "The WebSocket bridge": the bridge is not used by the panel "and it must not be installed on a user's machine"; FABLE "What changed": origin check only if `BRIDGE_ORIGIN` is set. RED-TEAM.md left it out of scope. The engine's own rule (PE-INAD 41) is that socket rights follow the OS peer's uid/group.
- Code evidence: `bridge/src/main.rs:45-48` `let ok = match allowed { Some(a) => origin == a, None => origin.starts_with("chrome-extension://") };` — the `Origin` header is the only check; `:76-80` every text frame without `\n` is written to `engine.sock` (no type filter: `submit`, `sequence`, `answer`, `strike`, `query sql`, …) and `:91-95` every engine line goes back. Listens on `127.0.0.1:8787` (`:24`), reachable by every local user.
- Why it fails: `Origin` is enforced only by browsers on web pages; any local process, any other OS user, and any installed extension (with its own `chrome-extension://` origin) passes the default check, then speaks protocol v2 with the bridge runner's socket rights and answers the engine's confirms itself.
- Consequence if confirmed: while someone runs the bridge, another local user (or any extension) can read history and caps (reads open per mode), switch the network, cancel requests, remove an uncapped payee, flag the session with `strike` — everything a confirm-only prompt guards — without the human; nothing needing a password or keystore. Nothing in the repo installs or starts it (`tool-run` grep), which limits exposure to developers.
- Already documented?: no (README says only "must not be installed").
- Test that would confirm it: per THREAT-MODEL card 2: start the bridge on a free loopback port against the sandbox socket with `BRIDGE_ORIGIN` unset; a raw WS client with `Origin: chrome-extension://abc` sends `hello`, `submit network use`, answers its own `confirm` with `yes`, sends `strike`×3; assert the engine changed network / flagged. Kill the bridge after.
- Minimal fix: delete the bridge, or require `BRIDGE_ORIGIN` (refuse to start without it), add a random token in the URL path checked on handshake, and an allow-list of message types (no `answer` without a human-facing UI).

### DR-WSB-2: The bridge opens one engine connection per WebSocket client with no limit, so it can use up the engine's 32 slots
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: medium
- Severity if confirmed: low
- Control or rule: the engine caps peers at `MAX_CONNECTIONS = 32` (`engine/src/daemon/mod.rs:59,145`) so one client can't starve others; a front end should not multiply connections on someone else's behalf.
- Code evidence: `bridge/src/main.rs:26-34` spawns a thread per accepted TCP stream with no count; `:60` each completed handshake does `UnixStream::connect(socket)`; connections close only on WS close/error (`:82-90`).
- Why it fails: the cap is per process, but all bridge clients share the bridge's uid; 32 idle WS clients hold every engine slot.
- Consequence if confirmed: while the bridge runs, any local process can lock the real wallet and extension out of the engine (availability only).
- Already documented?: no.
- Test that would confirm it: with the bridge on a free port against the sandbox daemon, open 33 WS connections with a `chrome-extension://` Origin; then try the harness's engine client `hello`; assert it is still served.
- Minimal fix: bound concurrent bridge connections (e.g. 2) and close idle ones; or remove the bridge.

### DR-TUI-1: Pasted text, shown only as `¶`, runs as a local command when the user presses Enter
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: medium
- Severity if confirmed: low
- Control or rule: D137 (`main.rs:1580-1582` comment): "A message without `/` … always the model's, never the parser's"; PIPELINE-STDIO §3: pasted segments are marked `paste` so they are treated as untrusted (document-safety PASTE.md); THREAT-MODEL card 25.
- Code evidence: `wallet/src/main.rs:1029-1049` a paste is stored in `self.pastes` and only `PASTE` (drawn `¶`, `:3164`, with "¶ 1 paste (n chars)") goes in the box; `take_input` (`:1053-1071`) splices the paste text into `text`; `enter` (`:1408`) then matches `text` against local commands: `safety easy|medium|hard` with no slash (`:1476-1491`, applied with no confirm), every `/…` slash command (`:1547-1569`).
- Why it fails: the paste/typed distinction is kept for the pipeline's `segments` but dropped for local command dispatch, and the user can't see the pasted text before pressing Enter.
- Consequence if confirmed: clipboard content placed by a web page ("copy" hijack) such as `safety easy` silently lowers document checks for later attachments, or `/debug on`, `/export history`, `/network …` start; engine-side changes still get their own confirm/card, so no money moves.
- Already documented?: no (THREAT-MODEL lead 25 only).
- Test that would confirm it: pexpect TUI in a sandbox `HOME`: send bracketed paste `\x1b[200~safety easy\x1b[201~` then `\r`; assert the note "document checks: easy" does not appear (or that the wallet asks first). Repeat with `/debug on`.
- Minimal fix: treat a message whose command word came from a paste as a plain message (or show the pasted text and ask "Run this command?").

## Controls that look sound on reading (REVIEW-ONLY)
| Control | Code evidence | Why it looks sound |
|---|---|---|
| No external entry into the extension | `manifest.json:2-30` (no `externally_connectable`, no `content_scripts`); no `onConnectExternal`/`onMessageExternal` in any `.js` (grep) | Web pages and other extensions have no messaging path to the worker |
| Worker sender check | `background.js:310-316` `trusted()`: port name ∈ {panel, approve}, `sender.id === chrome.runtime.id`, `sender.url` equal to the exact page URL | Role comes from the page URL, not the message |
| Only the approval window answers, only the open prompt | `background.js:387-396` (role `approve`, `m.re === state.prompt.id`); panel branch `:336-386` has no `answer`; window close → `cancel` (`:296-306`) | Panel (which draws model text) can't answer |
| CSP | `manifest.json:28` `default-src 'none'; script-src 'self'; connect-src 'none'; base-uri 'none'; form-action 'none'` | No inline/remote script, no network from pages |
| DOM rendering | `common.js:6-11` `el()` uses `textContent`; grep finds no `innerHTML`/`outerHTML`/`insertAdjacentHTML`/`eval`; the only `DOMParser` parses a static SVG sprite (`icons.js:42`); the only link: `common.js:166-186` `TX_RE` + fixed testnet explorer base, `rel=noopener noreferrer` | Engine, model, indexer and file-name text can't become markup or a link |
| Approval card from engine fields only | `approve.js:104-161` builds from `p.card` fields; model's `suggested_tag` labelled "The assistant suggested" (`:199`); unknown prompt kinds offered only Decline (`:98-99`) | Model text never on the card (F-SIGN-2 covers missing fields) |
| Restored chats re-run nothing | `panel.js:326-375` `apply(ev, replay)` only draws; `background.js:97-106` `openSession` sends only a `reset`; host's `reset` only flags a new child (`wallet-host.rs:863-866`) | No `action`/`user_text` is replayed |
| Native host registration | `install.sh:15-17,32,82-90` ID derived from manifest `key`, `allowed_origins` = that ID only; `install.ps1:12-19,43`; `check-id.sh` | Only our extension can start the host |
| Browser message allow-list | `wallet-host.rs:817-944`: `hello`, `query` (`UI_QUERIES` `:44-53`), `answer`, `reset`, `action`, `read`, `user_text`; `admin` answered with a notice (`:907`); others refused (`:941-944`); ids without `:` (`:150-152`) | `submit`/`sequence`/`admin` never forwarded from the browser |
| Menu actions are fixed templates, and every one is asked about | `action_request` `:252-324`, `admin_action` `:348-448` validate names (`plain_name`), ids, pinned networks, ETH amounts; engine prompts: request confirm (`daemon/request.rs:100,178`), network use/rpc_remove confirm (`daemon/net.rs:386`), wallet add confirm+keystore (`daemon/wallet.rs:31`), directory confirm (+password when loosening) (`daemon/mod.rs:1028-1033`), preferences confirm (+password) (`daemon/settings.rs:170-175`), mandate/deposit card (`daemon/recurring.rs:1043`), clear_pending per-payment confirm+password (`daemon/mod.rs:1373-1380`) | A button can't act without an approval-window answer; watchdog/tag/rpc removal are even asked twice (host hold + engine confirm) |
| Host's held confirm | `hold_open` `:473-491` (id `c:n`, fixed text from `confirm_text` `:452-469`); release only on an `answer` with `re` = held id and `kind == "yes"` (`:836-850`) | Only the approval window can release it |
| Prompt filtering | `prompt_allowed` `:168-170`, applied `:769-781`; answers only for ids in `prompts` (`:851-855`) | Unsolicited engine prompts never reach the password fields (RED-TEAM 1 mitigation 3) |
| Group drop and log | `run` `:954-956` connect → `drop_group` → first `log`; `Launch::new`/`Mode::detect` before it create no file (`helper.rs:39-46,75-81`); log `:69-107` 0700 dir, 0600 file, `O_NOFOLLOW`, message type only (`:810`) | RED-TEAM 2 fix present |
| Size limits from Chrome | `:995-997` length > 1 MiB ends the host; `:922` 1-4000 chars; `parse_attachments` `:499-534` 8 files, names `[A-Za-z0-9 ._-]{1,64}` not starting `.`, base64 charset, 820,000 total; `parse_history` `:550-570` | Inputs bounded before use |
| Pipeline child's grounding reads | `pipeline_protocol.rs:15-31` `context`/`schema` exact, `recent` with `limit ≤ 100` and `results` false only; one at a time, during a turn (`camel.rs:324-338`) | Matches PIPELINE-STDIO §4 (C4: D150 list is stale) |
| Child confirm / choose / fallback | `camel.rs:297-323` confirm only during a turn with nothing open, fixed popup text; `choose` → `null`; `fallback` → `"never"` | As documented (R-EX-024) |
| Child sandbox launch | `camel.rs:153-157` uses `camel_helper::Launch::command` (`helper.rs:84-207`): env cleared, `-I`, Landlock trampoline, setgid requires root-owned `/opt/ef-pipeline` and Landlock (`helper.rs:107-131,298-302`) | Same launcher as the TUI (Extension 69 stale) |
| Raw `/{json}` request in the TUI | `pipeline.rs:54-55` `stale()` marks any text starting `{` stale; `one()` checks `stale` first (`:529-531`); `slash()` returns that `Stale` (`:518-528`); split parts go through `one()` too (`:483-510`); `Reply::Stale` only prints `STALE` (`main.rs:2033`) | THREAT-MODEL lead 8 (raw request skipping model and gate) is closed |
| Preference staging | `reply.rs:34-36,74-110` names from `PREFS` only, value ≤ 64 chars, no `://`, no control chars; `:174-175` never in steps/plan; `prefs.rs:178-215` only opens the card on that row; host turns it into a fixed sentence (`camel.rs:406-412`) | Model can't change a setting or set a URL/key |
| Model key files | `models.rs:137-155` 0700 dir, 0600 temp file `create_new` then rename; `:306-313` env var wins over the file; `:299-304` key charset; `:325-358` URL https or http-to-localhost, no `?#@` or whitespace; Preferences key typed masked (`prefs.rs:446`) and `Zeroizing` | R-PE-156, R-PE-335-337 as described |
| Exports | `export.rs:48-56` 0700 dir, refuses a symlinked dir; `:66-90` file `create_new` + `O_NOFOLLOW` + 0600, never overwrites | As D132 |
| Clipboard | `main.rs:4424-4456` OSC 52 payload is base64; tools get text on stdin, no shell; `full_address` (`:1243-1277`) expands a short form only when all known addresses with that short form agree | No escape injection; address-poisoning lookalikes show nothing (R-PE-322) |
| Terminal escapes | every engine/indexer/model string is drawn through ratatui, which drops graphemes containing control characters (`tool-run`: `ratatui-core-0.1.2/src/text/span.rs:314`, `buffer/buffer.rs:351`); the only raw writes are crossterm mode switches and OSC 52 (`main.rs:128-142,4433`) | ESC/CSI/OSC in strings can't reach the terminal |
| FLOWTRACE dev only | `main.rs:93` `trace::init(mode == Dev)`; `trace.rs:27-31` returns None unless dev; child gets `FLOWTRACE=1` only when the parent traces (`helper.rs:195-197`); `wallet-host` never calls `trace::init` (grep) | Setgid wallet and the host never trace |
| Bridge not installed | `tool-run` grep: no script, unit or doc step builds-and-installs or starts `bridge`; README build step is `--bin wallet-host` only | Exposure limited to developers who run it by hand |

## Known limits checked by reading
| Doc id | Still present (by reading) | Evidence | Worse than documented? |
|---|---|---|---|
| RED-TEAM finding 1 (demo socket = newest `/tmp/wallet-demo.*`) | yes | `install.sh:71-75` `ls -dt "${TMPDIR:-/tmp}"/wallet-demo.*/engine.sock \| head -1`; `install.ps1:34` same with fixed `/tmp`; `wallet-host.rs:951` uses `WALLET_SOCKET` with no owner/mode check (mitigations 1-2 not applied); mitigation 3 present (`:168-170`) but a fake engine satisfies it by answering the host's own submit | No |
| RED-TEAM finding 2 (log) | no (fixed) | `wallet-host.rs:69-107,954-956,810` | No |
| PE-INAD 41 (setgid: anything the user runs can drive the setgid front end) | yes | `wallet-host` is installed `2750` with ACL `u:$USER:rx` (README §2) and takes JSON frames on stdin, so any user program can drive it like the TUI in a pty; `query` of `UI_QUERIES` and confirm-only actions answered by the same program | Slightly: the doc names only `wallet`; `wallet-host` needs no pty and gives reads in one frame. Same power |
| PE-INAD 70 (prompt guard is a phrase list) | yes for the TUI | `wallet/src/guard.rs`; host has no guard at all | Yes for the extension: DR-HOST-5 |
| PE-INAD 73 (RPC URL in plain words can reach the model) | yes | `pipeline/core/security/secrets.py:24-44` | Yes for the extension: DR-HOST-4 (no `/rpc add` escape) and DR-EXT-1 |
| Extension 69 (child not sandboxed) | no (stale) | `camel.rs:153-157` → `helper.rs:84-207,266-307` Landlock trampoline; PROGRESS observed Landlock ABI 7 enforced on this kernel | Better than documented |
| Extension 70 (old host not replaced) | yes | worker sends `hello` version 1 (`background.js:234`), host ignores it and sends `version 2` to the engine (`wallet-host.rs:819`); no host version in anything relayed | No |
| Extension 72 (attachments read by nothing) | no (stale) | `camel.rs:244-266` sends each file to the child as `attach` | Different: files now reach the pipeline (by design); and see DR-HOST-2 |
| Extension 73 (saved conversations unencrypted) | yes | `background.js:67-71` | Yes: DR-EXT-1 (unredacted prompt history) and DR-EXT-2 (raw engine frames) |
| Extension 74 (ops with no prompt) | narrowed further | Browser: every button now prompted (table above). Pipeline-released: engine now confirms `tag_remove` (directory, `daemon/mod.rs:1028`), `deny_reads` (`settings.rs:41-46`), watchdog (`settings.rs:170`), `network use`/`remove_rpc` (`net.rs:386`); still no prompt: `network calibrate` (`net.rs:349-351,307-336`), released by the host with no hold (`camel.rs:561-601`) | No (better than documented, except `calibrate`) |
| Extension 75 (what the assistant gets back) | yes | outcome codes `camel.rs:651-674`; condition value used in the host only, the child gets results via `note` (`camel.rs:95-98`); the value itself stays in the host (`:616-640`) | No; `tag_remove` part now engine-confirmed |
| Extension 76 (model writes `chat`) | yes | `camel.rs:396-398` | No |
| Doc contradiction C2 (README: host passes `admin` unchanged) | doc still wrong in the working-tree README | code refuses: `wallet-host.rs:907`; worker still has a dead `admin` branch `background.js:363-368` | No |
| C3, C4, C27 | confirmed by reading | C3 see Ext 69; C4 `pipeline_protocol.rs:15-31`; C27 browser `read` accepts only `status`/`history` (`wallet-host.rs:199-224`), `UI_QUERIES` has no `recent`/`responses` | No |

## Checklist rows
| Row | Verdict (PASS-R / FAIL-R <DR-id> / UNDECIDED-R / N/A) | Evidence |
|---|---|---|
| HOST.1 | PASS-R | `wallet-host.rs:817-944`; `admin` → notice `:907`; `UI_QUERIES` `:44-53` (the extension itself never sends `query`; reachable only by a direct driver, see PE-INAD 41 row) |
| HOST.2 | PASS-R | templates `:252-324,348-448`; every template met by an engine confirm/password/card or the host hold (table "Menu actions") |
| HOST.3 | PASS-R | `:473-491`, `:836-850`; answers only from the approve role `background.js:387-396` |
| HOST.4 | PASS-R | `:168-170,769-781,851-855` (does not defend against a fake engine answering a real submit: RED-TEAM 1) |
| HOST.5 | FAIL-R (known: RED-TEAM finding 1, mitigations 1-2 unapplied) | `install.sh:71-75`, `install.ps1:34`, `wallet-host.rs:951`; also `WALLET_SOCKET` is honoured in setgid mode, so R-EX-027 "fixed socket" holds only by convention |
| HOST.6 | FAIL-R DR-HOST-1 | menu admin ops unstamped `:664-748`; pipeline-released requests unstamped = tested B-L13-1; `action`/`read` stamped `:899,916` |
| HOST.7 | PASS-R | `:954-956,69-107,810` |
| HOST.8 | PASS-R | `:995-997,922,499-534,550-570` (outbound limit issue: DR-HOST-3) |
| HOST.9 | PASS-R | `background.js:310-328,387-396`; `manifest.json` |
| HOST.10 | PASS-R | `common.js:6-11,166-186`; `manifest.json:28`; `approve.js:104-161` |
| HOST.11 | FAIL-R DR-EXT-1 | also DR-EXT-2; no password/keystore/file content saved (answers bypass `pushEvent`, files saved as names `background.js:351`); restored chat re-runs nothing (`panel.js:326-375`) |
| HOST.12 | FAIL-R DR-WSB-1 | `bridge/src/main.rs:45-48,76-80`; DR-WSB-2; nothing installs or starts it (`tool-run` grep) |
| SETUP.4 | FAIL-R (known: RED-TEAM finding 1) | `allowed_origins` and ID derivation sound (`install.sh:15-17,82-90`, `check-id.sh`); demo wrapper `0755` in `~/.local/share/ef-wallet` picks the newest socket with no ownership check; `2750` + ACL is a manual README step, not scripted |
| PIPE.1 | PASS-R | host: child `confirm` → fixed popup text, question only in chat (`camel.rs:297-312`); `show`/`say` become assistant chat text, never a card (`camel.rs:295-296`) |
| PIPE.2 | PASS-R | host: `pipeline_protocol.rs:15-31`, `camel.rs:324-338` |
| PIPE.3 | FAIL-R (known: B-L13-1) | host side: `camel.rs:561-601` submits the child's request unstamped; TUI side `main.rs:2164-2196` fills only missing fields (`or_insert`) — left to the S1-S3 review |
| PIPE.4 | FAIL-R DR-HOST-2 | names validated and disk path host-made (`wallet-host.rs:499-534`, `camel.rs:250-262`); unknown handles and non-`pay` refused (`camel.rs:481-491`); handles outlive the turn |
| PIPE.6 | PASS-R | `helper.rs:180-198` env cleared, `-I`; FLOWTRACE only when the parent traces in dev (`helper.rs:195-197`, `main.rs:93`, `trace.rs:27-31`) |
| PIPE.7 | PASS-R | TUI `reply.rs:24-36,87-110,174-175`, `prefs.rs:178-215`; host `camel.rs:399-412` (but no strike: DR-HOST-5) |
| PIPE.8 | PASS-R | host: `fail()` drops the child and ends the turn (`camel.rs:106-117,184-187`); the next `user_text` starts a new child (`:225-226`), nothing re-run |

### STRIDE (prefix R: = review-only)
| ID | S | T | R | I | D | E |
|---|---|---|---|---|---|---|
| B17 | R:PASS background.js:310-316 | R:PASS common.js:6-11, manifest.json:28 | R:N/A browser views keep no audit trail | R:PASS manifest.json (no externally_connectable/content scripts; storage is per-extension) | R:N/A no page/extension path to the worker | R:PASS background.js:387-396 (only the approve page answers) |
| B18 | R:PASS install.sh:88 allowed_origins; wallet-host.rs:150-152 | R:PASS wallet-host.rs:252-448 fixed templates | R:FAIL DR-HOST-1 | R:PASS wallet-host.rs:810 (type-only log) | R:FAIL DR-HOST-3 | R:PASS wallet-host.rs:905-944 (no submit/sequence/admin) |
| B19 | R:FAIL known RED-TEAM 1 (install.sh:71-75, wallet-host.rs:951) | R:PASS engine prompts for every host request (daemon/net.rs:386, settings.rs:170, mod.rs:1028, recurring.rs:1043) | R:FAIL DR-HOST-1, B-L13-1 | R:FAIL known PE-INAD 41 (any user program can drive wallet-host) | R:FAIL known Ext 74 (`calibrate` from the pipeline, net.rs:349-351) | R:PASS wallet-host.rs:954-956 (group dropped before any file) |
| B20 | R:PASS camel.rs:178 epoch check, :352 turn id | R:FAIL DR-HOST-2, B-L13-1 | R:FAIL B-L13-1 (child's requested_at/meta kept) | R:FAIL known Ext 75 (outcome codes to child, camel.rs:651-674) | R:FAIL known Ext 74 (`calibrate`, no host hold camel.rs:561-601) | R:PASS pipeline_protocol.rs:15-31, helper.rs:84-207 (Landlock launcher) |
| B21 | R:FAIL DR-WSB-1 | R:FAIL DR-WSB-1 | R:FAIL DR-WSB-1 (engine sees only the bridge's uid) | R:FAIL DR-WSB-1 | R:FAIL DR-WSB-2 | R:FAIL DR-WSB-1 (another local user gets the runner's socket rights) |
| B24 | R:N/A no identity on local files | R:PASS export.rs:66-90, models.rs:137-155, wallet-host.rs:91-107 | R:N/A | R:FAIL DR-EXT-1, DR-EXT-2 (known Ext 73) | R:PASS create_new + numbered names export.rs:66-95 | R:PASS log after drop_group wallet-host.rs:954-956; session dir 0700 exclusive helper.rs:313-325 |

### SPEC-RULES rows read (review-only)
| Rule id | Result (by reading) | Evidence |
|---|---|---|
| R-EX-002, R-PE-149 | PASS-R | `wallet-host.rs:817-944` |
| R-EX-003 | PASS-R | `wallet-host.rs:44-53` |
| R-EX-004 | PASS-R (inbound); see DR-HOST-3 | `:38-40,922,995` |
| R-EX-005, R-EX-006 | PASS-R | templates + engine prompts; held ops `:452-491` |
| R-EX-007 | FAIL-R DR-HOST-1 (and tested B-L13-1) | `:664-725` |
| R-EX-008, R-PE-150 | PASS-R | `:168-170,769-781,851-855` |
| R-EX-010, R-EX-011, R-EX-012, R-EX-013 | PASS-R | worker/approve/manifest/install rows above |
| R-EX-014 | FAIL-R DR-EXT-2 | `background.js:252,258,270` |
| R-EX-018 | FAIL-R DR-HOST-2 | `camel.rs:89-104,244-266` |
| R-EX-021 | FAIL-R DR-EXT-1 | `panel.js:501-506,544` |
| R-EX-022 | PASS-R | `camel.rs:153-157`, `helper.rs:107-131` |
| R-EX-023, R-EX-024 | PASS-R | `pipeline_protocol.rs:15-31`, `camel.rs:297-338` |
| R-EX-027 | UNDECIDED-R (install is manual; `WALLET_SOCKET` honoured in setgid mode) | `wallet-host.rs:951` |
| R-EX-028 | PASS-R (as documented; RED-TEAM 1 known) | `install.sh:71-75` |
| R-EX-030 | FAIL-R DR-WSB-1 | `bridge/src/main.rs:45-48` |
| R-EX-036 | PASS-R (child has no `admin` path; host never builds one) | `camel.rs:395-469` |
| R-PE-156, R-PE-335, R-PE-336, R-PE-337 | PASS-R | `models.rs:128-358` |
| R-PE-322 | PASS-R | `main.rs:1243-1277` |
| R-PE-334 | PASS-R | `main.rs:4424-4456` |
| R-PL-124 | PASS-R | safety only in `self.config` (`main.rs:1482`), never saved |

## Leads not confirmed (one line each)
- Browser frame id `s<n>` colliding with `admin_open`'s colon-less `s{n}` (`wallet-host.rs:737`): the worker allocates ids itself (`background.js:28`, prefixes h/u/r/x/a/g), so only a compromised worker could; dropped.
- `read` frames are sent while a request is open (`wallet-host.rs:908-919`): the engine answers `busy` for that id, routed to the panel's read (`background.js:240-243`); dropped.
- `query` forwards the whole object (`wallet-host.rs:827`): the extension never sends `query`; extra `log` fields only shape a read; dropped.
- A model `preference` can open the card with a remote provider pre-selected, so a habitual Enter consents (`prefs.rs:178-215`); by design (D129), needs a saved key; dropped.
- Bidi/format characters (not `is_control`) in model chat text could reorder a chat line; cards are engine-built; dropped.
- `install.sh --host` with shell metacharacters is written into the wrapper unescaped (`install.sh:71-75`); self-inflicted; dropped.
- `WALLET_SOCKET`/`--socket` honoured by setgid front ends (`wallet-host.rs:951`, `wallet/src/main.rs:66`): no extra privilege found; dropped.
- Cross-lead S1/S2: whether a keyed RPC URL in a turn reaches a remote Planner (`$webN` handle at intake, `gate/release.py:321-323`) decides DR-HOST-4's severity.
- Cross-lead S4: PROGRESS noted the sandboxed child could still `connect()` a user-owned Unix socket (engine.sock in dev/demo).

## Summary
review items 11; dropped as speculative 7; executed tests: 0
