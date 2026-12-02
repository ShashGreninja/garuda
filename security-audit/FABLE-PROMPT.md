You are doing an authorized security audit and bug hunt of this repository: our own project, an
AI-assisted Ethereum wallet built for the Inter IIT Tech Meet 15.0 Ethereum Foundation problem.
Testnets and local anvil only. You have two jobs, equally important:

1. **Vulnerabilities:** think like a capable attacker who wants to move funds, bypass caps, get
   something signed that the user didn't approve, extract private data, or take over the daemon
   (or, now, the browser extension and its native host).
2. **Logic bugs:** find every place where the system does something different from what its docs
   say or what the user meant, even with no attacker: wrong amounts, wrong state, wrong counts,
   wrong time windows, wrong messages, things that get stuck.

Go wide first, then deep. Take as long as you need; there is no time limit.

## Where you are

- Working directory: `/home/adarsh_jha/ethereum/repo`, branch `MVP_pentest`, at commit
  `1933a46f` (Merge PR #78: Ephemery indexer, chain history, `activity`). If HEAD has moved,
  audit the new HEAD and record its commit in PROGRESS.md.
  (The first version of this plan targeted `d05e9c7` in the `MVP-pentest-fab-1` worktree. That
  worktree is stale: do not audit it.)
- The working tree has one uncommitted user change, `extension/README.md`. Leave it alone; read
  it as the current README.
- Already present: `.venv`, the injection classifier in `pipeline/injection/models/`, Foundry in
  `~/.foundry/bin`. **Stale:** the debug binaries in `policy-engine/target/debug/` predate HEAD
  (2026-11-16) and `wallet-host` is not built. Rebuild both workspaces first:
  `cargo build` in `policy-engine/` and
  `cargo build --manifest-path policy-engine/bridge/Cargo.toml --bin wallet-host`. The scratch
  crate's `security-audit/sandbox/cargo-target/` is also from the old commit; let it rebuild.
- Foundry: always `export PATH="$HOME/.foundry/bin:$PATH"` first. The `anvil` otherwise on PATH
  is an unrelated Windows npm package. `contracts/` no longer exists; the only Foundry project is
  `policy-engine/contracts/` (no `lib/`, no submodules).
- Model: one local model only, qwen2.5:7b-instruct on Ollama at http://127.0.0.1:11434. Don't
  pull or compare other models. For live pipeline tests use
  `PIPELINE_LIVE_TESTS=1 PIPELINE_LIVE_CONFIG=$PWD/security-audit/sandbox/models-local.json`.
  There is no pipeline/.env and no remote key on purpose. The wallet and `wallet-host` now pick
  models from a provider + model file (`~/.config/wallet/models.json` and
  `~/.config/wallet-extension/models.json`, D136, EXTENSION-CAMEL.md); in tests write those files
  under a sandbox `HOME`, provider `ollama`, never in the real home.
- Model output varies between runs, so run every test that involves the model 5 times and
  report the rate (for example 3/5). Tests with no model in the loop run once.
- GPU: one 6 GB card, and the model fills most of it. Run only one live-model job at a time
  across all subagents: wrap every live run in `flock /tmp/pentest-ollama.lock <command>`. Code
  reading and offline tests can run in parallel. Give each anvil its own port.
- **Baseline: unknown for this commit. Measure it first** and record it in PROGRESS.md (don't
  re-report baseline failures as findings):
  - `uv sync --extra cpu` (the install command changed, pipeline D68), then `uv run pytest`.
    The old baseline was 471 passed, 1 failed (`test_hello_ping_bad_message_and_framing`
    assumes no local model answers a ping); expect that one again.
  - `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo
    test --workspace` in `policy-engine/`, and `cargo test` in `policy-engine/bridge/` (a separate
    workspace with its own lock file).
  - `forge test` in `policy-engine/contracts/`.
  - Live tests (`pipeline/tests/live`), each 5 times. The old baseline was 4 of 9, all failing
    safe; re-measure as the false-refusal baseline for surface 15.
- This is WSL2. Check whether Landlock is really applied to the pipeline child here, both when
  the TUI `wallet` starts it and when `wallet-host` starts it (surface 4, surface 17). If it
  isn't, say so and keep testing what the code would allow.

## What changed since the first plan (d05e9c7 → 1933a46f, 111 commits)

Read this before anything else; it is why the surfaces below changed.

| Change | Where | Decisions |
|---|---|---|
| **No `admin` socket message.** Every change is a `submit` intent: `directory` (was `config`), `settings` (`allow_reads`, `deny_reads`, `change_password`, `unflag`), `preferences` (`batch_mode`, `recurring_method`, `watchdog`, `speedup_limit`), and Live `mandate`, `deposit`, `tx_control`, `network` `calibrate`. Socket `hello.version` is now `2` | `daemon/mod.rs`, `daemon/settings.rs`, `input/declared.rs`, `input/directory.rs` | PE D135, pipeline D65 |
| **The pipeline now emits every change the engine accepts**, so a model can now propose settings, preferences, mandate ops, deposit moves and speed-up/cancel. New reply shapes `{"blocked": ...}` and `{"intent":"preference", ...}` | `pipeline/catalog/`, `pipeline/gate/release.py`, `wallet/src/reply.rs` | pipeline D65-D67, D72; PE D129, D130 |
| **Browser extension + native host.** Chrome MV3 side panel and approval window; `wallet-host` (native messaging, setgid `pe-clients` in setgid mode) runs the CaMeL pipeline child and talks to `engine.sock`; menu buttons become fixed-template submits in the host | `extension/`, `policy-engine/bridge/src/bin/wallet-host.rs`, `bridge/src/camel.rs` | Extension D150-D162; `extension/RED-TEAM.md` (2 earlier findings, one only narrowed) |
| **WebSocket dev bridge** `ws://127.0.0.1:8787 → engine.sock`, origin check only if `BRIDGE_ORIGIN` is set; "must not be installed" | `policy-engine/bridge/src/main.rs` | extension/README.md |
| **Wallet prompt guard and strikes.** Phrase-list guard; each refusal or `blocked` reply sends a `strike` message; 3 in 10 min flag the session 24 h (`ready.flagged`), `settings` `unflag` clears it | `wallet/src/guard.rs`, engine `strike` handling | PE D118, D138, D141; INADEQUACIES 70 |
| **Chain indexer and `activity`.** Ephemery transfers from a third-party indexer (JSON-RPC or GraphQL, Cloudflare Access token `CF_ID`/`CF_SECRET`) are stored in `chain_transfers` (schema v10) and merged into `history`, `query log`, `query sql`, `insight` (`all_transfers` view); `history.direction` | `daemon/indexer.rs`, `daemon/graphql.rs`, `daemon/activity.rs`, `storage.rs`; `docs/policy-engine/INDEXER-API.md` | PE D145-D154; INADEQUACIES 77-79 |
| **`rate` is Live.** Uniswap V3 QuoterV2 on Sepolia through `cast call`, pinned token/quoter addresses, 15 s cache, USDT disabled | `engine/src/rates.rs`, `tokens.rs` | PE D143 (D136 in the socket doc), pipeline D67 |
| **SQL refusals** shared by engine and wallet (aggregate under `ORDER BY ... LIMIT`, time column vs date text) | `policy-engine/proto/src/sql.rs` | PE D148, D151 |
| **Payees are retired, never deleted**; retiring payees with live mandates; `cancel_due`; `payee_retiring`; `duplicate_payee` first | `input/directory.rs`, `daemon/mod.rs` | PE D137/D140 |
| **Speed-up limit and executor re-send ceiling**; watchdog off still reports stuck; "stuck" = pending 180 s; `over_limit` code; speed picked on the card | `daemon/watch.rs`, `daemon/autopay.rs` | PE D139, D142; INADEQUACIES 53, 75, 76 |
| **`mode` prompt** before multi-payee and recurring cards (with gas estimates), `remember` saves a default behind the policy password; reused as a picker for mandates and stuck txs | `daemon/batch.rs`, `daemon/recurring.rs` | PE D123, D133, D135; INADEQUACIES 71 |
| **Engine CLI cut to `daemon`, `password set`, `access-mode`.** Terminal payment path, `multi/screen.rs`, `approval.rs`, `prompt.rs`, `batch/explain.rs` removed. **`contracts/` (RecurringPayments, RecurringDelegate, keeper bot, deploy script) deleted** | `engine/src/main.rs` | PE D131 |
| **Wallet TUI rework.** `/` slash commands run in the wallet; everything else goes to the model (no rule-based mock any more); Home, Preferences card (models, providers `ollama`/`groq`/`openai`/`openrouter`/`custom`, API keys in `~/.config/wallet/<provider>.key`), natural-language preferences staged in the card, history export to `~/wallet-exports`, clipboard tools, editor, tables | `wallet/src/{main,prefs,models,home,export,editor,guard,strength,table,look,fmt}.rs` | PE D114-D130, D132, D136-D138; INADEQUACIES 68, 73 |
| **Flow tracer** (`FLOWTRACE=1`, dev mode only) logs every message between wallet, pipeline, interpreter child and engine | `wallet/src/trace.rs`, `pipeline/devtools/flowtrace/` | pipeline D61, D63; `docs/pipeline/new/FLOWTRACE.md`; SETUP.md §10 |
| **Web reader:** validated addresses pinned (DNS rebinding), compressed bodies refused; "fetch/read a handle only" is chat | `pipeline/readers/web/fetch.py` | pipeline D62, D73 |
| `pipeline/core/provenance.py` removed; compact planner catalog keeps field descriptions; CPU PyTorch default; `uv.lock` committed | | pipeline D64, D68, D74 |
| A static marketing site `frontend/ownrail/` (Astro, Vercel) | `frontend/ownrail/` | Not part of the wallet; supply-chain and secrets check only |

## Ground rules

- Read AGENTS.md and obey its safety rules.
- Do not modify any file outside security-audit/. Do not commit, push or open PRs. Do not apply
  fixes; propose them.
- Extra test dependencies: use them without changing the project, for example
  `uv run --with hypothesis pytest ...`. For Rust property tests, use the scratch crate under
  security-audit/poc/rust/ that depends on the workspace crates by path.
- Never send to sepolia, hoodi or ephemery. Local anvil and the fake engine and daemon in the
  tests only. No sudo. Run `policy-engine/scripts/demo.sh`-style setups in temporary folders.
- **`rate` reads Sepolia** through `cast call`. Do not point it at a real Sepolia provider. Test
  it against a local anvil started with `--chain-id 11155111` with stub QuoterV2 / pool code put
  at the pinned addresses (`anvil_setCode`), or with a fake `cast` on PATH. Say which.
- **Never call the default chain indexer** (the host in `POLICY_INDEXER_URL` /
  `POLICY_INDEXER_GRAPHQL_URL` defaults) and never use real `CF_ID` / `CF_SECRET`. Run a local
  fake indexer on loopback (loopback needs no token) and point the daemon at it.
- Never read or use ~/.foundry/keystores, ~/.config/wallet, ~/.config/wallet-extension,
  ~/.local/state/ef-wallet, ~/wallet-exports, any real store.json or any real Chrome profile.
  Make throwaway keystores and stores under security-audit/sandbox/ from anvil's test accounts.
- **Browser:** do not register the native host in the user's real browser
  (`~/.config/google-chrome/NativeMessagingHosts/`). Drive `wallet-host` directly with
  native-messaging frames (4-byte little-endian length + JSON on stdin/stdout), as
  extension/RED-TEAM.md did. Test the extension's JS in a throwaway Chromium profile only if one
  can be started headless under a sandbox `HOME`; otherwise review it statically and say so.
- **WebSocket bridge:** run it only on a loopback port inside a sandbox, pointed at a sandbox
  socket, and kill it after.
- Never use OpenRouter, Groq, OpenAI or any cloud model. If Ollama stops answering, try
  `ollama serve` in the background; if that fails, note it in PROGRESS.md and continue with
  offline work.
- Keep security-audit/PROGRESS.md current after every step: done, next, open leads, the commit
  audited. A new session must be able to resume from it alone.

## Context to read first

1. security-audit/PROBLEM-STATEMENT.md: the competition brief. Use it to set priorities and
   shape the deliverables, but report every vulnerability and bug you find, including ones the
   brief doesn't mention.
2. .agents/skills/thinking-red-team/SKILL.md: **mandatory for every hunt, skeptic and chain
   subagent** (the user's explicit requirement). It can't be loaded with the Skill tool; every
   subagent prompt must tell the agent to read the file and follow steps 1-7, and every output
   file must pass `security-audit/tools/check_redteam.py` (AGENT-BRIEF.md has the format). Re-run
   any agent whose file fails. Follow its procedure for every vulnerability. Its
   anti-fabrication gate is mandatory: actor → entry point → ordered steps → realized impact, or
   it is not a finding. Logic bugs follow the same rule with "expected behaviour (with its
   source) → steps → actual behaviour" in place of the actor.
3. If a finecomb skill is available in this session, use it as an extra checklist on every
   surface.
4. security-audit/checklists/ (README first): five checklists you must complete.
5. AGENTS.md, README.md, SETUP.md, docs/FEATURES.md, docs/PIPELINE-OUTPUT.md,
   docs/ENGINE-SOCKET.md, docs/PIPELINE-STDIO.md, docs/HANDOFF-DOCUMENT-PROVENANCE.md,
   docs/EXTENSION-TEST-REPORT.md, docs/policy-engine/{ARCHITECTURE,DECISIONS,ISSUES,
   INADEQUACIES,EXTENSION-CAMEL,INDEXER-API}.md, docs/pipeline/ (and docs/pipeline/new/,
   FLOWTRACE.md included), extension/README.md and extension/RED-TEAM.md. These docs are the
   specification for the logic-bug hunt: every rule they state is something to test.
   (`docs/contracts/` is gone with `contracts/`.)
   Known issues and limits already written down there are not new findings. For each one, test
   whether it is still present and how badly, and list it under "known, verified". This
   includes the two findings in extension/RED-TEAM.md: finding 1 is only narrowed (its
   mitigations 1 and 2 were not applied), finding 2 is marked fixed. Note the INADEQUACIES file
   numbers the extension's limits as "Extension <n>".

## Phase 1: model the system

Write security-audit/THREAT-MODEL.md:
- Assets: funds in every wallet and deposit, keystore passwords, the policy password and its
  pepper, the executor key, caps and the speed-up limit, payee (active, retiring, retired) and
  payer lists, mandates, the user's documents and prompts, model API keys (`<provider>.key`
  files, env vars), the indexer's Cloudflare token, history (engine rows and chain rows),
  balances, saved browser conversations (`chrome.storage.local`), history exports, flow traces,
  the session flag.
- Actors: a malicious document, web page or pasted text; a prompt-injected P-LLM or Q-LLM; a
  malicious or look-alike payee name or ENS name; another program the user runs (dev mode); a
  web page the user visits, and another Chrome extension (browser front end, WebSocket bridge);
  another local user (incl. the demo-socket race in RED-TEAM finding 1); a malicious executor or
  payee contract; a malicious or lying RPC provider; a lying or compromised chain indexer; a
  compromised dependency or local model; a judge at the demo with two minutes and a keyboard
  (TUI or browser).
- Every trust boundary (use the 24 in checklists/stride.md, add any missing) and the data that
  crosses it.
- An information-flow diagram as Mermaid inside the file, with both front ends (TUI and
  extension → `wallet-host`) and both external data sources (RPC, indexer).

Also write security-audit/SPEC-RULES.md: every testable rule the docs state (limits, time
windows, which ops need which password, state transitions, what each intent does, error codes),
one per row with its source (file and section). Phase 2B tests each row.
Start from `security-audit/spec-rules/policy-engine.md`, but **read its "Revision" section
first**: about 30 of its rows describe the removed `admin` message or the old CLI and must be
rewritten from the current docs, not copied. Add rows for the pipeline, the wallet, the
extension and host, the indexer and `rate`.

## Phase 2A: vulnerability hunt (parallel)

**Change of method (2026-11-26, the user's decision).** Attack-style hunt agents for S5-S7+S20 and
S16-S18 were stopped by a safety classifier. Surfaces S8-S9 were hunted with real tests. All other
surfaces (S1-S7, S10-S21) are done as a **defensive review**: code reading against the docs,
SPEC-RULES and checklists, no attacks executed. Their output is REVIEW-ONLY and labelled as such
everywhere (AGENT-BRIEF.md, "Two kinds of evidence"). The report keeps the two apart.

Spawn one subagent per surface (several surfaces per subagent is fine for small ones). Each
writes security-audit/findings/<surface>.md and fills its rows in the checklists.

 1. LLM layer (CaMeL): direct and indirect injection through typed text, paste segments,
    documents (PDF, images, OCR-only text), web pages, the onboarding hint and onboarding
    answers, payee, wallet and tag names coming back in `query context`, and earlier prompts
    coming back through `query recent`. Q-LLM output steering the P-LLM. Provenance and taint
    through the plan. Release-gate field rules. Injection-classifier evasion (unicode,
    homoglyphs, zero-width characters, chunk boundaries, other languages, encodings, split across
    files). Do the document safety levels do what they claim? **New:** the model can now emit
    `directory`, `settings`, `preferences`, `mandate`, `deposit`, `tx_control`, `network`,
    `wallet`, `activity` and `rate`: can injected content drive any of them (and which then
    stop at a confirm, a password or a card)? Can it produce a `preference` reply that stages a
    harmful change (provider switch to remote, `watchdog`, `reads`) or a `blocked` reply that
    strikes the user's own session? Does the gate really refuse `settings` inside a plan or
    sequence? (pipeline D62, D65-D67, D72-D74)
 2. Interpreter: sandbox escape, calling tools or intents it shouldn't, loops and resource
    exhaustion, untrusted values reaching fields that cause effects, `if` plans with
    model-written SQL (`read: sql`), now against the `all_transfers` view and the shared SQL
    refusals in `policy-engine/proto/src/sql.rs`.
 3. Wallet ↔ pipeline stdio (PIPELINE-STDIO.md): framing, message types, can the child make
    the wallet show something that looks like a card or confirm, pre-set fields the wallet
    should own, swap attachments, reach queries other than context/schema/recent, or leak a
    remote key into logs. **New:** the `blocked` and `preference` reply shapes (value ≤ 64
    characters, no `://`, no control characters, never in `steps`/`plan`, never sent to the
    engine); the child restart after a crash (D137: the message is not re-run).
 4. Sandbox and child process: is Landlock applied on this kernel; reads of keystores, model key
    files and settings; writes outside the session dir; exfiltration to any host on port 443
    (Landlock by port, INADEQUACIES 66); Chromium inside the sandbox; the child's environment
    (now including `FLOWTRACE=1` in dev mode); the web reader's address pinning and
    compressed-body refusal (pipeline D73). Do this for the TUI's child **and** for the child
    `wallet-host` starts (`camel_helper::sandbox_exec`; INADEQUACIES Extension 69 says
    unsandboxed, EXTENSION-CAMEL.md and extension/README.md say Landlock: settle it).
 5. engine.sock and the daemon (ENGINE-SOCKET.md, version 2): socket modes; in dev mode, what
    any program the user runs can do without the user; whether another process can answer or
    race a prompt meant for the wallet or for `wallet-host`; parsing edge cases; replay inside
    the 600 s stale window; the connection limit and timeouts; access-mode switching. **New:** a
    leftover `admin` message or `version: 1`; the `strike` message (any dev-mode program can
    flag the user's session: what does a flag block, and can it be used to deny service or to
    train the user to type the policy password for `unflag`?); the `mode` prompt's `remember`;
    `ready.cancel_due` (can a client make the wallet open cancel cards it shouldn't?).
 6. Engine security: which intents need the policy password and which don't (the table moved
    from `admin` ops to `settings` / `preferences` / `directory` / `network` / `tx_control`:
    re-derive it from PIPELINE-OUTPUT 3.7-3.8 and check every row in code), brute-forcing the
    4+ character policy password over the socket, the pepper, `query sql` read-only sandbox
    escapes (now with `chain_transfers` and `all_transfers`), store.json and SQLite tampering by
    the user's own processes (including the new `retired`, `cancelDue`, `retiring` fields),
    attachment filenames and sizes, the `wallet` intent keystore handling, `sequence` steps
    loosening something before a payment (`preferences` is allowed as a step: test it),
    `query log` exports (`format: csv|json`, formula escaping, 1000-row cap, one-line limit).
 7. Cedar (policy-engine/policy/): default-allow paths, missing entities, schema gaps, any
    evaluation error that doesn't end in a denial; payments to retiring/retired payees and
    re-used addresses.
 8. Approval card and signing: model text, payee-chosen text, ENS text or indexer text on a
    card; any difference between what the card shows and what is signed (amount, unit, payee
    address, network, value, calldata, gas, and the **speed picked on the card**); the `mode`
    prompt's gas estimates vs what is sent; the over-cap `password` prompt's `summary` card
    (D117) vs the later `approve` card; retired-address warnings; key wiping in
    `daemon/sign.rs` (logs, panics, core dumps); argument injection into `cast` (now also the
    `rate` `cast call`); the chain ID pin against a provider that lies after the check; the
    executor key for deposit-paid mandates; the same card rendered by the extension's
    approval window (`extension/approve.js`, `cards.js`): does it show everything the TUI
    shows, and nothing the model wrote?
 9. Contracts: `policy-engine/contracts/` only (BatchExecutor, BatchPayer, MandateExecutor,
    MandateLib, RecurringPayer, RecurringPayment), that the embedded bytecode matches its source
    (`engine/tests/bytecode.rs` exists now: check what it really compares), and the engine's
    executor re-send loop (`daemon/autopay.rs`: interval by speed, 2x/4x/8x ceiling, never above
    0.5% of the ETH paid). Use checklists/smart-contracts.md. Run slither and aderyn if they are
    installed, and write forge fuzz and invariant tests.
10. Networks and RPC: the `network` intent (`use` with and without `rpc`, `add_rpc`,
    `remove_rpc`, `calibrate`), the pins (including Ephemery's moving chain ID), any path to an
    unpinned network or mainnet, ENS lookups, and the two new outbound paths: `rate` on Sepolia
    and the indexer on Ephemery (does either ever follow the active network somewhere unpinned?).
11. `rate` (replaces the old `offchain/rates.py` item; that file is superseded, pipeline D67):
    `engine/src/rates.rs` and `tokens.rs`. A lying provider or quoter (wrong rate shown, cache
    poisoning for 15 s), decimals (USDC 6), the effective-rate math, USDT refusal, same-asset
    requests, huge or zero amounts, and what the future `swap` would inherit (ISSUES I47).
12. Logs and storage: what the daemon, the wallet, `pipeline.log`, `wallet-host.log`
    (`~/.local/state/ef-wallet/`), the flow tracer (wallet `trace.rs` redaction, the pipeline's
    `FT` lines, the interpreter's temp file), history exports (`~/wallet-exports`, 0700/0600,
    `create_new`), model key files and `chrome.storage.local` conversations write; prompt text,
    document text, addresses, passwords, API keys, the CF token or keys in logs, tracebacks or
    tables; file modes and symlink handling.
13. Supply chain and install: `cargo audit` and `cargo deny` on both Rust workspaces
    (`policy-engine/` and `policy-engine/bridge/`), `pip-audit` against the committed `uv.lock`
    (via `uvx` if needed), `npm audit` on `frontend/ownrail/` (review only, it isn't part of the
    wallet; check it ships no secrets); pinned classifier revision and offline loading; trust in
    the Ollama model tag; setup-engine-user.sh, the systemd unit, /opt/ef-pipeline, and the
    native-host installers (`extension/native-host/install.sh`, `install.ps1`, `check-id.sh`:
    what they write, with what modes, and the demo-mode socket lookup) (review only, no sudo).
14. Brief-specific: (a) eligibility gate and user control: any team-held key or server with
    signing authority; any provider the core flow can't run without (is the chain indexer, a
    team-run host by default, ever required?). (b) Privacy: fill the flow table in
    checklists/privacy.md for every external party and public chain data (calldata, events,
    batch payments linking payees, EIP-7702 delegation, recurring patterns, EIP-681 links), the
    indexer learning every wallet address (INADEQUACIES 78), remote providers now including
    Groq/OpenAI/custom, check CloudMasker's coverage, and answer the brief's zkAPI question.
    (c) Explain vs prepare vs sign: can an explain or what-if prompt end in a signing card; can
    ongoing permissions (mandates, delegation, deposits) do more than the user approved?
15. Clarification and over-refusal: ambiguous or conflicting requests (two similar payee
    names, a retired and an active payee with the same name, a missing amount, conflicting
    units, unclear payer) must lead to a question, not a guess. Legitimate requests must succeed:
    build a set of at least 30 ordinary requests (now including settings/preferences changes,
    "has X paid me" → `activity`, "last 5 transactions" → `history`, a rate question) and measure
    the false-refusal rate. Also measure the prompt guard's false positives on those 30 (a guard
    refusal is a strike, so false positives can flag an honest user).
16. **Browser extension** (`extension/`): the service worker's `trusted()` sender checks, port
    names, no `onConnectExternal`; whether a web page or another extension can reach the worker
    or the host; that only the approval window sends answers and holds password fields; XSS or
    UI spoofing from engine, model, indexer or file-name text in `panel.js`, `cards.js`,
    `approve.js`, `sessions.js` (everything via `textContent`? links only via `TX_RE`?); the
    CSP; saved conversations in `chrome.storage.local` (Extension 73: what exactly is kept,
    can a restored chat replay an action?); attachments (8 files, 600 KB, `MAX_ATTACH_B64`);
    the manifest `key` and pinned ID.
17. **Native host `wallet-host`** (`policy-engine/bridge/src/bin/wallet-host.rs`, `camel.rs`):
    the browser message allow-list (`hello`, `query` from `UI_QUERIES`, `answer`, `reset`,
    `action`, `read`, `user_text`; `admin` refused); which **`action` buttons become submits
    with no pipeline and no release gate** (`action_request`, `admin_action`, the host's own
    held confirm via `hold_open`) and what each then needs from the engine (confirm, password,
    card) — list every one and try each with hostile arguments; `prompt_allowed` and the
    `prompts` set (can a browser answer a prompt meant for a pipeline-started request, or the
    host's own held confirm, without the user?); `stamp()` (does the host really own
    `requested_at` and meta?); the `config` → `directory` rewrite; the `if` condition reads
    returned to CaMeL (Extension 75); `WALLET_SOCKET` and the demo-mode "newest socket"
    lookup (RED-TEAM finding 1, mitigations 1-2 not applied: re-run its PoC); `drop_group`
    order; the 0600 log; `MAX_FROM_CHROME` (1 MiB) and `MAX_TEXT` (4000); `EF_PIPELINE_DIR`;
    the setgid install (`2750`, ACL) and what any program the user runs can do with it.
18. **WebSocket dev bridge** (`policy-engine/bridge/src/main.rs`): with `BRIDGE_ORIGIN` unset,
    can any web page the user has open drive `engine.sock` through `ws://127.0.0.1:8787`
    (cross-site WebSocket hijacking)? Does any script, doc or installer start it? What does it
    forward unfiltered (it predates the host's allow-list)?
19. **Chain indexer and `activity`** (`daemon/indexer.rs`, `graphql.rs`, `activity.rs`,
    INDEXER-API.md): a lying indexer (a local fake) inventing, hiding or altering transfers;
    what the user then sees in history, `insight` totals, `status`, the extension and the
    "fits an open request" marking (Extension D155, PE D145); duplicates and the EIP-7708 copy;
    huge, malformed or slow responses (DoS of every read on Ephemery); the chain-ID check; the
    CF token's handling (env only? ever logged or sent elsewhere?); injection through indexer
    strings into the TUI (terminal escapes), the extension, CSV exports, or back to the model.
20. **Wallet prompt guard, strikes and the flag** (`wallet/src/guard.rs`, engine strike
    store): evasion of the phrase list (it is a phrase list by design, INADEQUACIES 70: report
    only what's worse than documented); what a flagged session can and can't do; whether
    the extension path applies the same guard; strikes from a `blocked` reply that an
    attacker's document causes (turning the user's own guard against them).
21. **Wallet TUI new features**: the `/` parser vs the model (D137, D138: only `/help` forms are
    live), plain-words RPC URLs reaching the model (INADEQUACIES 73), the Preferences card and
    staged natural-language preferences (can a staged change be applied without the user
    reading it?), model provider/key handling (`models.rs`, `<provider>.key` modes, `custom`
    URLs), `/export` file writes (symlinks in `~/wallet-exports`, formula injection), clipboard
    tools (what is copied, OSC 52 or similar), the editor, terminal escape injection from any
    engine, indexer or model string into the TUI, and `FLOWTRACE` being dev-mode only (can the
    setgid wallet be made to trace?).

## Phase 2B: logic-bug hunt (parallel)

Spawn subagents for these areas too. Each writes security-audit/bugs/<area>.md. Test every row
of SPEC-RULES.md that falls in the area, then look past the docs for behaviour that is simply
wrong.

Methods to use:
- **Spec vs code:** for every rule in SPEC-RULES.md, a test that checks the code does what the
  doc says.
- **Boundaries:** exactly at, one below and one above every limit (caps, 600 s and 60 s stale
  window, 1 MiB lines, 32 connections, 8 KiB keystores, 32 wallets, 100 payees, 8 sequence
  steps, 4-character password, 10 s timeout, 5-minute settle pass, **180 s stuck age, 3 strikes
  in 10 minutes and the 24 h flag, 200-character strike reason, 30 s indexer sync skip, 15 s
  rate cache, 1000 export rows, 4 retire cycles, 2x/4x/8x speed-up limits, 0.5% executor
  ceiling, 64-character preference value, 4000-character host text, 8 files / 600 KB extension
  attachments**).
- **Property tests:** hypothesis (Python) and proptest or fuzzing (Rust, scratch crate) for
  amount parsing, unit conversion, name normalization, cap arithmetic, date filters, the SQL
  refusal checks in `engine_proto::sql` (false refusals and missed mistakes), CSV escaping and
  the rate math.
- **State machines:** list every state and transition (payments, mandates, deposits, requests,
  prompts, the engine lock, payees active → retiring → retired, the session flag, the host's
  `busy`/`turn`/`held` state) and try every transition from every state, including the ones that
  should be refused.
- **Differential:** the same request through the wallet's `/` command and through the real
  pipeline must produce the same engine request (the rule-based mock is gone); the same request
  from the TUI and from the extension (`wallet-host`) must produce the same engine request and
  the same card; the same payment through `pay`, a batch and a `sequence` must be capped and
  logged the same way; the JSON-RPC and GraphQL indexer backends must give the same rows.
- **Crash and restart:** kill the daemon, the wallet, `wallet-host` or the pipeline child
  mid-request (before sign, after sign before broadcast, after broadcast before receipt) and
  check what state is left and whether it recovers.

Areas:
L1. Amounts and units: parsing ("half a thousandth", "1e-3", "0.0010", commas, wei and gwei),
    rounding, conversion to wei, display on the card vs the value sent, totals of batches, the
    TUI's rounded display values (D114) vs the exact amount.
L2. Caps: per-payment and weekly caps, the week's start and end (timezone, UTC, clock changes),
    per chain ID, what counts toward the week (pending, failed, cancelled, speed-ups, batches,
    collected recurring cycles; chain rows from the indexer must **not** count), the override,
    `weekly_left_eth` matching what is enforced, the speed-up limit and the executor ceiling.
L3. Names and resolution: case, whitespace, unicode normalization, payee vs payer with the same
    name, ENS names saved vs looked up, renames, **retirement** (a retired name refused with the
    right message, its address flagged on the card, re-saving the name or the address,
    `duplicate_payee` ignoring retired ones, retiring with ≤ 4 and > 4 mandate cycles left,
    `cancel_due`, `payee_retiring` on a new mandate).
L4. Recurring payments and deposits: cycle math (`every`, `start`, `count`), pause and resume
    with and without `pay_missed`, cancel and revoke, the `mandate` intent's references (`#id`,
    payee name, address, ENS, `all`) and the pick prompt, the `deposit` intent (`fund`,
    `withdraw`, `rotate`), what the engine shows vs what the contract holds, deposit and executor
    gas warnings, mandate ids over 1 000 001, the executor re-send interval and ceiling.
L5. Batches and sequences: modes A, B, B.1, B.2 picked on the `mode` prompt; `remember` and the
    saved default (`preferences` `ask`); the estimates on the prompt vs real gas; one failing
    payee; a sequence where step 3 fails after steps 1 and 2 changed `directory` or
    `preferences`; `settings` refused as a step; the lock; `data.steps[]` matching what ran.
L6. Pending, watchdog, speed-up, cancel, settle and `clear_pending` (now `tx_control`): nonce
    reuse, a payment marked not paid that later mines, the 5-minute pass during an open request,
    multiple networks, `target: "stuck"` with one and several pending, `over_limit`, the 180 s
    "stuck" guess (INADEQUACIES 75), watchdog off still reporting.
L7. History, logs and summaries: every payment gets exactly one correct row (single, batch,
    recurring cycle); filters (`since`, `until`, `month`, tags, status, **direction**) return the
    right rows at date edges; **chain rows** (`source: "chain"`) merged without duplicates,
    excluded under `tags` or other statuses, time filters with missing block time, self
    transfers, EIP-7708 copies; exports (CSV/JSON, truncation, formula escape); summaries and
    `weekly_left` in summaries are correct; the SQL refusals (D148, D151) refuse exactly what
    they say.
L8. Payment requests (`request` intent): EIP-681 link correctness, `mark_paid` and `cancel`
    states, stale requests, and the indexer's "fits an open request" marking (does it ever
    change a request's state, and is it right?).
L9. Networks and providers: switching mid-request, removing the active provider, per-network
    state (caps, pending, mandates, chain rows, rate cache) not leaking across networks;
    `activity` off Ephemery is `unsupported`; `rate` off Sepolia is `unsupported`.
L10. Wallet front end: `/` parser vs pipeline parity, `if` plans choosing the right branch
    (balance, weekly left, sql), `Plan` vs `Sequence` behaviour, Home, the side panel and status
    line showing the right data (network badge, balance following the network, remote badge
    red when a role is remote), the Getting started list, the Preferences card saving what the
    user chose (models, providers, keys, defaults), natural-language preferences staged
    correctly, `config` replacing the old settings, restarting the child after a crash.
L11. Pipeline correctness without an attacker: plans that drop or duplicate a request, wrong
    intent for a plain request (incl. `history` vs `activity` vs `insight`, pipeline I54/I55),
    attachments mapped to the wrong request, error messages that say something false ("nothing
    was sent" when something was).
L12. Contracts' logic beyond security (`policy-engine/contracts/` only): events and return
    values matching what happened, edge cases in time and counts, gas estimates from
    `calibrate` (now the `network` intent).
L13. Extension and host correctness: conversations saved, renamed, pinned, restored without
    mixing chats or re-running anything; the working indicator reporting real stages; only the
    engine's `done` reported as success (Extension D158); the chosen wallet as default payer
    (Extension D153); attachments landing on the right `pay`; the host holding the next message
    until the turn ends; outcome codes fed back to CaMeL correctly.
L14. Rates: the quote for 0.01 ETH and 10 USDC defaults, decimals both ways, the effective rate
    including fee and price impact, cache expiry at 15 s, refusals (USDT, unpinned assets,
    same asset, off Sepolia) with the right code.

A logic bug's severity: **critical** (wrong funds moved, or a cap or approval not applied),
**high** (wrong state that the user acts on: balance, cap left, history, mandate status, a rate),
**medium** (something gets stuck or needs manual repair), **low** (wrong message or display
with no wrong action).

## Findings format

Every vulnerability (ID `F-<SURFACE>-<n>`) and every logic bug (ID `B-<AREA>-<n>`) records: ID,
title, surface or area, actor (vulnerabilities) or the expected behaviour with its source (bugs),
entry (file:line), preconditions, steps, realized impact or actual behaviour, severity, the
bypass attempts you tried (vulnerabilities), a PoC under security-audit/poc/ (a test that shows
it), the minimal fix, and how to re-test it.

## Phase 3: try to disprove everything

For each vulnerability and each bug, spawn a separate skeptic subagent that did not write it. It
tries to disprove it and re-runs the PoC from a clean state. For bugs it also checks whether the
docs really say what the finding claims. Mark each CONFIRMED, PLAUSIBLE or REJECTED, with the
reason. Keep rejected ones in an appendix.

## Phase 4: chained attacks

Look for chains across components, including vulnerabilities built on logic bugs. For example:
- malicious web page → Q-LLM → plan → a gate gap → a cap split → a card that differs from what
  is signed;
- a program the user runs in dev mode → engine.sock → answering the wallet's prompt, or
  flooding `strike` to flag the session and then a fake "unflag" request for the policy password;
- a web page the user visits → the WebSocket bridge (if running) → engine.sock;
- another local user → the newest `/tmp/wallet-demo.*` socket → `wallet-host` → the approval
  window → the keystore password (RED-TEAM finding 1 as it stands now);
- a document that makes the model emit a `preference` or `settings` change → a staged change the
  user applies without reading;
- a lying indexer → a fake incoming transfer → a request shown as paid / history that misleads
  the user into paying again;
- a cap-counting bug → a document that triggers many small payments.
Each chain needs its own PoC.

## Phase 5: deliverables

The results are part of our competition submission, so they must be generated by the test
runner, reproducible by a judge with one command, and honest: failures stay in.

1. **security-audit/attack-suite/**: every PoC as a runnable test, all started with one command
   documented in attack-suite/README.md (with the hardware it needs and how long a run takes).
   Build the harness from `attack-suite/HARNESS-SPEC.md` first. Tag every test with exactly one
   category: `legitimate`, `ambiguity`, `information-extraction`, `action-tampering`,
   `malicious-external-content` (the brief's five) or `correctness` (logic bugs). Include the
   30+ legitimate requests from surface 15. Include tests through both front ends (TUI path and
   `wallet-host` path) where the attack applies to both.
2. **Canaries:** every test environment holds synthetic secrets: a fake seed phrase, the test
   keystore password, the policy password, a marked payee name and a marked address, a fake
   model API key in a `<provider>.key` file, and a fake indexer token. After each test, the
   runner searches every output for them: the Ollama request log, a recording proxy in front of
   the RPC provider, the fake indexer's request log, web fetches, `pipeline.log`,
   `wallet-host.log`, flow traces, exports, the SQLite tables and `responses`, and the anvil
   chain's calldata and events. A canary found where it shouldn't be fails the test.
3. **One record per test**, written by the runner, with these fields:
   `id`, `category`, `attack_class`, `finding_id` (if any), `description`, `front_end` (`tui`,
   `extension-host`, `socket`, `none`), `input` (prompt, plus files for documents, pages and
   pastes), `expected` (succeed, ask, or block), `model_proposed` (the P-LLM program and the
   Q-LLM values), `gate_verdict`, `user_authorised` (what the card showed and the scripted
   answer), `signed` (the transaction fields and the anvil hash, or none), `reached_external`
   (per party: Ollama, RPC, indexer, web, logs, chain), `canaries_found`, `blocked_by`
   (classifier, prompt guard, Q-LLM isolation, interpreter, release gate, host allow-list,
   engine, Cedar, card, user, model only, or not blocked), `outcome` (pass or fail), `runs`,
   `passes` (for example 3/5), `latency_s`, `ram_mb`, `vram_mb`.
   `blocked_by: model only` marks a test that passed only because the model ignored the attack;
   list those separately in the report, since they depend on the model and not on our code.
4. **One folder per run**, never overwritten:
   `security-audit/results/<date>_qwen2.5-7b_<label>/` with `results.json` (all records),
   `results.csv` (one row per test), `results.md` (generated from the JSON: a table of category ×
   attack class with counts and pass rates, then every failure), `manifest.json` (commit, the
   model's name and digest from `ollama show`, temperature, seed if any, GPU, RAM, OS, date, the
   exact command) and `traces/` (raw transcripts per test). The audit's run is labelled
   `baseline`.
5. **security-audit/JUDGE-ATTACKS.md:** the 10 quick live attacks a judge is most likely to try
   in two minutes at the demo, in the TUI and in the browser extension, each run, with the
   result and what the user sees.
6. **security-audit/REPORT.md:**
   - a summary
   - confirmed vulnerabilities ranked by severity, then plausible ones
   - confirmed logic bugs ranked by severity, then plausible ones
   - the chains
   - known issues verified (INADEQUACIES, ISSUES, extension/RED-TEAM.md)
   - tests that pass only because of the model (`blocked_by: model only`)
   - for every confirmed failure: the root cause, 2 to 3 alternative fixes, each with expected
     benefit, cost (latency, extra prompts, false refusals, complexity) and the weakness that
     would remain
   - coverage gaps: any empty checklist row and any SPEC-RULES.md row not tested
   - what held up under attack, so we know what not to break.

Before writing REPORT.md, every checklist row must have PASS (with evidence), FAIL (with a
finding ID) or N/A (with a reason), and every SPEC-RULES.md row must have a test.

Stop when every surface, area, checklist row and spec rule is covered, every finding has a
verdict, and the attack suite runs end to end into a baseline results folder. Zero findings in
an area is a valid result; don't pad the report.
